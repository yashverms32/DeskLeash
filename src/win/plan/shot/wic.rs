use crate::{input::Check, plan::Mapping};
use std::ptr::{null, null_mut};
use windows::Win32::{Graphics::Imaging::*, System::Com::*, UI::Shell::SHCreateMemStream};

pub(super) fn factory() -> Check<IWICImagingFactory> {
    // SAFETY: The plan's Client keeps the COM apartment alive.
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
        .map_err(|_| "WIC unavailable")
}

// BGRX deliberately ignores alpha. GDI and the privacy masks both
// leave the fourth byte zero, which must never mean transparent.
fn source(factory: &IWICImagingFactory, [w, h]: [u32; 2], data: &[u8]) -> Check<IWICBitmap> {
    if data.len() != w as usize * h as usize * 4 {
        return Err("unexpected bitmap length");
    }
    // SAFETY: The stride and full buffer length match the bounded dimensions.
    unsafe { factory.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGR, w * 4, data) }
        .map_err(|_| "WIC bitmap failed")
}

pub(super) fn scale(factory: &IWICImagingFactory, m: Mapping, raw: Vec<u8>) -> Check<Vec<u8>> {
    if m.image_size == m.physical_size {
        return Ok(raw);
    }
    let [w, h] = m.image_size;
    let bitmap = source(factory, m.physical_size, &raw)?;
    let mut output = vec![0; (w * h * 4) as usize];
    // SAFETY: All COM objects and the backing storage stay alive
    // through CopyPixels. Fant integrates over the source pixel area.
    unsafe {
        let scaler = factory
            .CreateBitmapScaler()
            .map_err(|_| "WIC scaler unavailable")?;
        scaler
            .Initialize(&bitmap, w, h, WICBitmapInterpolationModeFant)
            .and_then(|_| scaler.CopyPixels(null(), w * 4, &mut output))
            .map_err(|_| "WIC resize failed")?;
    }
    Ok(output)
}

pub(super) fn encode(factory: &IWICImagingFactory, size: [u32; 2], data: &[u8]) -> Check<Vec<u8>> {
    let bitmap = source(factory, size, data)?;
    let failed = "PNG encoding failed";
    // SAFETY: Single-frame encoder, live in-memory stream and bitmap.
    // Null options request defaults. Read only the committed stream length.
    unsafe {
        let stream = SHCreateMemStream(None).ok_or(failed)?;
        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatPng, null())
            .map_err(|_| failed)?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|_| failed)?;
        let mut frame = None;
        encoder
            .CreateNewFrame(&mut frame, null_mut())
            .map_err(|_| failed)?;
        let frame = frame.ok_or(failed)?;
        frame.Initialize(None).map_err(|_| failed)?;
        frame.SetSize(size[0], size[1]).map_err(|_| failed)?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format).map_err(|_| failed)?;
        let converted = WICConvertBitmapSource(&format, &bitmap).map_err(|_| failed)?;
        frame.WriteSource(&converted, null()).map_err(|_| failed)?;
        frame
            .Commit()
            .and_then(|_| encoder.Commit())
            .map_err(|_| failed)?;
        let mut len = 0;
        stream
            .Seek(0, STREAM_SEEK_END, Some(&mut len))
            .map_err(|_| failed)?;
        if len == 0 || len > 100_000_000 {
            return Err(failed);
        }
        stream.Seek(0, STREAM_SEEK_SET, None).map_err(|_| failed)?;
        let mut bytes = vec![0; len as usize];
        let mut read = 0;
        stream
            .Read(bytes.as_mut_ptr().cast(), len as u32, Some(&mut read))
            .ok()
            .map_err(|_| failed)?;
        if read as u64 != len {
            return Err(failed);
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::uia::Com;
    use windows::Win32::Foundation::RECT;
    #[test]
    fn synthetic_bitmap_scales_and_encodes_without_a_desktop() {
        let _com = Com::start().unwrap();
        let factory = factory().unwrap();
        let mapping = Mapping::new(
            RECT {
                left: 0,
                top: 0,
                right: 4,
                bottom: 2,
            },
            2,
        )
        .unwrap();
        let data = [0u8, 0, 255, 0].repeat(8);
        let scaled = scale(&factory, mapping, data).unwrap();
        assert_eq!(scaled.len(), 8);
        assert_eq!(&scaled[..3], &[0, 0, 255]);
        let png = encode(&factory, mapping.image_size, &scaled).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(&png[16..24], &[0, 0, 0, 2, 0, 0, 0, 1]);
    }
}
