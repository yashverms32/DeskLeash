//! What a plan may not do until the user allows it on the card. This is a
//! word list, so an icon without a name or an unusual label can pass it.
use super::{Plan, Step};
use crate::input::{Action, Check, Filter, Target};
use std::sync::LazyLock;
use windows::Win32::{
    Globalization::GetUserDefaultUILanguage,
    UI::Input::KeyboardAndMouse::{VK_DELETE, VK_RETURN, VK_SPACE},
};

pub(crate) const NEEDED: &str = "this step needs the user's approval first";
pub(crate) const DENIED: &str = "the user did not allow this; do not try another way, ask them";
pub(crate) const SILENT: &str = "nobody answered the approval card within 60 seconds";
pub(crate) const UNAVAILABLE: &str = "this plan needs approval on the panel, which is not running";
pub(crate) const DECLINED: &str =
    "the user chose Stop instead of signing in; do not try another way, ask them";
pub(crate) const UNSIGNED: &str =
    "nobody clicked Continue within 2 minutes; ask the user in chat, then send a new plan";

const WORDS: &[&str] = &[
    // Sending and publishing
    "send",
    "post",
    "publish",
    "submit",
    "share",
    "reply",
    "tweet",
    // Money
    "buy",
    "pay",
    "order",
    "purchase",
    "checkout",
    "check out",
    "subscribe",
    "transfer",
    "donate",
    "bid",
    // Deleting
    "delete",
    "remove",
    "erase",
    "empty",
    "reset",
    "uninstall",
    "discard",
    "wipe",
    // Agreeing and installing
    "accept",
    "agree",
    "allow",
    "authorize",
    "authorise",
    "approve",
    "confirm",
    "grant",
    "install",
    "sign in",
    "log in",
    "login",
];

// Console windows belong to the program inside them, so interpreters that
// take typed commands count as terminals too.
const SHELLS: &[&str] = &[
    "cmd",
    "command",
    "nu",
    "elvish",
    "ksh",
    "csh",
    "tcsh",
    "bash",
    "sh",
    "zsh",
    "fish",
    "dash",
    "gitcmd",
    "wt",
    "terminal",
    "console",
    "wezterm",
    "weztermgui",
    "alacritty",
    "hyper",
    "kitty",
    "tabby",
    "cmder",
    "rio",
    "contour",
    "ghostty",
    "terminus",
    "putty",
    "ttermpro",
    "securecrt",
    "mobaxterm",
    "ssh",
    "telnet",
    "sudo",
    "py",
    "node",
    "nodejs",
    "deno",
    "bun",
    "php",
    "lua",
    "irb",
    "jshell",
    "julia",
    "diskpart",
    "netsh",
    "wmic",
];
const SHELL_FAMILIES: &[&str] = &[
    "powershell",
    "pwsh",
    "windowsterminal",
    "openconsole",
    "conhost",
    "conemu",
    "gitbash",
    "mintty",
    "msys2",
    "cygwin",
    "wsl",
    "ubuntu",
    "debian",
    "kali",
    "nushell",
    "busybox",
    "python",
    "pypy",
    "ruby",
    "perl",
];

pub(crate) fn terminal(app: &str) -> bool {
    let name = app.to_lowercase();
    let name = name
        .strip_suffix(".exe")
        .unwrap_or(&name)
        .replace([' ', '-', '_', '.'], "");
    SHELLS.contains(&name.as_str()) || SHELL_FAMILIES.iter().any(|f| name.starts_with(f))
}

