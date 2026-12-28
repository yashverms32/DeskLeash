use super::{bounds, failure};
use crate::{
    error::Error,
    model::{Window, limit},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_SUCCESS, GetLastError, HWND, RECT, SetLastError},
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowTextW,
                GetWindowThreadProcessId,
            },
        },
    },
    core::PWSTR,
};

fn last_error(call: &str) -> Error {
    // Reads only this thread's error code immediately after failure.
    failure(call, windows::core::Error::from_thread())
}

fn process_name(pid: u32) -> Option<String> {
    let mut buf = vec![0u16; 32768];
    let mut size = buf.len() as u32;
    // SAFETY: OpenProcess validates the PID. Only limited query access is needed.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    // SAFETY: The handle is live and size describes the writable UTF-16 buffer.
    let result = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
    };
    // SAFETY: We own this handle and close it exactly once even on query failure.
    let _ = unsafe { CloseHandle(handle) };
    result.ok()?;
    let path = String::from_utf16_lossy(&buf[..size as usize]);
    path.rsplit('\\').next().map(limit)
}

pub(super) fn title(hwnd: HWND) -> Result<String, Error> {
    // Even 201 supplementary characters fit, with room for the terminator.
    let mut buf = [0u16; 404];
    // SAFETY: Clear this thread's error to distinguish an empty title from failure.
    unsafe { SetLastError(ERROR_SUCCESS) };
    // SAFETY: Windows validates hwnd and receives the buffer length from the slice.
    let count = unsafe { GetWindowTextW(hwnd, &mut buf) };
    // SAFETY: No intervening API calls have changed this thread's error.
    if count == 0 && unsafe { GetLastError() } != ERROR_SUCCESS {
        return Err(last_error("GetWindowTextW"));
    }
    Ok(limit(&String::from_utf16_lossy(&buf[..count as usize])))
}

pub(super) fn foreground_identity() -> Result<(HWND, u32), Error> {
    // SAFETY: No arguments or transferred ownership.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return Err(Error::new("GetForegroundWindow: no foreground window"));
    }
    let mut pid = 0;
    // SAFETY: The output pointer is valid for this synchronous call.
    if unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) } == 0 {
        return Err(last_error("GetWindowThreadProcessId"));
    }
    Ok((hwnd, pid))
}

pub(super) fn check_foreground(hwnd: HWND, pid: u32) -> Result<(), Error> {
    // Losing the foreground entirely also invalidates the snapshot.
    check_identity((hwnd, pid), foreground_identity().ok())
}

fn check_identity(expected: (HWND, u32), current: Option<(HWND, u32)>) -> Result<(), Error> {
    if current != Some(expected) {
        return Err(Error::new("foreground window changed during capture"));
    }
    Ok(())
}

pub(super) fn foreground() -> Result<(HWND, Window), Error> {
    let (hwnd, pid) = foreground_identity()?;
    if super::guard::Process::open(pid).is_ok_and(|p| p.matches("deskleash-panel.exe")) {
        return Err(Error::new("the agent panel is protected"));
    }
    describe(hwnd, pid)
}
pub(super) fn describe(hwnd: HWND, pid: u32) -> Result<(HWND, Window), Error> {
    let mut class = [0u16; 256];
    // SAFETY: The binding supplies the length of the writable slice.
    let count = unsafe { GetClassNameW(hwnd, &mut class) };
    if count == 0 {
        return Err(last_error("GetClassNameW"));
    }
    let mut rect = RECT::default();
    // SAFETY: Windows checks hwnd and writes to a live RECT.
    unsafe { GetWindowRect(hwnd, &mut rect) }.map_err(|e| failure("GetWindowRect", e))?;
    // SAFETY: A stale window returns zero.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        return Err(Error::new("GetDpiForWindow: invalid window"));
    }
    Ok((
        hwnd,
        Window {
            hwnd: format!("{:#x}", hwnd.0 as usize),
            title: title(hwnd)?,
            class_name: limit(&String::from_utf16_lossy(&class[..count as usize])),
            pid,
            process: process_name(pid),
            bounds: bounds(rect),
            dpi,
            scale: f64::from(dpi) / 96.0,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_requires_the_same_handle_and_process() {
        let window = HWND(std::ptr::dangling_mut());
        let original = (window, 10);
        assert!(check_identity(original, Some(original)).is_ok());
        for current in [None, Some((HWND::default(), 10)), Some((window, 11))] {
            let err = check_identity(original, current).unwrap_err();
            assert_eq!(err.to_string(), "foreground window changed during capture");
        }
    }
}
