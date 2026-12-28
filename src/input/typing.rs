//! Pick and prove keys one batch at a time. Nothing here queries the desktop.
use super::{Check, Event, Press, balanced};
use std::{iter::Peekable, str::Chars};
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_CAPITAL, VK_RETURN, VK_TAB};

pub(crate) trait Layout {
    fn ime(&self) -> bool;
    fn caps_lock(&self) -> bool;
    fn mapping(&self, unit: u16) -> Option<(VIRTUAL_KEY, u8)>;
    fn scan(&self, key: VIRTUAL_KEY) -> Option<u16>;
    // None includes dead keys, no translation and multi-unit translations.
    fn translate(&self, key: VIRTUAL_KEY, scan: u16, shift: bool) -> Option<u16>;
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Method {
    #[default]
    Auto,
    Keys,
    Set,
}

impl Method {
    pub fn parse(raw: &str) -> Check<Self> {
        match raw {
            "auto" => Ok(Self::Auto),
            "keys" => Ok(Self::Keys),
            "set" => Ok(Self::Set),
            _ => Err("method must be auto, keys or set"),
        }
    }
}

fn real_key(c: char, layout: &impl Layout) -> Option<Press> {
    if layout.ime() {
        return None;
    }
    let unit = u16::try_from(c).ok()?;
    let (vk, mods) = layout.mapping(unit)?;
    // Caps Lock can make the unshifted key produce a capital. Never rely
    // on a delayed consumer seeing Shift before it has been released.
    if mods > 1 || vk == VK_CAPITAL || (mods == 1 && !layout.caps_lock()) {
        return None;
    }
    let scan = layout.scan(vk)?;
    (layout.translate(vk, scan, false)? == unit).then_some(Press::Scan(vk, scan))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Keys,
    Packet,
    Navigation,
}

pub(super) struct Batch {
    pub events: Vec<Event>,
    pub kind: Kind,
    pub text: String,
}

fn packet(c: char) -> Batch {
    let mut events = Vec::with_capacity(4);
    // Preserve both halves of a supplementary scalar in one SendInput call.
    for unit in c.encode_utf16(&mut [0; 2]) {
        let key = Press::Unicode(*unit);
        events.extend([Event::Down(key), Event::Up(key)]);
    }
    Batch {
        events,
        kind: Kind::Packet,
        text: c.to_string(),
    }
}

// Notepad can lose the keys that follow a finished word while it checks the
// spelling. Pieces end here so that a loss never sits between two arrivals.
pub(super) fn ends_word(c: char) -> bool {
    !c.is_alphanumeric()
}

pub(super) fn next_batch(
    chars: &mut Peekable<Chars<'_>>,
    layout: &impl Layout,
    limit: usize,
) -> Option<Batch> {
    let mut events = Vec::with_capacity(32);
    let mut text = String::new();
    for _ in 0..limit {
        let Some(&c) = chars.peek() else { break };
        if matches!(c, '\n' | '\t') {
            if !events.is_empty() {
                break;
            }
            chars.next();
            let key = if c == '\n' { VK_RETURN } else { VK_TAB };
            return Some(Batch {
                events: balanced(&[Press::Key(key)]),
                kind: Kind::Navigation,
                text: c.to_string(),
            });
        }
        let Some(key) = real_key(c, layout) else {
            if !events.is_empty() {
                break;
            }
            chars.next();
            return Some(packet(c));
        };
        chars.next();
        text.push(c);
        events.extend([Event::Down(key), Event::Up(key)]);
        if ends_word(c) {
            break;
        }
    }
    (!events.is_empty()).then_some(Batch {
        events,
        kind: Kind::Keys,
        text,
    })
}

pub(crate) fn accepts_text(
    standard: bool,
    read_only: Option<bool>,
    text_pattern: bool,
) -> Check<()> {
    match read_only {
        Some(true) => Err("focused text control is read-only"),
        Some(false) => Ok(()),
        None if standard || text_pattern => Ok(()),
        None => Err("focused control does not accept text"),
    }
}

pub(crate) const MISMATCH: &str = "typed text does not match";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verification {
    Verified,
    Unavailable(&'static str),
    Mismatch,
}

// Fake app resolves scan codes after all keys are up, so Shift would
// have been lost. Decode packets as UTF-16, including surrogate pairs.
#[cfg(test)]
pub(crate) fn delivered(events: &[Event], caps: bool) -> String {
    let mut text = Vec::new();
    for e in events {
        match *e {
            Event::Down(Press::Scan(vk, _)) => {
                let c = char::from_u32(vk.0.into()).unwrap();
                text.push(if caps { c } else { c.to_ascii_lowercase() } as u16)
            }
            Event::Down(Press::Unicode(u)) => text.push(u),
            Event::Down(Press::Key(VK_RETURN)) => text.push(10),
            _ => {}
        }
    }
    String::from_utf16_lossy(&text)
}

#[cfg(test)]
#[derive(Default, Clone, Copy)]
pub(crate) struct FakeLayout {
    pub caps: bool,
    pub ime: bool,
}

#[cfg(test)]
impl Layout for FakeLayout {
    fn caps_lock(&self) -> bool {
        self.caps
    }
    fn ime(&self) -> bool {
        self.ime
    }
    fn mapping(&self, unit: u16) -> Option<(VIRTUAL_KEY, u8)> {
        let c = char::from_u32(unit.into())?;
        let (vk, modifiers) = match c {
            '!' => ('1', 1),
            '@' => ('Q', 6), // AltGr
            '#' => ('3', 2),
            '$' => ('4', 4),
            '^' => ('6', 1), // dead key
            '~' => ('~', 0), // missing scan code
            '?' => ('8', 0), // advertised mapping fails round trip
            '-' | '.' => (c, 0),
            c if c.is_ascii_alphanumeric() || c == ' ' => {
                (c.to_ascii_uppercase(), u8::from(c.is_ascii_uppercase()))
            }
            _ => return None,
        };
        Some((VIRTUAL_KEY(vk as u16), modifiers))
    }
    fn scan(&self, vk: VIRTUAL_KEY) -> Option<u16> {
        (vk.0 != b'~' as u16).then_some(vk.0)
    }
    fn translate(&self, vk: VIRTUAL_KEY, _: u16, shift: bool) -> Option<u16> {
        let c = char::from_u32(vk.0.into())?;
        let out = match c {
            '6' if shift => return None,
            '1' if shift => '!',
            c if c.is_ascii_alphabetic() && !(self.caps ^ shift) => c.to_ascii_lowercase(),
            other => other,
        };
        Some(out as u16)
    }
}
