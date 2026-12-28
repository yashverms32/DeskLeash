use super::*;
use crate::{
    data::Settings,
    mcp::{self, Look},
    model::{Capture, Limits},
    render,
    win::{uia, vault},
};
use serde_json::Value;

fn name(process: &Process) -> Check<&str> {
    process
        .path
        .rsplit('\\')
        .next()
        .ok_or("unknown application")
}

// ApplicationFrameHost is shared. Check each hosted process before even
// returning the caption, including when a window is covered or minimized.
pub(in crate::win) fn allowed_frame(h: HWND, p: &Process, settings: &Settings) -> Check<String> {
    allowed_frame_until(h, p, settings, Instant::now() + Duration::from_secs(2))
}

pub(super) fn allowed_frame_until(
    h: HWND,
    p: &Process,
    settings: &Settings,
    end: Instant,
) -> Check<String> {
    settings.allow(name(p)?)?;
    vault::check(h, &p.path)?;
    let mut hosted = None;
    if p.matches(HOST) {
        for child in windows::handles(Some(h), end, false)? {
            let id = windows::pid(child)?;
            if id != p.pid {
                let content = Process::open(id)?;
                settings.allow(name(&content)?)?;
                vault::check(h, &content.path)?;
                let app = name(&content)?.to_owned();
                if hosted.as_ref().is_some_and(|old| old != &app) {
                    return Err("ambiguous hosted window");
                }
                hosted = Some(app)
            }
        }
        return hosted.ok_or("unresolved hosted window");
    }
    Ok(name(p)?.into())
}

fn list(settings: &Settings) -> Check<Value> {
    let front = window::foreground_identity().ok();
    let mut lines = Vec::new();
    for h in windows::handles(None, Instant::now() + Duration::from_secs(10), false)? {
        if !windows::shown(h, true).unwrap_or(false) {
            continue;
        }
        let Ok(p) = windows::pid(h).and_then(Process::open) else {
            continue;
        };
        if p.matches("deskleash-panel.exe") {
            continue;
        }
        match allowed_frame(h, &p, settings) {
            Ok(app) => {
                let Ok(title) = window::title(h) else {
                    continue;
                };
                if windows::pid(h) != Ok(p.pid) || !p.running() || vault::titled(h) {
                    continue;
                }
                lines.push(format!(
                    "window={:#x} front={} app={app:?} title={title:?}",
                    h.0 as usize,
                    front == Some((h, p.pid))
                ))
            }
            Err(vault::PRIVATE) => lines.push("hidden password manager window".to_owned()),
            Err(_) => {}
        }
    }
    Ok(mcp::result(&lines.join("\n"), false))
}

fn target(l: &Look, settings: &Settings, end: Instant) -> Check<(HWND, Process, String)> {
    let handles = if let Some(raw) = l.handle {
        let h = HWND(raw as *mut _);
        // SAFETY: Listed targets are top-level windows. A child handle
        // could otherwise name the panel's embedded WebView renderer.
        if unsafe { GetAncestor(h, GA_ROOT) } != h {
            return Err("expected a top-level window");
        }
        vec![h]
    } else if l.app.is_some() {
        windows::handles(None, end, false)?
    } else {
        vec![
            window::foreground_identity()
                .map_err(|_| "no foreground window")?
                .0,
        ]
    };
    let mut reason = "no matching visible window";
    for mut h in handles {
        if Instant::now() >= end {
            return Err("window search timed out");
        }
        if !windows::shown(h, true).unwrap_or(false) {
            continue;
        }
        let Ok(p) = windows::pid(h).and_then(Process::open) else {
            continue;
        };
        if let Some(app) = &l.app
            && !p.matches(app)
            && !p.matches(HOST)
        {
            continue;
        }
        if p.matches("deskleash-panel.exe") {
            continue;
        }
        if l.handle.is_none() {
            let Ok(main) = windows::main_window(h) else {
                continue;
            };
            if windows::pid(main) != Ok(p.pid) {
                continue;
            }
            h = main;
        }
        match allowed_frame_until(h, &p, settings, end) {
            Ok(app)
                if l.app
                    .as_ref()
                    .is_none_or(|a| crate::win::service::same_name(a, &app)) =>
            {
                return Ok((h, p, app));
            }
            Err(why) => reason = why,
            _ => {}
        }
    }
    Err(reason)
}

fn read_tree(
    s: &Session,
    root: Element,
    depth: usize,
    left: &mut usize,
    start: Instant,
    settings: &Settings,
) -> Check<String> {
    s.check()?;
    let request =
        uia::create_request(&s.automation, s.deadline).map_err(|_| "cannot prepare UIA capture")?;
    let limits = Limits {
        max_depth: depth,
        max_nodes: *left,
    };
    let tree = uia::subtree(
        root,
        limits,
        &request,
        s.deadline,
        Some((s.hwnd, &s.automation)),
    )
    .map_err(|_| "UIA text unavailable")?;
    let truncated = tree.truncated;
    let (_, mut window) =
        window::describe(s.hwnd, s.frame.pid).map_err(|_| "cannot describe window")?;
    windows::validate_read(&s.pin)?;
    allowed_frame(s.hwnd, &s.frame, settings)?;
    *left = left.saturating_sub(tree.elements.len());
    window.process = Some(s.app.clone());
    let mut out = render::text(&Capture {
        window,
        tree: Some(tree),
        elapsed_ms: start.elapsed().as_millis(),
    });
    if truncated {
        out.push_str("\nTruncated. Use under to inspect one subtree.")
    }
    Ok(out)
}

