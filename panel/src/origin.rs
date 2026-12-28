//! One-shot evidence of a recent physical selection. A physical release
//! cannot launder an injected press. Missing either hook disables Resume.
use std::sync::Mutex;
use windows::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount},
    UI::WindowsAndMessaging::*,
};

#[derive(Default)]
struct Origin {
    monitoring: bool,
    last: Option<u32>,
    /// Where the last complete physical click ended.
    at: Option<[i32; 2]>,
    mouse: Option<u32>,
}
impl Origin {
    fn key(&mut self, flags: u32, down: bool, tick: u32) {
        if flags & (LLKHF_INJECTED.0 | LLKHF_LOWER_IL_INJECTED.0) != 0 {
            self.last = None;
            self.mouse = None;
        } else if down {
            self.last = Some(tick);
            self.at = None;
            self.mouse = None;
        }
    }
    fn button(&mut self, flags: u32, button: u32, down: bool, at: [i32; 2], tick: u32) {
        let physical = flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) == 0;
        self.last = None;
        if down {
            self.mouse = physical.then_some(button)
        } else if self.mouse.take() == Some(button) && physical {
            self.last = Some(tick);
            self.at = Some(at)
        }
    }
    /// An approval also has to come from a click on the card itself. A forged
    /// window message cannot borrow a real click made somewhere else.
    fn take_at(&mut self, now: u32, on: impl Fn([i32; 2]) -> bool) -> bool {
        let at = self.at.take();
        self.take(now) && at.is_some_and(on)
    }
    fn take(&mut self, now: u32) -> bool {
        self.monitoring && self.last.take().is_some_and(|t| now.wrapping_sub(t) <= 750)
    }
}
static ORIGIN: Mutex<Origin> = Mutex::new(Origin {
    monitoring: false,
    last: None,
    at: None,
    mouse: None,
});

pub fn physical() -> bool {
    // SAFETY: The input timestamps use this wrapping system clock.
    ORIGIN
        .lock()
        .is_ok_and(|mut o| o.take(unsafe { GetTickCount() }))
}

pub fn physical_click(on: impl Fn([i32; 2]) -> bool) -> bool {
    // SAFETY: As above.
    ORIGIN
        .lock()
        .is_ok_and(|mut o| o.take_at(unsafe { GetTickCount() }, on))
}

unsafe extern "system" fn key(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32
        && let Ok(mut o) = ORIGIN.lock()
    {
        // SAFETY: HC_ACTION supplies a KBDLLHOOKSTRUCT for this callback.
        let k = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
        o.key(
            k.flags.0,
            matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN),
            k.time,
        )
    }
    // SAFETY: Always forward the original event.
    unsafe { CallNextHookEx(None, code, w, l) }
}
unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let msg = w.0 as u32;
        let button = match msg {
            WM_LBUTTONDOWN | WM_LBUTTONUP => Some(WM_LBUTTONDOWN),
            WM_RBUTTONDOWN | WM_RBUTTONUP => Some(WM_RBUTTONDOWN),
            WM_MBUTTONDOWN | WM_MBUTTONUP => Some(WM_MBUTTONDOWN),
            WM_XBUTTONDOWN | WM_XBUTTONUP => Some(WM_XBUTTONDOWN),
            _ => None,
        };
        if let Some(button) = button
            && let Ok(mut o) = ORIGIN.lock()
        {
            // SAFETY: HC_ACTION supplies an MSLLHOOKSTRUCT on this hook.
            let m = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
            o.button(m.flags, button, msg == button, [m.pt.x, m.pt.y], m.time)
        }
    }
    // SAFETY: No suppression or modification.
    unsafe { CallNextHookEx(None, code, w, l) }
}
pub fn monitor() {
    // SAFETY: Static callbacks, no stored pointers. Pump on the installing
    // thread and release both hooks here even on partial installation.
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let Ok(keys) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key), Some(module.into()), 0) else {
            return;
        };
        if let Ok(buttons) = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), Some(module.into()), 0) {
            if let Ok(mut o) = ORIGIN.lock() {
                o.monitoring = true
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                DispatchMessageW(&msg);
            }
            if let Ok(mut o) = ORIGIN.lock() {
                o.monitoring = false
            }
            let _ = UnhookWindowsHookEx(buttons);
        }
        let _ = UnhookWindowsHookEx(keys);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_recent_verified_input_once() {
        let mut o = Origin::default();
        o.key(0, true, 1);
        assert!(!o.take(1));
        o.monitoring = true;
        o.key(0, true, 2);
        assert!(!o.take(900));
        o.key(0, true, u32::MAX);
        assert!(o.take(3));
        assert!(!o.take(3));
        for flags in [2, 16, 18] {
            o.key(0, true, 4);
            o.key(flags, true, 5);
            assert!(!o.take(6));
        }
        for flags in 0..4 {
            o.button(flags, 1, true, [5, 5], 1);
            o.button(0, 1, false, [5, 5], 2);
            assert_eq!(o.take(3), flags == 0);
            o.button(0, 1, true, [5, 5], 4);
            o.button(flags, 1, false, [5, 5], 5);
            assert_eq!(o.take(6), flags == 0)
        }
        for (key, inside) in [(false, true), (false, false), (true, true)] {
            o.button(0, 1, true, [5, 5], 7);
            o.button(0, 1, false, [5, 5], 8);
            if key {
                o.key(0, true, 9)
            }
            assert_eq!(o.take_at(10, |p| (p == [5, 5]) == inside), !key && inside);
            assert!(!o.take_at(10, |_| true));
        }
    }
}
