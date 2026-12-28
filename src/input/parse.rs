use super::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

fn named_key(name: &str) -> Check<VIRTUAL_KEY> {
    Ok(match name {
        "enter" | "return" => VK_RETURN,
        "tab" => VK_TAB,
        "space" => VK_SPACE,
        "esc" | "escape" => VK_ESCAPE,
        "backspace" => VK_BACK,
        "delete" | "del" => VK_DELETE,
        "insert" => VK_INSERT,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" => VK_PRIOR,
        "pagedown" => VK_NEXT,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "up" => VK_UP,
        "down" => VK_DOWN,
        _ if name.len() == 1 && name.as_bytes()[0].is_ascii_alphanumeric() => {
            VIRTUAL_KEY(name.as_bytes()[0].to_ascii_uppercase() as u16)
        }
        _ => {
            let number = name
                .strip_prefix('f')
                .and_then(|s| s.parse::<u16>().ok())
                .filter(|n| (1..=24).contains(n))
                .ok_or("unsupported key")?;
            VIRTUAL_KEY(VK_F1.0 + number - 1)
        }
    })
}

pub(crate) fn chord(raw: &str) -> Check<Chord> {
    let mut modifiers = Vec::new();
    let mut main = None;
    for name in raw.to_ascii_lowercase().split('+') {
        let modifier = match name {
            "ctrl" => VK_CONTROL,
            "alt" => VK_MENU,
            "shift" => VK_SHIFT,
            "win" => VK_LWIN,
            _ => {
                if main.replace(named_key(name)?).is_some() {
                    return Err("expected one non-modifier key");
                }
                continue;
            }
        };
        if modifiers.contains(&modifier) {
            return Err("duplicate modifier");
        }
        modifiers.push(modifier);
    }
    let key = main.ok_or("missing non-modifier key")?;
    let ctrl = modifiers.contains(&VK_CONTROL);
    let alt = modifiers.contains(&VK_MENU);
    let win = modifiers.contains(&VK_LWIN);
    let refused = win
        || (ctrl && alt && key == VK_DELETE)
        || (alt && matches!(key, VK_TAB | VK_ESCAPE))
        || (ctrl && key == VK_ESCAPE);
    // Most shortcuts cannot enter text. Paste can, and Ctrl+Alt is AltGr, which
    // types characters on many keyboard layouts.
    let enters_text = !(ctrl || alt) || (ctrl && (alt || key == VK_V));
    modifiers.push(key);
    Ok(Chord {
        keys: modifiers,
        password_check: enters_text,
        refused,
    })
}

const BROWSERS: &[&str] = &[
    "chrome.exe",
    "chromium.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
    "arc.exe",
    "librewolf.exe",
    "waterfox.exe",
    "zen.exe",
];
/// Default browser shortcuts that fill a password, open a vault or copy a new
/// password. Only the user may press them, whichever manager is installed.
fn manager_shortcut(keys: &[VIRTUAL_KEY]) -> bool {
    let Some((key, held)) = keys.split_last() else {
        return false;
    };
    let held = |modifiers: &[VIRTUAL_KEY]| {
        held.len() == modifiers.len() && modifiers.iter().all(|m| held.contains(m))
    };
    // Bitwarden, then 1Password and Proton Pass.
    held(&[VK_CONTROL, VK_SHIFT]) && matches!(*key, VK_L | VK_Y | VK_9 | VK_X | VK_SPACE)
        // KeePassXC
        || held(&[VK_MENU, VK_SHIFT]) && matches!(*key, VK_U | VK_P | VK_O | VK_G)
        // LastPass
        || held(&[VK_MENU]) && matches!(*key, VK_PRIOR | VK_NEXT)
}
pub(crate) fn leave_manager_alone(app: &str, action: &Action) -> Check<()> {
    let refused = match action {
        Action::Key(c) => {
            BROWSERS.iter().any(|b| b.eq_ignore_ascii_case(app)) && manager_shortcut(&c.keys)
        }
        Action::Click(Target::Named(f), ..) | Action::Set(f, _) => f.names_manager(),
        _ => false,
    };
    if refused { Err(MANAGER) } else { Ok(()) }
}

pub(crate) fn normalize(raw: &str) -> Check<String> {
    if raw.is_empty() || raw.chars().take(10_001).count() > 10_000 {
        return Err("type requires 1 to 10000 characters");
    }
    if raw
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        return Err("unsupported control character");
    }
    Ok(raw.replace("\r\n", "\n").replace('\r', "\n"))
}

pub(crate) fn set_value(value: String) -> Check<String> {
    if !(1..=200).contains(&value.chars().count()) {
        return Err("set requires 1 to 200 characters");
    }
    if value.chars().any(char::is_control) {
        return Err("unsupported control character");
    }
    Ok(value)
}

pub(crate) fn drag_path(path: Vec<[i32; 2]>) -> Check<Vec<Point>> {
    if !(2..=200).contains(&path.len()) {
        return Err("drag requires 2 to 200 points");
    }
    let points: Vec<_> = path.into_iter().map(|[x, y]| Point { x, y }).collect();
    let mut length = 0.0;
    for pair in points.windows(2) {
        if pair[0] == pair[1] {
            return Err("drag has equal neighboring points");
        }
        length += pair[0].distance(pair[1]);
    }
    if length > 7500.0 {
        return Err("drag path exceeds 7500 pixels");
    }
    Ok(points)
}