fn still_owned(s: &Session, owner: &Session) -> bool {
    s.hwnd == owner.hwnd
        || windows::shown(s.hwnd, false) == Ok(true)
            && windows::pid(s.hwnd) == Ok(s.frame.pid)
            && windows::owned_by(s.hwnd, owner.hwnd, || Ok(())) == Ok(true)
}

fn read_under(
    s: &Session,
    popups: &[Session],
    l: &Look,
    filter: &Filter,
    start: Instant,
    settings: &Settings,
) -> Check<String> {
    // Search metadata across all windows before reading any values.
    let mut hits = Vec::new();
    let mut seen = Vec::new();
    for window in std::iter::once(s).chain(popups) {
        if !still_owned(window, s) {
            continue;
        }
        let matches = window.scan(&window.pin, filter, false).and_then(|hits| {
            window.check()?;
            Ok(hits)
        });
        if still_owned(window, s) {
            let mut matches = matches?;
            s.only_new(&mut seen, &mut matches)?;
            hits.extend(matches.into_iter().map(|(e, _)| (window, e)));
        }
    }
    hits.retain(|(w, _)| still_owned(w, s));
    input::unique(hits.len(), !s.deadline.expired())?;
    let (window, root) = hits.pop().ok_or("no matching control")?;
    let result = (|| {
        window.under(&root, &window.root)?;
        mouse::still_matches(&root, filter)?;
        read_tree(
            window,
            root,
            l.depth.unwrap_or(30),
            &mut l.max_items.unwrap_or(500),
            start,
            settings,
        )
    })();
    if still_owned(window, s) {
        result
    } else {
        Err("no matching control")
    }
}

fn read(
    s: &Session,
    l: &Look,
    start: Instant,
    settings: &Settings,
    app_windows: bool,
) -> Check<String> {
    let mut popups = Vec::new();
    let mut skipped = 0;
    if app_windows {
        for h in shot::popups(s)?.into_iter().take(shot::POPUPS) {
            match shot::for_window(s, h, settings) {
                Ok(popup) => popups.push(popup),
                Err(_) if windows::shown(h, false) != Ok(true) => {}
                Err(vault::PRIVATE | "unresolved hosted window") => {}
                // A search must see every window to prove its match is unique.
                Err(why) if l.under.is_some() => return Err(why),
                Err(_) => skipped += 1,
            }
        }
    }
    if let Some(filter) = &l.under {
        return read_under(s, &popups, l, filter, start, settings);
    }
    let mut left = l.max_items.unwrap_or(500);
    let mut parts = Vec::new();
    for window in std::iter::once(s).chain(&popups) {
        if !still_owned(window, s) {
            continue;
        }
        if left == 0 || !parts.is_empty() && s.deadline.expired() {
            parts.push("Truncated. Use under to inspect one subtree.".into());
            break;
        }
        let mut remaining = left;
        let result = read_tree(
            window,
            window.root.clone(),
            l.depth.unwrap_or(30),
            &mut remaining,
            start,
            settings,
        );
        if still_owned(window, s) {
            match result {
                Ok(text) => {
                    parts.push(text);
                    left = remaining;
                }
                // One toolbar that can't be read must not hide the app's text.
                Err(_) if window.hwnd != s.hwnd => skipped += 1,
                Err(why) => return Err(why),
            }
        }
    }
    if skipped > 0 {
        parts.push(format!("popups_missing={skipped}"));
    }
    Ok(parts.join("\n"))
}

pub(in crate::win) fn observe(client: Rc<Client>, l: Look, settings: &Settings) -> Check<Value> {
    if l.list {
        return list(settings);
    }
    let start = Instant::now();
    let deadline = Deadline(start + Duration::from_secs(10));
    let (h, p, app) = target(&l, settings, deadline.0)?;
    let pin = Pin::new(h, p, &client.automation)?;
    let s = Session::bind(pin, &app, client, deadline, None, None, true)?;
    let app_windows = l.handle.is_none() || windows::main_window(h)? == h;
    let mut parts = Vec::new();
    if l.text() {
        parts.push(mcp::text(&read(&s, &l, start, settings, app_windows)?));
    }
    if let Some(options) = l.shot() {
        let picture = shot::picture(
            &s,
            std::slice::from_ref(&app),
            &options,
            settings,
            true,
            app_windows,
        )?;
        let mapping = serde_json::to_string(&picture.mapping).map_err(|_| "invalid mapping")?;
        let mut label = format!("mapping={mapping} unchecked={}", picture.unchecked);
        if picture.popups_missing != 0 {
            label.push_str(&format!(" popups_missing={}", picture.popups_missing));
        }
        parts.push(mcp::text(&label));
        parts.push(mcp::image(picture.png.as_deref().ok_or("missing PNG")?));
    }
    // The renderer can return a safely truncated tree at its deadline.
    // Still verify identity and privacy, without requiring extra UIA time.
    windows::validate_read(&s.pin)?;
    if allowed_frame(h, &s.frame, settings)? != app {
        return Err("window changed");
    }
    let mut answer = serde_json::json!({"isError":false});
    answer["content"] = Value::Array(parts);
    Ok(answer)
}