/// The word list is English, so it says nothing about buttons on a Windows in
/// another language. There every named control counts as risky. Unit tests
/// follow the English rule on any computer.
fn english() -> bool {
    static ENGLISH: LazyLock<bool> = LazyLock::new(|| {
        // SAFETY: Takes no arguments and only reads the user's setting. The
        // low ten bits are the primary language, and 9 is English.
        unsafe { GetUserDefaultUILanguage() & 0x3ff == 9 }
    });
    cfg!(test) || *ENGLISH
}
pub(crate) fn wording(label: &str) -> bool {
    risky(label, english())
}
/// Whole words only, and only in short labels. A subject line or a file name
/// in a list is content, not a button.
fn risky(label: &str, english: bool) -> bool {
    if !english {
        return !label.trim().is_empty();
    }
    let words: Vec<String> = label
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    if words.len() > 6 {
        return false;
    }
    let label = format!(" {} ", words.join(" "));
    WORDS.iter().any(|w| label.contains(&format!(" {w} ")))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Risk {
    Terminal,
    Press(String),
    ExplorerDrag,
}
impl Risk {
    pub fn press(label: &str) -> Self {
        Self::Press(label.trim().to_lowercase())
    }
}

pub(crate) fn question(risks: &[(usize, Risk)]) -> String {
    let terminal = risks.iter().any(|(_, r)| *r == Risk::Terminal);
    let mut labels: Vec<&str> = vec![];
    for (_, risk) in risks {
        if let Risk::Press(label) = risk
            && !labels.contains(&label.as_str())
        {
            labels.push(label)
        }
    }
    if risks.iter().any(|(_, r)| *r == Risk::ExplorerDrag) {
        let mut actions = vec!["drag in File Explorer"];
        if terminal {
            actions.push("use a terminal");
        }
        if !labels.is_empty() {
            actions.push("press the marked controls");
        }
        let last = actions.pop().unwrap_or_default();
        let rest = actions.join(", ");
        return if rest.is_empty() {
            format!("Let Claude {last}?")
        } else {
            format!("Let Claude {rest} and {last}?")
        };
    }
    match (terminal, labels.as_slice()) {
        (true, []) => "Let Claude use a terminal?".into(),
        (false, [label]) => format!(
            "Let Claude press {}?",
            super::sentences::quoted(label, false)
        ),
        (false, _) => "Let Claude press the marked buttons?".into(),
        (true, _) => "Let Claude use a terminal and press the marked buttons?".into(),
    }
}

pub(crate) fn sign_in(site: &str) -> String {
    format!("Please sign in to {site}, then click Continue. Check the address first.")
}

fn selected(f: &Filter, number: usize, out: &mut Vec<(usize, Risk)>) {
    if let Some(name) = f.name.as_deref().filter(|n| wording(n)) {
        out.push((number, Risk::press(name)))
    }
}
/// Pressing one of these alone activates whatever has the focus.
pub(crate) fn activates(action: &Action) -> bool {
    matches!(action, Action::Key(c) if matches!(c.keys.as_slice(), [VK_RETURN | VK_SPACE]))
}

impl Plan {
    /// Everything that is already certain before the first step.
    pub(crate) fn risks(&self) -> Vec<(usize, Risk)> {
        let mut out = vec![];
        let mut app = self.apps.first().map(String::as_str).unwrap_or_default();
        for (i, step) in self.steps.iter().enumerate() {
            let number = i + 1;
            match step {
                Step::Open(o) => {
                    app = &o.app;
                    if terminal(app) {
                        out.push((number, Risk::Terminal))
                    }
                }
                Step::Input(req, over) => {
                    // A right click pastes in many terminals.
                    if terminal(app) && !matches!(req.action, Action::Move(_) | Action::Scroll(..))
                    {
                        out.push((number, Risk::Terminal))
                    }
                    if let Action::Click(Target::Named(f), ..) | Action::Set(f, _) = &req.action {
                        selected(f, number, &mut out);
                    }
                    if matches!(req.action, Action::Click(..) | Action::Drag(_))
                        && let Some(f) = over
                    {
                        selected(f, number, &mut out);
                    }
                    if matches!(req.action, Action::Drag(_))
                        && app.eq_ignore_ascii_case("explorer.exe")
                    {
                        out.push((number, Risk::ExplorerDrag));
                    }
                    if let Action::Key(chord) = &req.action
                        && chord.keys.last() == Some(&VK_DELETE)
                        && app.eq_ignore_ascii_case("explorer.exe")
                    {
                        out.push((number, Risk::press("delete")))
                    }
                }
                _ => {}
            }
        }
        out
    }
}

/// Approvals name one step and one thing. A different button at the same
/// step has to be asked about again.
pub(crate) fn permit(allowed: &[(usize, Risk)], step: usize, risk: &Risk) -> Check<()> {
    if allowed.iter().any(|(n, r)| *n == step && r == risk) {
        Ok(())
    } else {
        Err(NEEDED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn risks(app: &str, steps: &str) -> Vec<(usize, Risk)> {
        let apps = if steps.contains("\"open\"") {
            format!(r#""{app}","cmd.exe""#)
        } else {
            format!(r#""{app}""#)
        };
        let plan = format!(r#"{{"apps":[{apps}],"steps":[{steps}]}}"#);
        super::super::read(plan.as_bytes()).unwrap().risks()
    }
    #[test]
    fn labels_match_whole_words_in_short_names_only() {
        for label in [
            "Send",
            "SEND NOW",
            "&Delete",
            "Delete...",
            "Check out",
            "Pay $12.00",
            "Sign in",
            "Don't allow",
            "Remove_item",
        ] {
            assert!(wording(label), "{label}")
        }
        for label in [
            "",
            "Sender",
            "Posture",
            "Save",
            "Orderly",
            "Checkbox",
            "Open",
            "Re: can you send me the notes from last week",
        ] {
            assert!(!wording(label), "{label}")
        }
    }
    #[test]
    fn every_named_control_counts_when_windows_is_not_english() {
        for label in ["Senden", "Speichern", "\u{9001}\u{4fe1}"] {
            assert!(risky(label, false), "{label}");
            assert!(!risky(label, true), "{label}");
        }
        assert!(!risky("  ", false));
    }
    #[test]
    fn shells_and_consoles_are_terminals() {
        for app in [
            "cmd.exe",
            "PowerShell.exe",
            "powershell_ise.exe",
            "pwsh.exe",
            "WindowsTerminal.exe",
            "python3.13.exe",
            "git-bash.exe",
            "wsl.exe",
            "node.exe",
        ] {
            assert!(terminal(app), "{app}")
        }
        for app in ["notepad.exe", "chrome.exe", "Code.exe", "explorer.exe"] {
            assert!(!terminal(app), "{app}")
        }
    }
    #[test]
    fn known_risks_before_the_first_step() {
        assert_eq!(
            risks(
                "notepad.exe",
                r#"{"do":"type","text":"send delete"},
                {"do":"click","target":{"name":"Send"}},
                {"do":"click","target":{"at":[1,2],"over":{"name":"Buy now"}}},
                {"do":"move","target":{"name":"Delete"}},
                {"do":"wait","for":{"name":"Delete"}},
                {"do":"open","app":"cmd.exe"},
                {"do":"type","text":"dir\n"},
                {"do":"click","button":"right","target":{"at":[1,2]}},
                {"do":"scroll","amount":2}"#
            ),
            [
                (2, Risk::Press("send".into())),
                (3, Risk::Press("buy now".into())),
                (6, Risk::Terminal),
                (7, Risk::Terminal),
                (8, Risk::Terminal),
            ]
        );
        assert_eq!(
            risks("explorer.exe", r#"{"do":"key","chord":"shift+delete"}"#),
            [(1, Risk::Press("delete".into()))]
        );
        assert!(risks("notepad.exe", r#"{"do":"key","chord":"delete"}"#).is_empty());
        assert_eq!(
            risks("cmd.exe", r#"{"do":"key","chord":"enter"}"#),
            [(1, Risk::Terminal)]
        );
    }
    #[test]
    fn approval_covers_one_step_and_one_label() {
        let ok = [(2, Risk::press(" Send "))];
        assert!(permit(&ok, 2, &Risk::press("send")).is_ok());
        for (step, risk) in [
            (3, Risk::press("send")),
            (2, Risk::press("delete")),
            (2, Risk::Terminal),
        ] {
            assert_eq!(permit(&ok, step, &risk), Err(NEEDED))
        }
    }
    #[test]
    fn questions_name_the_action() {
        let press = |s: &str| (1, Risk::press(s));
        assert_eq!(
            question(&[(1, Risk::Terminal)]),
            "Let Claude use a terminal?"
        );
        assert_eq!(
            question(&[press("Send"), press("send")]),
            "Let Claude press \"send\"?"
        );
        assert_eq!(
            question(&[press("a"), press("b")]),
            "Let Claude press the marked buttons?"
        );
        assert_eq!(
            question(&[press("a"), (2, Risk::Terminal)]),
            "Let Claude use a terminal and press the marked buttons?"
        );
    }

    #[test]
    fn drag_and_set_risks_are_known_before_dispatch() {
        let drag = r#"{"do":"drag","path":[[1,2],[3,4]]}"#;
        let set = r#"{"do":"set","target":{"name":"Confirm order"},"value":"24"}"#;
        let explorer = risks("EXPLORER.EXE", drag);
        assert_eq!(explorer, [(1, Risk::ExplorerDrag)]);
        assert_eq!(question(&explorer), "Let Claude drag in File Explorer?");
        assert_eq!(risks("cmd.exe", drag), [(1, Risk::Terminal)]);
        assert_eq!(
            risks("cmd.exe", set),
            [(1, Risk::Terminal), (1, Risk::press("Confirm order"))]
        );
        assert_eq!(
            question(&[
                (1, Risk::ExplorerDrag),
                (2, Risk::Terminal),
                (3, Risk::press("Send"))
            ]),
            "Let Claude drag in File Explorer, use a terminal and press the marked controls?"
        );
    }
}
