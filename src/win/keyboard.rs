use super::{
    guard::{Element, Session},
    stop,
};
use crate::input::{Button, Check, Event, Injector, Press, typing::Layout};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::{
    Accessibility::{IUIAutomationTextEditPattern, UIA_TextEditPatternId},
    Input::KeyboardAndMouse::*,
    WindowsAndMessaging::{GetWindowThreadProcessId, SetForegroundWindow, WHEEL_DELTA},
};

pub(super) struct FocusLayout {
    handle: HKL,
    caps: bool,
    ime: bool,
}

// ImmIsIME answers true even for a plain US keyboard on current Windows, so
// read the layout handle instead. Its low word is the language. A high word of
// 0xE___ marks an older IME. The languages below have Microsoft input methods
// that can turn real key presses into different text.
fn uses_ime(layout: usize) -> bool {
    let language = layout & 0x3ff;
    let older_ime = (layout >> 28) & 0xf == 0xe;
    older_ime
        || matches!(
            language,
            0x04 | 0x11 | 0x12 | 0x2a // Chinese, Japanese, Korean, Vietnamese
                | 0x39 | 0x45
                ..=0x4e // Hindi and other Indic languages
                | 0x5b | 0x5e | 0x61 | 0x73 // Sinhala, Amharic, Nepali, Tigrinya
        )
}

impl FocusLayout {
    pub fn current(session: &Session) -> Check<Self> {
        let hwnd = session.focus_hwnd.ok_or("missing focused window")?;
        // SAFETY: Query only the pinned focus window. Thread zero would
        // silently select the runner's own layout, so reject it explicitly.
        let thread = unsafe { GetWindowThreadProcessId(hwnd, None) };
        if thread == 0 {
            return Err("focused window thread unavailable");
        }
        // SAFETY: The layout is borrowed from Windows. These queries never
        // change the active layout, toggle Caps Lock or activate an IME.
        unsafe {
            let handle = GetKeyboardLayout(thread);
            if handle.0.is_null() {
                return Err("keyboard layout unavailable");
            }
            Ok(Self {
                handle,
                caps: GetKeyState(VK_CAPITAL.0 as i32) & 1 != 0,
                ime: uses_ime(handle.0 as usize),
            })
        }
    }
}

impl Layout for FocusLayout {
    fn ime(&self) -> bool {
        self.ime
    }
    fn caps_lock(&self) -> bool {
        self.caps
    }

    fn mapping(&self, unit: u16) -> Option<(VIRTUAL_KEY, u8)> {
        // SAFETY: One BMP unit, with a layout captured for this batch.
        let result = unsafe { VkKeyScanExW(unit, self.handle) };
        if result == -1 {
            return None;
        }
        let [key, modifiers] = result.to_le_bytes();
        Some((VIRTUAL_KEY(key.into()), modifiers))
    }

    fn scan(&self, key: VIRTUAL_KEY) -> Option<u16> {
        // SAFETY: Query the same layout used to pick the virtual key.
        let code = unsafe { MapVirtualKeyExW(key.0.into(), MAPVK_VK_TO_VSC_EX, Some(self.handle)) };
        // KEYEVENTF_EXTENDEDKEY supports E0 prefixes. Avoid E1 sequences.
        match code {
            1..=0xff | 0xe001..=0xe0ff => Some(code as u16),
            _ => None,
        }
    }

    fn translate(&self, key: VIRTUAL_KEY, scan: u16, shift: bool) -> Option<u16> {
        let mut state = [0u8; 256];
        state[VK_CAPITAL.0 as usize] = u8::from(self.caps);
        if shift {
            state[VK_SHIFT.0 as usize] = 0x80;
            state[VK_LSHIFT.0 as usize] = 0x80;
        }
        let mut output = [0u16; 8];
        // SAFETY: The binding supplies both buffer sizes. Bit 2 leaves the
        // kernel keyboard state intact, including pending dead keys.
        let n = unsafe {
            ToUnicodeEx(
                key.0.into(),
                (scan & 0xff).into(),
                &state,
                &mut output,
                4,
                Some(self.handle),
            )
        };
        (n == 1).then_some(output[0])
    }
}

