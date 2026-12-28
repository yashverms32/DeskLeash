use crate::error::Error;
use windows::Win32::{
    Foundation::E_ACCESSDENIED,
    UI::HiDpi::{
        AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        GetThreadDpiAwarenessContext, SetProcessDpiAwarenessContext,
    },
};

pub fn initialize() -> Result<(), Error> {
    let desired = DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;
    // SAFETY: The context is a documented constant, set before any UI work.
    if let Err(e) = unsafe { SetProcessDpiAwarenessContext(desired) } {
        if e.code() == E_ACCESSDENIED {
            // SAFETY: Querying the calling thread requires no handles.
            let current = unsafe { GetThreadDpiAwarenessContext() };
            // SAFETY: Both contexts come directly from Windows.
            if unsafe { AreDpiAwarenessContextsEqual(current, desired) }.as_bool() {
                return Ok(());
            }
        }
        return Err(super::failure(
            "SetProcessDpiAwarenessContext (Per-Monitor V2 required)",
            e,
        ));
    }
    Ok(())
}
