use super::super::{HOST, Process, open::policy};
use super::*;
use crate::win::{uia, vault};
use ::windows::Win32::UI::Accessibility::*;

const INCOMPLETE: &str = "password search incomplete";

pub(super) fn unchecked(incomplete: bool, allow: bool) -> Check<bool> {
    if incomplete && !allow {
        return Err(INCOMPLETE);
    }
    Ok(incomplete)
}

#[derive(Default)]
pub(super) struct Masks {
    pub windows: Vec<(HWND, u32, RECT)>,
    pub rects: Vec<RECT>,
    pub incomplete: bool,
}

fn must_mask(role: Option<UIA_CONTROLTYPE_ID>, password: Option<bool>) -> bool {
    password == Some(true)
        || (password.is_none() && (role.is_none() || role == Some(UIA_EditControlTypeId)))
}

fn controls(s: &Session, h: HWND, masks: &mut Masks) -> Check<()> {
    s.time()?;
    // SAFETY: One raw-view UIA query, metadata only. Never request text,
    // names or values. Disable default password values via cached_password.
    unsafe {
        let a = &s.automation;
        let root = a.ElementFromHandle(h).map_err(|_| INCOMPLETE)?;
        let req = a.CreateCacheRequest().map_err(|_| INCOMPLETE)?;
        for id in [
            UIA_ControlTypePropertyId,
            UIA_IsPasswordPropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_IsOffscreenPropertyId,
        ] {
            req.AddProperty(id).map_err(|_| INCOMPLETE)?;
        }
        let all = a.CreateTrueCondition().map_err(|_| INCOMPLETE)?;
        req.SetTreeFilter(&all).map_err(|_| INCOMPLETE)?;
        s.time()?;
        let list = root
            .FindAllBuildCache(TreeScope_Subtree, &all, &req)
            .map_err(|_| INCOMPLETE)?;
        let n = list.Length().map_err(|_| INCOMPLETE)?;
        if !(1..=5000).contains(&n) {
            masks.incomplete = true
        }
        for i in 0..n {
            s.time()?;
            let Ok(node) = list.GetElement(i) else {
                masks.incomplete = true;
                continue;
            };
            let role = node.CachedControlType().ok();
            if role.is_none() {
                masks.incomplete = true
            }
            let password = uia::cached_password(&node);
            if must_mask(role, password) {
                match node.CachedBoundingRectangle() {
                    Ok(r) if r.left < r.right && r.top < r.bottom => masks.rects.push(r),
                    _ if node.CachedIsOffscreen().is_ok_and(|v| v.as_bool()) => {}
                    _ => masks.incomplete = true,
                }
            }
        }
    }
    Ok(())
}

fn identity(
    s: &Session,
    h: HWND,
    p: &Process,
    apps: &[String],
    settings: &crate::data::Settings,
) -> Check<(bool, bool)> {
    let pid = p.pid;
    let mut scan = apps.iter().any(|a| p.matches(a));

    let blocked = |p: &Process| settings.blocked_apps.iter().any(|app| p.matches(app));
    let mut hide = blocked(p) || policy::sensitive(&p.path);
    if p.matches(HOST) {
        for child in selection::handles(Some(h), s.deadline.0, !s.passive)? {
            let id = selection::pid(child)?;
            if id == pid {
                continue;
            }
            let content = Process::open(id)?;
            scan |= apps.iter().any(|a| content.matches(a));
            hide |= blocked(&content) || policy::sensitive(&content.path);
        }
    }
    Ok((scan, hide))
}

pub(super) fn collect(
    s: &Session,
    apps: &[String],
    shot: &Shot,
    rect: RECT,
    settings: &crate::data::Settings,
    remote: bool,
) -> Check<Masks> {
    let mut masks = Masks::default();
    let mut handles = if shot.area == Area::Window {
        vec![s.hwnd]
    } else {
        selection::handles(None, s.deadline.0, !s.passive)?
    };
    // Some hosted windows are absent from the desktop enumeration.
    if !handles.contains(&s.hwnd) {
        handles.push(s.hwnd)
    }
    for h in handles {
        s.time()?;
        let mut scan = h == s.hwnd;
        if shot.area == Area::Screen {
            if !selection::shown(h, false)? {
                continue;
            }
            let mut r = RECT::default();
            // SAFETY: Use the full rectangle including resize borders.
            unsafe { GetWindowRect(h, &mut r) }
                .map_err(|_| "cannot establish screen privacy bounds")?;
            if r.left >= rect.right
                || r.right <= rect.left
                || r.top >= rect.bottom
                || r.bottom <= rect.top
            {
                continue;
            }
            let pid = selection::pid(h)?;
            let process = Process::open(pid);
            if process
                .as_ref()
                .is_ok_and(|p| p.matches("deskleash-panel.exe"))
            {
                continue;
            }
            masks.windows.push((h, pid, r));
            let (listed, hide) = process
                .and_then(|p| identity(s, h, &p, apps, settings))
                .unwrap_or((false, true));
            if hide || vault::titled(h) {
                masks.rects.push(r);
                continue;
            }
            scan |= listed || remote;
        }
        if scan && controls(s, h, &mut masks).is_err() {
            masks.incomplete = true
        }
        if remote && shot.area == Area::Screen && masks.incomplete && !shot.allow_unchecked {
            return Err(INCOMPLETE);
        }
    }
    s.time()?;
    Ok(masks)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn password_and_unknown_edits_are_sensitive() {
        assert!(must_mask(Some(UIA_EditControlTypeId), None));
        assert!(must_mask(Some(UIA_ButtonControlTypeId), Some(true)));
        assert!(!must_mask(Some(UIA_EditControlTypeId), Some(false)));
        assert!(!must_mask(Some(UIA_ButtonControlTypeId), None));
    }
    #[test]
    fn only_explicit_opt_in_permits_an_incomplete_search() {
        assert_eq!(unchecked(true, false), Err(INCOMPLETE));
        assert_eq!(unchecked(true, true), Ok(true));
        assert_eq!(unchecked(false, true), Ok(false));
    }
}
