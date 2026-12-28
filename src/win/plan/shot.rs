mod pixels;
mod privacy;
mod result;
mod wic;
mod windows;
use super::{Backend, Check, Instant, Session, windows as selection};
use crate::plan::{
    Mapping, Picture, Shot,
    shot::{Area, SECURE_DESKTOP, save},
};
use ::windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{StationsAndDesktops::*, Threading::GetCurrentThreadId},
        UI::WindowsAndMessaging::*,
    },
    core::BOOL,
};
pub(super) use result::result;
pub(super) use windows::{POPUPS, for_window, popups};

fn desktop_name(handle: HDESK) -> Check<String> {
    let mut name = [0u16; 256];
    // SAFETY: A borrowed desktop handle and writable UTF-16 buffer in bytes.
    unsafe {
        GetUserObjectInformationW(
            HANDLE(handle.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of_val(&name) as u32,
            None,
        )
    }
    .map_err(|_| SECURE_DESKTOP)?;
    Ok(String::from_utf16_lossy(
        name.split(|u| *u == 0).next().unwrap_or_default(),
    ))
}

fn desktop() -> Check<()> {
    // SAFETY: The input handle is ours, the thread desktop is borrowed.
    unsafe {
        let input = OpenInputDesktop(Default::default(), false, DESKTOP_READOBJECTS)
            .map_err(|_| SECURE_DESKTOP)?;
        let name = desktop_name(input);
        let _ = CloseDesktop(input);
        let thread = GetThreadDesktop(GetCurrentThreadId()).map_err(|_| SECURE_DESKTOP)?;
        if !name?.eq_ignore_ascii_case("default")
            || !desktop_name(thread)?.eq_ignore_ascii_case("default")
        {
            return Err(SECURE_DESKTOP);
        }
    }
    Ok(())
}

unsafe extern "system" fn monitor(_: HMONITOR, _: HDC, r: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: Synchronous callback receives our live vector and a monitor rect.
    unsafe { (*(data.0 as *mut Vec<RECT>)).push(*r) }
    BOOL(1)
}

fn screen_region(index: Option<usize>) -> Check<RECT> {
    let mut monitors: Vec<RECT> = Vec::new();
    // SAFETY: No clipping DC, vector lives until enumeration finishes.
    if !unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(monitor),
            LPARAM((&mut monitors as *mut Vec<RECT>) as isize),
        )
    }
    .as_bool()
    {
        return Err("monitor enumeration failed");
    }
    monitors.sort_by_key(|m| (m.left, m.top));
    if let Some(i) = index {
        return monitors.get(i).copied().ok_or("monitor index out of range");
    }
    monitors
        .into_iter()
        .reduce(windows::union)
        .ok_or("no monitors")
}

fn bounds(h: HWND) -> Check<RECT> {
    let mut rect = RECT::default();
    // SAFETY: DWM writes one physical RECT. GetWindowRect would also
    // include invisible resize handles and shift image coordinates.
    unsafe {
        DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
    }
    .map_err(|_| "cannot read DWM frame")?;
    Ok(rect)
}

fn timed<T>(ms: &mut u64, f: impl FnOnce() -> Check<T>) -> Check<T> {
    let start = Instant::now();
    let result = f();
    *ms += start.elapsed().as_millis() as u64;
    result
}

fn non_black(bytes: &[u8]) -> Check<()> {
    if bytes.as_chunks::<4>().0.iter().all(|b| b[..3] == [0; 3]) {
        return Err("all-black capture refused");
    }
    Ok(())
}

fn screen_frame(
    s: &Session,
    apps: &[String],
    shot: &Shot,
    p: &mut Picture,
    settings: &crate::data::Settings,
    remote: bool,
) -> Check<(Vec<u8>, Vec<RECT>)> {
    for _ in 0..2 {
        // SAFETY: Query only the pinned HWND. Never restore a minimized target.
        if unsafe { IsIconic(s.hwnd) }.as_bool() {
            return Err("cannot photograph a minimized window");
        }
        desktop()?;
        s.check()?;
        let before = bounds(s.hwnd)?;
        let rect = screen_region(shot.monitor)?;
        let mapping = Mapping::new(rect, shot.max_side)?;
        let mut masks = timed(&mut p.redact_ms, || {
            privacy::collect(s, apps, shot, rect, settings, remote)
        })?;
        privacy::unchecked(masks.incomplete, shot.allow_unchecked)?;
        s.check()?;
        if bounds(s.hwnd)? != before {
            continue;
        }
        let raw = timed(&mut p.capture_ms, || pixels::screen(s, mapping));
        s.check()?;
        desktop()?;
        if bounds(s.hwnd)? != before || screen_region(shot.monitor)? != rect {
            continue;
        }
        let mut raw = raw?;
        timed(&mut p.capture_ms, || non_black(&raw))?;
        let stable = timed(&mut p.redact_ms, || {
            let after = privacy::collect(s, apps, shot, rect, settings, remote)?;
            if masks.windows != after.windows {
                return Ok(false);
            }
            masks.rects.extend(after.rects);
            p.unchecked =
                privacy::unchecked(masks.incomplete || after.incomplete, shot.allow_unchecked)?;
            for r in &masks.rects {
                mapping.mask(&mut raw, *r, false)
            }
            Ok(true)
        })?;
        if stable && bounds(s.hwnd)? == before {
            p.mapping = mapping;
            return Ok((raw, masks.rects));
        }
    }
    Err("window moved during capture")
}

pub(super) fn picture(
    s: &Session,
    apps: &[String],
    shot: &Shot,
    settings: &crate::data::Settings,
    remote: bool,
    app_windows: bool,
) -> Check<Picture> {
    let mut p = Picture {
        area: shot.area,
        ..Default::default()
    };
    fill(s, apps, shot, settings, remote, app_windows, &mut p)?;
    Ok(p)
}

pub(super) fn fill(
    s: &Session,
    apps: &[String],
    shot: &Shot,
    settings: &crate::data::Settings,
    remote: bool,
    app_windows: bool,
    p: &mut Picture,
) -> Check<()> {
    s.check()?;
    desktop()?;
    let (raw, masks) = if shot.area == Area::Window {
        windows::compose(s, apps, shot, p, settings, app_windows)?
    } else {
        screen_frame(s, apps, shot, p, settings, remote)?
    };
    s.check()?;
    let factory = wic::factory()?;
    let mut image = timed(&mut p.scale_ms, || wic::scale(&factory, p.mapping, raw))?;
    timed(&mut p.redact_ms, || {
        for r in masks {
            p.mapping.mask(&mut image, r, true)
        }
        Ok(())
    })?;
    s.check()?;
    timed(&mut p.redact_ms, || non_black(&image))?;
    let bytes = timed(&mut p.encode_ms, || {
        wic::encode(&factory, p.mapping.image_size, &image)
    })?;
    p.png_bytes = bytes.len();
    s.check()?;
    desktop()?;
    if let Some(path) = &shot.path {
        timed(&mut p.save_ms, || save(path, &bytes, || s.check()))?;
        p.saved = true;
    } else {
        p.png = Some(bytes)
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opaque_black_and_failed_frames_are_rejected() {
        assert!(non_black(&[]).is_err());
        assert!(non_black(&[0, 0, 0, 255]).is_err());
        assert!(non_black(&[0, 0, 1, 0]).is_ok());
    }
}
