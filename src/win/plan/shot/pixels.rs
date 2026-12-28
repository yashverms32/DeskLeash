use super::{Backend, Check, Mapping, Session, desktop};
use std::time::{Duration, Instant};
use windows::{
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::*,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            Dxgi::{Common::DXGI_FORMAT_B8G8R8A8_UNORM, IDXGIDevice},
            Gdi::*,
        },
        System::WinRT::{Direct3D11::*, Graphics::Capture::IGraphicsCaptureItemInterop},
    },
    core::{Interface, factory},
};

const GPU: &str = "window capture unavailable";
const RESIZED: &str = "capture dimensions do not match DWM frame";

fn device() -> Check<(ID3D11Device, ID3D11DeviceContext, IDirect3DDevice)> {
    let (mut dev, mut context) = (None, None);
    // SAFETY: Standard adapter, default feature levels and writable COM outputs.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut context),
        )
        .map_err(|_| GPU)?;
        let dev = dev.ok_or(GPU)?;
        let dxgi: IDXGIDevice = dev.cast().map_err(|_| GPU)?;
        let rt = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)
            .and_then(|obj| obj.cast())
            .map_err(|_| GPU)?;
        Ok((dev, context.ok_or(GPU)?, rt))
    }
}

fn read(
    dev: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    frame: &Direct3D11CaptureFrame,
    [w, h]: [u32; 2],
) -> Check<Vec<u8>> {
    let size = frame.ContentSize().map_err(|_| GPU)?;
    if [size.Width as u32, size.Height as u32] != [w, h] {
        return Err(RESIZED);
    }
    let surface: IDirect3DDxgiInterfaceAccess =
        frame.Surface().and_then(|s| s.cast()).map_err(|_| GPU)?;
    // SAFETY: The frame stays live until the CPU copy completes. Copy to
    // a matching staging texture, respecting the driver's padded stride.
    unsafe {
        let texture: ID3D11Texture2D = surface.GetInterface().map_err(|_| GPU)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM || [desc.Width, desc.Height] != [w, h] {
            return Err(RESIZED);
        }
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.BindFlags = 0;
        desc.MiscFlags = 0;
        let mut target = None;
        dev.CreateTexture2D(&desc, None, Some(&mut target))
            .map_err(|_| GPU)?;
        let target = target.ok_or(GPU)?;
        ctx.CopyResource(&target, &texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let mut bytes = Vec::with_capacity((w * h * 4) as usize);
        ctx.Map(&target, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|_| GPU)?;
        if !mapped.pData.is_null() && mapped.RowPitch >= w * 4 {
            for y in 0..h as usize {
                let line = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
                bytes.extend_from_slice(std::slice::from_raw_parts(line, (w * 4) as usize));
            }
        }
        ctx.Unmap(&target, 0);
        if bytes.is_empty() {
            return Err(GPU);
        }
        Ok(bytes)
    }
}

// Never substitute a crop of the desktop: that would include other apps.
pub(super) fn window(s: &Session, m: Mapping, wait: Duration) -> Check<Vec<u8>> {
    s.time()?;
    let (dev, ctx, rt) = device()?;
    s.time()?;
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|_| GPU)?;
    // SAFETY: The session pins this exact HWND.
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(s.hwnd) }.map_err(|_| GPU)?;
    let size = item.Size().map_err(|_| GPU)?;
    if [size.Width as u32, size.Height as u32] != m.physical_size {
        return Err(RESIZED);
    }
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &rt,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        size,
    )
    .map_err(|_| GPU)?;
    let capture = pool.CreateCaptureSession(&item).map_err(|_| GPU)?;
    let result = (|| {
        let _ = capture.SetIsCursorCaptureEnabled(false);
        s.check()?;
        desktop()?;
        capture.StartCapture().map_err(|_| GPU)?;
        let end = (Instant::now() + wait).min(s.deadline.0);
        loop {
            s.check()?;
            match pool.TryGetNextFrame() {
                Ok(frame) => return read(&dev, &ctx, &frame, m.physical_size),
                Err(e) if e.code().is_err() => return Err(GPU),
                _ if Instant::now() >= end => return Err("window capture timed out"),
                _ => s.sleep_checked(
                    Duration::from_millis(8).min(end.saturating_duration_since(Instant::now())),
                )?,
            }
        }
    })();
    let _ = capture.Close();
    let _ = pool.Close();
    result
}

struct Surface(HDC, HDC, HBITMAP);
impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: The memory DC owns no selected bitmap after the blit.
        unsafe {
            let _ = DeleteDC(self.1);
            let _ = DeleteObject(self.2.into());
            ReleaseDC(None, self.0);
        }
    }
}

pub(super) fn screen(s: &Session, m: Mapping) -> Check<Vec<u8>> {
    let [w, h] = m.physical_size;
    let [x, y] = m.origin;
    let failed = "screen capture failed";
    let mut data = vec![0; (w * h * 4) as usize];
    s.check()?;
    desktop()?;
    // SAFETY: Temporary compatible DC and bitmap. Deselect before
    // GetDIBits. Negative height requests top-down rows with no padding.
    unsafe {
        let dc = GetDC(None);
        if dc.is_invalid() {
            return Err(failed);
        }
        let mut surface = Surface(dc, CreateCompatibleDC(Some(dc)), HBITMAP::default());
        surface.2 = CreateCompatibleBitmap(dc, w as i32, h as i32);
        if surface.1.is_invalid() || surface.2.is_invalid() {
            return Err(failed);
        }
        let old = SelectObject(surface.1, surface.2.into());
        if old.is_invalid() {
            return Err(failed);
        }
        let result = BitBlt(
            surface.1,
            0,
            0,
            w as i32,
            h as i32,
            Some(dc),
            x,
            y,
            SRCCOPY | CAPTUREBLT,
        );
        SelectObject(surface.1, old);
        result.map_err(|_| failed)?;
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        if GetDIBits(
            dc,
            surface.2,
            0,
            h,
            Some(data.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        ) != h as i32
        {
            return Err(failed);
        }
    }
    Ok(data)
}
