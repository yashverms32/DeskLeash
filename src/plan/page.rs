//! A web page that `open` loads in a browser window of its own.
use crate::input::Check;

#[derive(Debug, PartialEq)]
pub(crate) struct Page {
    pub url: String,
    pub private: bool,
}

const ADDRESS: &str = "url must be a plain http or https address";

/// The switch for a private window. Other browsers read a command line in
/// their own way, so they are refused.
pub(crate) fn private_switch(app: &str) -> Option<&'static str> {
    match app.to_ascii_lowercase().as_str() {
        "chrome.exe" | "brave.exe" => Some("--incognito"),
        "msedge.exe" => Some("--inprivate"),
        _ => None,
    }
}

fn host(host: &str) -> bool {
    host.len() <= 253
        && host.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

impl Page {
    pub fn new(app: &str, url: String, private: bool) -> Check<Self> {
        if private_switch(app).is_none() {
            return Err("url needs chrome.exe, msedge.exe or brave.exe");
        }
        // The address goes on the browser's command line, between quotes.
        // Nothing in it may end the quotes or start another argument.
        if url.len() > 2000
            || !url
                .bytes()
                .all(|b| b.is_ascii_graphic() && !b"\"\\<>^`{|}".contains(&b))
        {
            return Err(ADDRESS);
        }
        let (scheme, rest) = url.split_once("://").ok_or(ADDRESS)?;
        if !["http", "https"]
            .iter()
            .any(|s| s.eq_ignore_ascii_case(scheme))
        {
            return Err(ADDRESS);
        }
        // An @ would hide the real site behind a name that looks like another.
        let site = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let (name, port) = site.split_once(':').unwrap_or((site, "0"));
        if !host(name) || port.parse::<u16>().is_err() || port.starts_with('+') {
            return Err(ADDRESS);
        }
        Ok(Self { url, private })
    }

    /// Always a new window, so the plan knows which one is its own.
    pub fn command(&self, path: &str, app: &str) -> Option<String> {
        let switch = private_switch(app)?;
        let private = if self.private {
            format!(" {switch}")
        } else {
            String::new()
        };
        (!path.contains('"')).then(|| format!("\"{path}\" --new-window{private} \"{}\"", self.url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_web_addresses_in_known_browsers() {
        for good in [
            "https://outlook.office.com/mail/",
            "HTTP://localhost:8123/test.html?a=1&b=%20c#top",
            "https://example.com",
        ] {
            assert!(
                Page::new("Chrome.exe", good.into(), false).is_ok(),
                "{good}"
            );
        }
        for bad in [
            "",
            "example.com",
            "file:///C:/private.txt",
            "javascript:alert(1)",
            "chrome://settings",
            "https://",
            "https:///path",
            "https://a..b/",
            "https://google.com@evil.example/",
            "https://google.com:pass@evil.example/",
            "https://a.example:99999/",
            "https://a.example:+1/",
            "https://a.example/\" --load-extension=x",
            "https://a.example/ --incognito",
            "https://a.example/\\",
            "https://a.example/\n",
            "https://gооgle.com/",
        ] {
            assert_eq!(
                Page::new("chrome.exe", bad.into(), false),
                Err(ADDRESS),
                "{bad}"
            );
        }
        let long = format!("https://a.example/{}", "x".repeat(2000));
        assert_eq!(Page::new("chrome.exe", long, false), Err(ADDRESS));
        assert!(Page::new("notepad.exe", "https://a.example".into(), false).is_err());
        assert!(Page::new("firefox.exe", "https://a.example".into(), false).is_err());
    }

    #[test]
    fn command_line_holds_one_window_and_one_address() {
        let page = |app: &str, private| {
            Page::new(app, "https://a.example/x".into(), private)
                .unwrap()
                .command(r"C:\Program Files\b.exe", app)
                .unwrap()
        };
        let path = r#""C:\Program Files\b.exe" --new-window"#;
        assert_eq!(
            page("chrome.exe", false),
            format!(r#"{path} "https://a.example/x""#)
        );
        assert_eq!(
            page("msedge.exe", true),
            format!(r#"{path} --inprivate "https://a.example/x""#)
        );
        let page = Page::new("chrome.exe", "https://a.example".into(), true).unwrap();
        assert_eq!(page.command("C:\\a\" --bad", "chrome.exe"), None);
    }
}
