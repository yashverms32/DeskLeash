mod dpi;
pub(crate) mod service;
pub(crate) use stop::Slot;
mod guard;
mod keyboard;
#[cfg(test)]
mod live_input;
mod mouse;
mod plan;
mod stop;
pub use plan::run_plan;
mod uia;
mod vault;
mod verify;
mod window;

use crate::{
    error::Error,
    model::{Bounds, Capture, Limits},
};
use std::time::Instant;
use windows::Win32::Foundation::RECT;

pub use dpi::initialize;
pub use guard::perform;

fn failure(call: &str, e: windows::core::Error) -> Error {
    let message = format!("{call}: {e}");
    if e.code().0 as u32 == windows::Win32::UI::Accessibility::UIA_E_ELEMENTNOTAVAILABLE {
        Error::Vanished(message)
    } else {
        Error::new(message)
    }
}

fn bounds(rect: RECT) -> Bounds {
    Bounds {
        x: rect.left,
        y: rect.top,
        width: rect.right.saturating_sub(rect.left),
        height: rect.bottom.saturating_sub(rect.top),
    }
}

/// Call initialize before capturing on the same thread.
pub fn capture(limits: Option<Limits>) -> Result<Capture, Error> {
    let start = Instant::now();
    let (hwnd, window) = window::foreground()?;
    // A protected process hides its path. Its title can still be checked.
    let path = guard::Process::open(window.pid).map_or(String::new(), |p| p.path.clone());
    let settings = crate::data::Data::local()
        .and_then(|d| d.settings())
        .map_err(Error::new)?;
    if !settings.blocked_apps.is_empty() {
        let process = guard::Process::open(window.pid).map_err(Error::new)?;
        service::allowed_frame(hwnd, &process, &settings).map_err(Error::new)?;
    }
    let allowed = || vault::check(hwnd, &path).map_err(|why| Error::new(why.to_string()));
    allowed()?;
    let tree = match limits {
        Some(limits) => Some(uia::capture(hwnd, limits)?),
        None => None,
    };
    window::check_foreground(hwnd, window.pid)?;
    allowed()?;
    Ok(Capture {
        window,
        tree,
        elapsed_ms: start.elapsed().as_millis(),
    })
}
