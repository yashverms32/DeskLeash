use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Capture {
    pub window: Window,
    #[serde(flatten)]
    pub tree: Option<Tree>,
    pub elapsed_ms: u128,
}

#[derive(Debug, Default, Serialize)]
pub struct Window {
    pub hwnd: String,
    pub title: String,
    pub class_name: String,
    pub pid: u32,
    pub process: Option<String>,
    pub bounds: Bounds,
    pub dpi: u32,
    pub scale: f64,
}

#[derive(Debug, Default, Serialize)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_depth: usize,
    pub max_nodes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_depth: 30,
            max_nodes: 500,
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Tree {
    pub elements: Vec<Element>,
    pub skipped: usize,
    pub truncated: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct Element {
    pub index: usize,
    pub depth: usize,
    pub parent: Option<usize>,
    pub role: String,
    pub name: String,
    pub automation_id: String,
    pub bounds: Option<Bounds>,
    pub enabled: bool,
    pub focused: bool,
    /// None means the provider did not give an explicit Boolean answer.
    pub is_password: Option<bool>,
    pub text_hidden: bool,
    pub value: Option<String>,
    /// Text on screen in a text area, when `value` can't show it.
    pub text: Option<String>,
}

// Keep the marker inside the shared text and JSON budget.
pub(crate) fn limit(s: &str) -> String {
    let mut chars = s.chars();
    let mut out: String = chars.by_ref().take(200).collect();
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

/// Prepares on-screen text: drops padding, then keeps the last 4000 characters,
/// because the newest lines of a terminal are at the bottom.
pub(crate) fn screen_text(s: &str) -> Option<String> {
    const MAX: usize = 4000;
    let lines: Vec<&str> = s.lines().map(str::trim_end).collect();
    let joined = lines.join("\n");
    let text = joined.trim_end();
    if text.is_empty() {
        return None;
    }
    let extra = text.chars().count().saturating_sub(MAX);
    if extra == 0 {
        return Some(text.to_string());
    }
    // One more is dropped to make room for the marker.
    let tail: String = text.chars().skip(extra + 1).collect();
    Some(format!("…{tail}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screen_text_drops_padding_and_keeps_the_end() {
        assert_eq!(
            screen_text("a  \r\n\r\nb   \r\n   \r\n"),
            Some("a\n\nb".into())
        );
        assert_eq!(screen_text("  \r\n  "), None);
        assert_eq!(screen_text(&"é".repeat(4000)), Some("é".repeat(4000)));
        let long = screen_text(&format!("{}end", "é".repeat(4000))).unwrap();
        assert_eq!(long.chars().count(), 4000);
        assert!(long.starts_with('…') && long.ends_with("éend"));
    }
    #[test]
    fn unicode_limit() {
        assert_eq!(limit(&"😺".repeat(200)), "😺".repeat(200));
        assert_eq!(limit(&"😺".repeat(201)), format!("{}…", "😺".repeat(199)));
    }
}
