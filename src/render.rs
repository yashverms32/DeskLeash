use crate::model::{Capture, Element, limit};

fn escape(s: &str) -> String {
    escape_all(&limit(s))
}

fn escape_all(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Invisible or reordering characters could hide text from a human reader.
            '\u{061c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{e0000}'..='\u{e007f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => out.extend(ch.escape_unicode()),
            c if c.is_control() => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

fn element_line(e: &Element) -> String {
    let mut line = format!(
        "{}[{}] {} \"{}\"",
        "  ".repeat(e.depth),
        e.index,
        e.role,
        escape(&e.name)
    );
    if !e.automation_id.is_empty() {
        line.push_str(&format!(" id=\"{}\"", escape(&e.automation_id)));
    }
    if e.focused {
        line.push_str(" focused");
    }
    if !e.enabled {
        line.push_str(" disabled");
    }
    if e.is_password == Some(true) {
        line.push_str(" password");
    } else if e.text_hidden {
        line.push_str(" text-hidden");
    } else if e.is_password == Some(false) {
        if let Some(value) = &e.value {
            line.push_str(&format!(" value=\"{}\"", escape(value)));
        }
        if let Some(text) = &e.text {
            // Already limited by screen_text(), to more than other fields.
            line.push_str(&format!(" text=\"{}\"", escape_all(text)));
        }
    }
    line
}

pub fn text(c: &Capture) -> String {
    let w = &c.window;
    let b = &w.bounds;
    let app = match &w.process {
        Some(s) => escape(s),
        None => "null".into(),
    };
    let mut out = format!(
        "window \"{}\" app={} pid={} hwnd={} bounds={},{} {}x{} scale={}",
        escape(&w.title),
        app,
        w.pid,
        w.hwnd,
        b.x,
        b.y,
        b.width,
        b.height,
        w.scale
    );
    if let Some(tree) = &c.tree {
        for e in &tree.elements {
            out.push('\n');
            out.push_str(&element_line(e));
        }
        out.push_str(&format!(
            "\n-- {} elements, {} skipped, truncated={}, {} ms",
            tree.elements.len(),
            tree.skipped,
            tree.truncated,
            c.elapsed_ms
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Tree, Window};
    #[test]
    fn screen_text_stays_on_one_line_and_passwords_show_nothing() {
        let mut e = Element {
            role: "Text".into(),
            enabled: true,
            is_password: Some(false),
            text: Some(format!("{}\nend", "x".repeat(300))),
            ..Default::default()
        };
        assert!(element_line(&e).ends_with("xxx\\nend\""));
        e.is_password = Some(true);
        e.value = Some("secret".into());
        assert_eq!(element_line(&e), "[0] Text \"\" password");
    }
    #[test]
    fn unknown_password_only_flags_hidden_content() {
        let mut e = Element {
            role: "Edit".into(),
            enabled: true,
            text_hidden: true,
            ..Default::default()
        };
        assert_eq!(element_line(&e), "[0] Edit \"\" text-hidden");
        e.text_hidden = false;
        assert_eq!(element_line(&e), "[0] Edit \"\"");
    }
    #[test]
    fn one_line() {
        assert_eq!(
            escape("a\"\\\n\r\t\0\u{85}\u{202e}\u{2066}\u{2028}"),
            r#"a\"\\\n\r\t\u{0}\u{85}\u{202e}\u{2066}\u{2028}"#
        );
        assert_eq!(escape(&"é".repeat(201)).chars().count(), 200);
    }
    #[test]
    fn compact_text() {
        let mut c = Capture {
            window: Window {
                title: "a\nb".into(),
                hwnd: "0x1".into(),
                scale: 1.25,
                ..Default::default()
            },
            tree: None,
            elapsed_ms: 42,
        };
        let header = r#"window "a\nb" app=null pid=0 hwnd=0x1 bounds=0,0 0x0 scale=1.25"#;
        assert_eq!(text(&c), header);
        c.tree = Some(Tree {
            elements: vec![
                Element {
                    role: "Window".into(),
                    enabled: true,
                    ..Default::default()
                },
                Element {
                    role: "Edit".into(),
                    depth: 1,
                    is_password: Some(false),
                    index: 1,
                    automation_id: "id".into(),
                    focused: true,
                    value: Some("x\n".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        assert_eq!(
            text(&c),
            format!(
                "{header}\n[0] Window \"\"\n  [1] Edit \"\" id=\"id\" focused disabled value=\"x\\n\"\n-- 2 elements, 0 skipped, truncated=false, 42 ms"
            )
        );
    }
}
