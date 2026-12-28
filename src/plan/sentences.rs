use super::{Step, shot::Area};
use crate::{
    input::{Action, Button, Filter, Target},
    panel::Label,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

fn visible(s: &str, limit: usize) -> String {
    let mut out = String::new();
    for c in s.chars().take(limit) {
        match c {
            // Backslashes stay single, so a path reads the way it is typed.
            '\n' => out.push('↵'),
            '\t' => out.push('⇥'),
            '\u{061c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{e0000}'..='\u{e007f}' => out.extend(c.escape_unicode()),
            c if c.is_control() => out.extend(c.escape_unicode()),
            _ => out.push(c),
        }
    }
    out
}
fn display(s: &str, quote: bool, limit: usize) -> String {
    let mut out = visible(s, limit);
    if quote {
        out = format!("\"{out}\"")
    }
    let n = s.chars().count();
    if n > limit {
        out.push_str(&format!("… ({n} characters total)"))
    }
    out
}
const SHORT: usize = 80;
/// A command waiting for approval is never cut: the end can matter most.
pub(super) fn quoted(s: &str, full: bool) -> String {
    display(s, true, if full { usize::MAX } else { SHORT })
}
fn selector(f: &Filter, full: bool) -> String {
    let mut parts = vec![];
    if let Some(name) = &f.name {
        parts.push(quoted(name, full))
    }
    if let Some(id) = &f.id {
        parts.push(format!("ID {}", quoted(id, full)))
    }
    if let Some(role) = &f.role {
        let role = display(role, false, SHORT);
        parts.push(if parts.is_empty() {
            role
        } else {
            format!("({role})")
        })
    }
    parts.join(" ")
}
fn target(t: &Target, over: &Option<Filter>, full: bool) -> String {
    match t {
        Target::Center => String::new(),
        Target::Named(f) => format!(" {}", selector(f, full)),
        Target::At(p) => {
            let mut s = format!(" at {}, {}", p.x, p.y);
            if let Some(f) = over {
                s.push_str(&format!(" over {}", selector(f, full)))
            }
            s
        }
    }
}
fn key(k: &VIRTUAL_KEY) -> String {
    match *k {
        VK_CONTROL => "Ctrl",
        VK_SHIFT => "Shift",
        VK_MENU => "Alt",
        VK_LWIN => "Win",
        VK_RETURN => "Enter",
        VK_ESCAPE => "Esc",
        VK_TAB => "Tab",
        VK_BACK => "Backspace",
        VK_DELETE => "Delete",
        VK_SPACE => "Space",
        VK_INSERT => "Insert",
        VK_HOME => "Home",
        VK_END => "End",
        VK_PRIOR => "Page Up",
        VK_NEXT => "Page Down",
        VK_LEFT => "Left",
        VK_RIGHT => "Right",
        VK_UP => "Up",
        VK_DOWN => "Down",
        _ if (VK_F1.0..=VK_F24.0).contains(&k.0) => return format!("F{}", k.0 - VK_F1.0 + 1),
        _ => return char::from(k.0 as u8).to_string(),
    }
    .into()
}

impl Step {
    pub(crate) fn keyboard(&self) -> bool {
        matches!(self.label(), Label::Typing) || matches!(self, Self::Open(_))
    }
    pub(crate) fn label(&self) -> Label {
        match self {
            Self::Wait(..) | Self::SignIn(_) => Label::Waiting,
            Self::Input(r, _) => match r.action {
                Action::Click(..) | Action::Drag(_) => Label::Clicking,
                Action::Set(..) => Label::Typing,
                Action::Type(..) | Action::Key(_) => Label::Typing,
                Action::Scroll(..) => Label::Scrolling,
                Action::Move(_) => Label::Looking,
            },
            _ => Label::Looking,
        }
    }
    pub(crate) fn sentence(&self, full: bool) -> String {
        match self {
            Self::Open(o) => {
                let app = if o.app.eq_ignore_ascii_case("notepad.exe") {
                    "Notepad".into()
                } else {
                    display(&o.app, false, SHORT)
                };
                if let Some(page) = &o.page {
                    // The whole address, so the user can check the site.
                    let url = display(&page.url, false, if full { usize::MAX } else { SHORT });
                    let private = if page.private { "private " } else { "" };
                    return format!("Open {url} in a new {private}{app} window");
                }
                let mut out = format!("Open {app}");
                if let Some(n) = &o.start_name {
                    out.push_str(&format!(" from Start as {}", quoted(n, full)))
                }
                out
            }
            Self::Wait(f, gone, _) => format!(
                "Wait for {} to {}",
                selector(f, full),
                if *gone { "disappear" } else { "appear" }
            ),
            Self::SignIn(site) => format!("Wait for you to sign in to {site}"),
            Self::Expect(f, c) => {
                let mut parts = vec![];
                if let Some(on) = c.enabled {
                    parts.push(if on { "is enabled" } else { "is disabled" }.to_string())
                }
                if let Some(s) = &c.text_contains {
                    parts.push(format!("contains {}", quoted(s, full)))
                }
                if let Some(s) = &c.text_equals {
                    parts.push(format!("says {}", quoted(s, full)))
                }
                if parts.is_empty() {
                    parts.push("is present".into())
                }
                format!("Check that {} {}", selector(f, full), parts.join(" and "))
            }
            Self::Screenshot(s) => {
                let area = match (s.area, s.monitor) {
                    (Area::Window, _) => "this window".into(),
                    (Area::Screen, None) => "the whole screen".into(),
                    (_, Some(i)) => format!("monitor {i}"),
                };
                format!(
                    "Take a picture of {area}{}",
                    if s.allow_unchecked {
                        " (allow incomplete password checks)"
                    } else {
                        ""
                    }
                )
            }
            Self::Input(r, over) => match &r.action {
                Action::Move(t) => format!("Move the pointer{}", target(t, over, full)),
                Action::Drag(path) => {
                    let (a, b) = (path[0], path[path.len() - 1]);
                    let mut line = String::from("Drag");
                    if path.len() > 2 {
                        line.push_str(&format!(" along {} points", path.len()));
                    }
                    line.push_str(&format!(" from {}, {} to {}, {}", a.x, a.y, b.x, b.y));
                    if let Some(f) = over {
                        line.push_str(&format!(" over {}", selector(f, full)));
                    }
                    line
                }
                Action::Set(f, value) => {
                    format!("Set {} to {}", selector(f, full), quoted(value, full))
                }
                Action::Click(t, b, n) => {
                    let verb = match (b, n) {
                        (Button::Left, 1) => "Click",
                        (Button::Middle, 1) => "Middle-click",
                        (Button::Right, 1) => "Right-click",
                        (Button::Left, _) => "Double-click (left button)",
                        (Button::Right, _) => "Double-click (right button)",
                        (Button::Middle, _) => "Double-click (middle button)",
                    };
                    format!("{verb}{}", target(t, over, full))
                }
                Action::Scroll(t, n) => format!(
                    "Scroll {} {}{}",
                    if *n > 0 { "up" } else { "down" },
                    n.abs(),
                    target(t, over, full)
                ),
                Action::Key(c) => format!(
                    "Press {}",
                    c.keys.iter().map(key).collect::<Vec<_>>().join("+")
                ),
                Action::Type(s, _) => {
                    let mut keys = vec![];
                    if s.contains('\n') {
                        keys.push("Enter")
                    }
                    if s.contains('\t') {
                        keys.push("Tab")
                    }
                    let mut out = format!("Type {}", quoted(s, full));
                    if !keys.is_empty() {
                        out.push_str(&format!(" (includes {})", keys.join(" and ")))
                    }
                    out
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    fn sentence(step: Value) -> String {
        let p = json!({"apps":["notepad.exe","chrome.exe"],"steps":[step]});
        super::super::read(p.to_string().as_bytes()).unwrap().steps[0].sentence(false)
    }
    #[test]
    fn sentences_from_validated_steps() {
        for (step, want) in [
            (json!({"do":"open","app":"notepad.exe"}), "Open Notepad"),
            (
                json!({"do":"open","app":"notepad.exe","start_name":"Notes"}),
                "Open Notepad from Start as \"Notes\"",
            ),
            (
                json!({"do":"click","target":{"name":"Save","role":"button"}}),
                "Click \"Save\" (button)",
            ),
            (
                json!({"do":"click","button":"right","target":{"at":[640,412],"over":{"name":"Canvas"}}}),
                "Right-click at 640, 412 over \"Canvas\"",
            ),
            (
                json!({"do":"click","button":"middle","count":2,"target":{"id":"42"}}),
                "Double-click (middle button) ID \"42\"",
            ),
            (
                json!({"do":"move","target":{"at":[-3,2]}}),
                "Move the pointer at -3, 2",
            ),
            (
                json!({"do":"open","app":"chrome.exe","url":"https://a.example/in","private":true}),
                "Open https://a.example/in in a new private chrome.exe window",
            ),
            (json!({"do":"scroll","amount":-3}), "Scroll down 3"),
            (
                json!({"do":"scroll","amount":4,"target":{"name":"Pane"}}),
                "Scroll up 4 \"Pane\"",
            ),
            (json!({"do":"type","text":"Hello"}), "Type \"Hello\""),
            (
                json!({"do":"drag","path":[[-8,0],[10,4]]}),
                "Drag from -8, 0 to 10, 4",
            ),
            (
                json!({"do":"drag","path":[[1,2],[3,4],[5,6]],"over":{"name":"Canvas"}}),
                "Drag along 3 points from 1, 2 to 5, 6 over \"Canvas\"",
            ),
            (
                json!({"do":"set","target":{"name":"Font size"},"value":"24"}),
                "Set \"Font size\" to \"24\"",
            ),
            (
                json!({"do":"type","text":"A\r\nB\tC"}),
                "Type \"A↵B⇥C\" (includes Enter and Tab)",
            ),
            (json!({"do":"key","chord":"ctrl+s"}), "Press Ctrl+S"),
            (
                json!({"do":"key","chord":"alt+shift+f11"}),
                "Press Alt+Shift+F11",
            ),
            (
                json!({"do":"wait","for":{"name":"Save as"}}),
                "Wait for \"Save as\" to appear",
            ),
            (
                json!({"do":"wait","for":{"role":"Edit"},"gone":true}),
                "Wait for Edit to disappear",
            ),
            (
                json!({"do":"expect","for":{"name":"Status"},"text_equals":"Ready"}),
                "Check that \"Status\" says \"Ready\"",
            ),
            (
                json!({"do":"expect","for":{"id":"1"},"enabled":false,"text_contains":"ok"}),
                "Check that ID \"1\" is disabled and contains \"ok\"",
            ),
            (json!({"do":"screenshot"}), "Take a picture of this window"),
            (
                json!({"do":"screenshot","area":"screen"}),
                "Take a picture of the whole screen",
            ),
            (
                json!({"do":"screenshot","area":"screen","monitor":2}),
                "Take a picture of monitor 2",
            ),
        ] {
            assert_eq!(sentence(step), want)
        }
    }
    #[test]
    fn truncation_never_hides_enter_or_tab() {
        let prefix = "界".repeat(80);
        assert_eq!(
            sentence(json!({"do":"type","text":format!("{prefix}\n\t")})),
            format!("Type \"{prefix}\"… (82 characters total) (includes Enter and Tab)")
        );
        assert_eq!(
            super::visible("\u{202e}\u{2067}\0\"\\", 80),
            "\\u{202e}\\u{2067}\\u{0}\"\\"
        );
    }
    #[test]
    fn approval_shows_the_whole_command() {
        let text = format!("{}; del everything", "x".repeat(500));
        let p = json!({"app":"cmd.exe","steps":[{"do":"type","text":text}]});
        let p = super::super::read(p.to_string().as_bytes()).unwrap();
        assert_eq!(p.steps[0].sentence(true), format!("Type \"{text}\""));
        assert!(!p.steps[0].sentence(false).contains("everything"));
    }
}