pub(super) fn check_ime(element: &Element) -> Check<()> {
    // SAFETY: TextEditPattern exposes the matching COM interface when supported.
    let pattern = unsafe {
        element.GetCurrentPatternAs::<IUIAutomationTextEditPattern>(UIA_TextEditPatternId)
    };
    if let Ok(pattern) = pattern {
        // SAFETY: Getter on a live text edit pattern. The binding represents
        // S_OK with a null composition as an empty error with a success HRESULT.
        match unsafe { pattern.GetActiveComposition() } {
            Ok(_) => return Err("active IME composition"),
            Err(e) if e.code().is_err() => return Err("IME composition check failed"),
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn busy(events: &[Event]) -> bool {
    let down = |vk: VIRTUAL_KEY| {
        // SAFETY: Query only the high bit. Never toggle or release user keys.
        unsafe { GetAsyncKeyState(i32::from(vk.0)) < 0 }
    };
    [
        VK_LSHIFT,
        VK_RSHIFT,
        VK_LCONTROL,
        VK_RCONTROL,
        VK_LMENU,
        VK_RMENU,
        VK_LWIN,
        VK_RWIN,
        VK_LBUTTON,
        VK_RBUTTON,
        VK_MBUTTON,
        VK_XBUTTON1,
        VK_XBUTTON2,
    ]
    .into_iter()
    .any(down)
        || events
            .iter()
            .any(|e| matches!(e,Event::Down(Press::Key(vk) | Press::Scan(vk,_)) if down(*vk)))
}

/// Brings a window forward and returns how many key events that took.
/// Windows only lets the program that made the last input change the front
/// window. If it refuses, press a key that is assigned to nothing and ask once
/// more. The caller must still check which window ended up in front.
pub(super) fn bring_forward(hwnd: HWND, tag: usize) -> usize {
    // No app reacts to this code. Windows leaves it unassigned.
    const UNASSIGNED: VIRTUAL_KEY = VIRTUAL_KEY(0xe8);
    // SAFETY: Windows validates the handle and may simply refuse.
    if unsafe { SetForegroundWindow(hwnd) }.as_bool() {
        return 0;
    }
    if tag != 0 && stop::check().is_err() {
        return 0;
    }
    let key = Press::Key(UNASSIGNED);
    let events = [tagged(Event::Down(key), tag), tagged(Event::Up(key), tag)];
    let size = size_of::<INPUT>() as i32;
    // SAFETY: Two initialized keyboard events with the exact structure size.
    // Release the key separately if Windows accepted only the press.
    unsafe {
        let mut sent = SendInput(&events, size) as usize;
        if sent == 1 {
            sent += SendInput(&events[1..], size) as usize;
        }
        if tag == 0 || stop::check().is_ok() {
            let _ = SetForegroundWindow(hwnd);
        }
        sent
    }
}

fn mouse(flags: MOUSE_EVENT_FLAGS, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                mouseData: data,
                ..Default::default()
            },
        },
    }
}

fn encode(event: Event) -> INPUT {
    let up = matches!(event, Event::Up(_));
    let press = match event {
        Event::Wheel(n) => return mouse(MOUSEEVENTF_WHEEL, (n * WHEEL_DELTA as i32) as u32),
        Event::Up(key) | Event::Down(key) => key,
    };
    let mut kb = KEYBDINPUT::default();
    match press {
        Press::Mouse(button) => {
            let flags = match (button, up) {
                (Button::Left, false) => MOUSEEVENTF_LEFTDOWN,
                (Button::Left, true) => MOUSEEVENTF_LEFTUP,
                (Button::Right, false) => MOUSEEVENTF_RIGHTDOWN,
                (Button::Right, true) => MOUSEEVENTF_RIGHTUP,
                (Button::Middle, false) => MOUSEEVENTF_MIDDLEDOWN,
                (Button::Middle, true) => MOUSEEVENTF_MIDDLEUP,
            };
            return mouse(flags, 0);
        }
        Press::Scan(_, scan) => {
            kb.wScan = scan & 0xff;
            kb.dwFlags = KEYEVENTF_SCANCODE;
            if scan >> 8 == 0xe0 {
                kb.dwFlags |= KEYEVENTF_EXTENDEDKEY;
            }
        }
        Press::Unicode(unit) => {
            kb.wScan = unit;
            kb.dwFlags = KEYEVENTF_UNICODE;
        }
        Press::Key(vk) => {
            kb.wVk = vk;
            if matches!(
                vk,
                VK_INSERT
                    | VK_DELETE
                    | VK_LEFT
                    | VK_RIGHT
                    | VK_UP
                    | VK_DOWN
                    | VK_HOME
                    | VK_END
                    | VK_PRIOR
                    | VK_NEXT
            ) {
                kb.dwFlags = KEYEVENTF_EXTENDEDKEY;
            }
        }
    }
    if up {
        kb.dwFlags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: kb },
    }
}