fn point(raw: &str) -> Check<Point> {
    let error = "--at requires X,Y";
    let (x, y) = raw.split_once(',').ok_or(error)?;
    Ok(Point {
        x: x.parse().map_err(|_| error)?,
        y: y.parse().map_err(|_| error)?,
    })
}

#[derive(Default)]
pub(crate) struct Options {
    app: Option<String>,
    delay: u64,
    json: bool,
    arg: Option<String>,
    method: Method,
    pub(crate) at: Option<Point>,
    pub(crate) filter: Filter,
    pub(crate) button: Option<Button>,
    count: Option<usize>,
    amount: Option<i32>,
}

impl Options {
    pub(crate) fn target(&self, required: bool) -> Check<Target> {
        let f = &self.filter;
        let named = f.name.is_some() || f.id.is_some();
        if let Some(at) = self.at {
            if named || f.role.is_some() {
                return Err("--at conflicts with --name, --id and --role");
            }
            return Ok(Target::At(at));
        }
        if named {
            return Ok(Target::Named(f.clone()));
        }
        if required || f.role.is_some() {
            return Err("provide --at, --name or --id");
        }
        Ok(Target::Center)
    }

    pub(crate) fn option(&mut self, command: &str, flag: &str, raw: &str) -> Check<()> {
        let pointer = matches!(command, "move" | "click" | "scroll");
        match flag {
            "--method" if command == "type" => self.method = Method::parse(raw)?,
            "--app" => {
                if raw.len() <= 4
                    || !raw.to_ascii_lowercase().ends_with(".exe")
                    || raw.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
                    || raw.chars().any(char::is_control)
                {
                    return Err("--app requires an executable base name ending in .exe");
                }
                self.app = Some(raw.to_owned());
            }
            "--delay" => {
                self.delay = raw
                    .parse()
                    .ok()
                    .filter(|n| *n <= 60)
                    .ok_or("invalid delay")?
            }
            "--at" if pointer => self.at = Some(point(raw)?),
            "--name" if pointer && !raw.is_empty() => self.filter.name = Some(raw.to_owned()),
            "--role" if pointer && !raw.is_empty() => self.filter.role = Some(raw.to_owned()),
            "--id" if pointer && !raw.is_empty() => self.filter.id = Some(raw.to_owned()),
            "--button" if command == "click" => {
                self.button = Some(match raw {
                    "left" => Button::Left,
                    "right" => Button::Right,
                    "middle" => Button::Middle,
                    _ => return Err("invalid button"),
                })
            }
            "--count" if command == "click" => {
                self.count = Some(
                    raw.parse()
                        .ok()
                        .filter(|n| matches!(n, 1 | 2))
                        .ok_or("invalid click count")?,
                )
            }
            "--amount" if command == "scroll" => {
                self.amount = Some(
                    raw.parse()
                        .ok()
                        .filter(|n| *n != 0 && (-50..=50).contains(n))
                        .ok_or("invalid scroll amount")?,
                )
            }
            _ => return Err("invalid option or missing value"),
        }
        Ok(())
    }
}

pub fn parse(args: &[String]) -> Check<Request> {
    let mut iter = args.iter();
    let command = iter.next().ok_or("missing action")?.as_str();
    let mut opts = Options::default();
    let mut seen = Vec::new();
    while let Some(flag) = iter.next() {
        if matches!(command, "type" | "key") && (!flag.starts_with("--") || flag == "--") {
            if opts.arg.is_some() {
                return Err("unexpected positional argument");
            }
            let arg = if flag == "--" {
                iter.next().ok_or("missing text")?
            } else {
                flag
            };
            opts.arg = Some(arg.clone());
            continue;
        }
        if seen.contains(&flag) {
            return Err("duplicate option");
        }
        seen.push(flag);
        if flag == "--json" {
            opts.json = true;
            continue;
        }
        let raw = iter.next().ok_or("missing option value")?;
        opts.option(command, flag, raw)?;
    }
    let action = match command {
        "type" => Action::Type(
            normalize(opts.arg.as_deref().ok_or("missing text")?)?,
            opts.method,
        ),
        "key" => Action::Key(chord(opts.arg.as_deref().ok_or("missing chord")?)?),
        "move" => Action::Move(opts.target(true)?),
        "click" => Action::Click(
            opts.target(true)?,
            opts.button.unwrap_or(Button::Left),
            opts.count.unwrap_or(1),
        ),
        "scroll" => Action::Scroll(opts.target(false)?, opts.amount.ok_or("missing --amount")?),
        _ => return Err("unknown input command"),
    };
    let app = opts.app.ok_or("missing --app")?;
    leave_manager_alone(&app, &action)?;
    Ok(Request {
        click: Default::default(),
        app,
        json: opts.json,
        delay: opts.delay,
        action,
    })
}