fn tagged(event: Event, tag: usize) -> INPUT {
    let mut input = encode(event);
    if input.r#type == INPUT_MOUSE {
        input.Anonymous.mi.dwExtraInfo = tag;
    } else {
        input.Anonymous.ki.dwExtraInfo = tag;
    }
    input
}

impl Injector for Session {
    fn send(&mut self, events: &[Event]) -> usize {
        if self.in_background() || self.passive {
            return 0;
        }
        // A fixed stack buffer keeps emergency releases allocation-free.
        let mut buffer = [INPUT::default(); 32];
        if events.len() > buffer.len() {
            return 0;
        }
        let tag = if self.plan.is_some() { stop::tag() } else { 0 };
        for (slot, event) in buffer.iter_mut().zip(events) {
            *slot = tagged(*event, tag);
        }
        // Single releases are emergency cleanup, even after cancellation.
        if self.plan.is_some() && !matches!(events, [Event::Up(_)]) {
            if self.time().is_err() || self.mouse.check().is_err() || self.time().is_err() {
                return 0;
            }
            if events.contains(&Event::Down(Press::Key(VK_ESCAPE))) {
                stop::sending_escape()
            }
        }
        // SAFETY: Each union member matches its INPUT type. The initialized
        // slice and exact native structure size stay valid through SendInput.
        unsafe { SendInput(&buffer[..events.len()], size_of::<INPUT>() as i32) as usize }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_input_method_layouts_avoid_real_keys() {
        // US, UK, German, French, Spanish and US-International (0xF___).
        for plain in [
            0x0409_0409,
            0x0809_0809,
            0x0407_0407,
            0x040c_040c,
            0x0c0a_0c0a,
            0xf001_0409,
        ] {
            assert!(!uses_ime(plain), "{plain:#x}");
        }
        for ime in [
            0x0804_0804,
            0x0411_0411,
            0x0412_0412,
            0x042a_042a,
            0x0439_0439,
            0xe001_0409,
        ] {
            assert!(uses_ime(ime), "{ime:#x}");
        }
        // Windows sign-extends layout handles to 64 bits.
        assert!(!uses_ime(0xffff_ffff_f001_0409));
        assert!(uses_ime(0xffff_ffff_e001_0411));
    }

    #[test]
    fn scan_codes_and_packets_keep_the_tag_even_on_cleanup() {
        // Inspect the local buffer only. This test never calls SendInput.
        for (press, scan, flags) in [
            (Press::Scan(VK_LSHIFT, 0x2a), 0x2a, KEYEVENTF_SCANCODE),
            (Press::Scan(VK_A, 0x1e), 0x1e, KEYEVENTF_SCANCODE),
            (
                Press::Scan(VK_DIVIDE, 0xe035),
                0x35,
                KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY,
            ),
            (Press::Unicode(0xe9), 0xe9, KEYEVENTF_UNICODE),
        ] {
            for (event, expected) in [
                (Event::Down(press), flags),
                (Event::Up(press), flags | KEYEVENTF_KEYUP),
            ] {
                let input = tagged(event, 123);
                assert_eq!(input.r#type, INPUT_KEYBOARD);
                // SAFETY: The keyboard discriminant was checked above.
                let key = unsafe { input.Anonymous.ki };
                assert_eq!(key.dwFlags, expected);
                assert_eq!(key.wVk.0, 0);
                assert_eq!(key.wScan, scan);
                assert_eq!(key.dwExtraInfo, 123);
            }
        }
    }
}
