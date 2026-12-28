use super::{
    press::{Call, Worker},
    *,
};
use crate::win::uia;

const READ_ONLY: &str = "control is read-only";
const RANGE: &str = "value must be a finite number within the control range";
const UNSUPPORTED: &str = "control does not support setting a value";
const SELECT: &str = "could not select the old text, nothing was typed";
const EDIT_LIMIT: &str = "set requires a single-line edit with at most 200 existing characters";

/// The number a text starts with, and what follows it, like a unit.
fn number_prefix(text: &str) -> Option<(f64, &str)> {
    let text = text.trim();
    let mut bytes = text.bytes().peekable();
    let mut eat = |test: fn(u8) -> bool| bytes.next_if(|&b| test(b)).is_some();
    eat(|b| matches!(b, b'+' | b'-'));
    while eat(|b| b.is_ascii_digit()) {}
    if eat(|b| b == b'.') {
        while eat(|b| b.is_ascii_digit()) {}
    }
    let mantissa = text.len() - bytes.clone().count();
    let exp = &text[mantissa..];
    let end = if let Some(exp) = exp.strip_prefix(['e', 'E']) {
        let digits = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        let count = digits.bytes().take_while(u8::is_ascii_digit).count();
        if count == 0 {
            mantissa
        } else {
            mantissa + 1 + exp.len() - digits.len() + count
        }
    } else {
        mantissa
    };
    let value = text[..end].parse::<f64>().ok().filter(|v| v.is_finite())?;
    Some((value, text[end..].trim_start()))
}

/// "20" is shown as "20 pixel" or "20%". Only a unit may be added: a time or a
/// date must match as text, or 12:30 would pass for 12:45.
fn same_value(wanted: &str, shown: &str) -> bool {
    if wanted.trim() == shown.trim() {
        return true;
    }
    let unit = |s: &str| s.chars().all(|c| c.is_alphabetic() || "%°\"'".contains(c));
    match (number_prefix(wanted), number_prefix(shown)) {
        (Some((a, x)), Some((b, y))) => a == b && (x.is_empty() || x == y) && unit(y),
        _ => false,
    }
}

fn verified(
    r: &mut input::Report,
    shown: Option<String>,
    matches: impl FnOnce(&str) -> bool,
) -> Check<()> {
    let Some(shown) = shown else {
        r.status = "not_verified";
        return Ok(());
    };
    r.value = Some(input::clean(&shown));
    if !matches(&shown) {
        return Err(input::SET_MISMATCH);
    }
    r.status = "verified";
    Ok(())
}

fn role(e: &Element) -> Check<UIA_CONTROLTYPE_ID> {
    // SAFETY: This is metadata on a retained live element.
    unsafe { e.CurrentControlType() }.map_err(|_| "control role unavailable")
}

fn value_pattern(e: &Element) -> Option<IUIAutomationValuePattern> {
    // SAFETY: The pattern ID matches the requested interface.
    unsafe { e.GetCurrentPatternAs(UIA_ValuePatternId) }.ok()
}

fn enabled(e: &Element, editable: bool) -> Check<()> {
    // SAFETY: Only metadata, no value is read here.
    if !unsafe { e.CurrentIsEnabled() }.is_ok_and(|v| v.as_bool()) {
        return Err("control disabled");
    }
    match uia::current_password(e) {
        Some(true) => Err("password field"),
        None if editable => Err("unknown password state"),
        _ => Ok(()),
    }
}

fn opens(e: &Element) -> bool {
    // SAFETY: The pattern ID matches the requested interface.
    unsafe {
        e.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
    }
    .is_ok()
}

fn writable(p: &IUIAutomationValuePattern) -> Check<()> {
    // SAFETY: This pattern belongs to the selected control.
    if unsafe { p.CurrentIsReadOnly() }.is_ok_and(|v| !v.as_bool()) {
        Ok(())
    } else {
        Err(READ_ONLY)
    }
}

fn text_range(e: &Element) -> Check<IUIAutomationTextRange> {
    // SAFETY: TextPattern and its range belong to the identified edit.
    unsafe {
        e.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .and_then(|p| p.DocumentRange())
    }
    .map_err(|_| UNSUPPORTED)
}

/// Whether all of the old text is selected. None if the control can't tell.
fn all_selected(e: &Element, old: &str) -> Option<bool> {
    let old = old.trim();
    if old.is_empty() {
        return Some(true);
    }
    // SAFETY: The selection belongs to the identified edit, whose text has at
    // most 200 characters. One more shows that something else is selected.
    let text = unsafe {
        let pattern: IUIAutomationTextPattern = e.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
        let ranges = pattern.GetSelection().ok()?;
        if ranges.Length().ok()? != 1 {
            return Some(false);
        }
        ranges.GetElement(0).ok()?.GetText(1001).ok()?
    };
    Some(String::from_utf16_lossy(&text).trim() == old)
}

fn writable_edit(e: &Element, value: Option<&IUIAutomationValuePattern>) -> Check<()> {
    if let Some(p) = value {
        return writable(p);
    }
    let range = text_range(e)?;
    // SAFETY: Query a read-only attribute of this edit's live range.
    let read_only =
        unsafe { range.GetAttributeValue(UIA_IsReadOnlyAttributeId) }.map_err(|_| READ_ONLY)?;
    if read_only.vt() != ::windows::Win32::System::Variant::VT_BOOL
        || bool::try_from(&read_only) != Ok(false)
    {
        return Err(READ_ONLY);
    }
    Ok(())
}

fn single_line(e: &Element, old: &str) -> Check<()> {
    if role(e)? == UIA_DocumentControlTypeId {
        return Err(EDIT_LIMIT);
    }
    // SAFETY: Query metadata only; native edit style is a read-only query.
    let multiline = unsafe {
        let h = e.CurrentNativeWindowHandle().map_err(|_| EDIT_LIMIT)?;
        let aria = e.CurrentAriaProperties().unwrap_or_default();
        let class = if h.0.is_null() {
            String::new()
        } else {
            windows::class(h).to_ascii_lowercase()
        };
        let native = (class == "edit" || class.starts_with("richedit"))
            && GetWindowLongW(h, GWL_STYLE) & ES_MULTILINE != 0;
        native
            || String::from_utf16_lossy(&aria)
                .split(';')
                .any(|p| p == "multiline=true")
    };
    if multiline
        || old.contains(['\r', '\n', '\u{2028}', '\u{2029}'])
        || old.chars().take(201).count() > 200
    {
        return Err(EDIT_LIMIT);
    }
    Ok(())
}

fn expanded(p: &IUIAutomationExpandCollapsePattern) -> Check<bool> {
    // SAFETY: Read-only state of the selected combo's expansion pattern.
    unsafe { p.CurrentExpandCollapseState() }
        .map(|s| {
            [
                ExpandCollapseState_Expanded,
                ExpandCollapseState_PartiallyExpanded,
            ]
            .contains(&s)
        })
        .map_err(|_| "drop-down state unavailable")
}

fn current_range(e: &Element, p: &IUIAutomationRangeValuePattern) -> Option<f64> {
    if uia::current_password(e) != Some(false) {
        return None;
    }
    // SAFETY: Read only the selected non-password range control.
    let value = unsafe { p.CurrentValue() }.ok()?;
    (value.is_finite() && uia::current_password(e) == Some(false)).then_some(value)
}

impl Session {
    pub(super) fn set_control(
        &mut self,
        f: &Filter,
        value: &str,
        r: &mut input::Report,
    ) -> Check<()> {
        self.phase(Phase::Find);
        let found = self.set_find(f, false)?;
        self.phase(Phase::Check);
        let e = found.element;
        let pin = found.extra.unwrap_or_else(|| self.pin.clone());
        let kind = role(&e)?;
        let composite = [UIA_ComboBoxControlTypeId, UIA_SpinnerControlTypeId].contains(&kind);
        let editable =
            composite || [UIA_EditControlTypeId, UIA_DocumentControlTypeId].contains(&kind);
        enabled(&e, editable)?;
        self.approve_set(&e)?;
        if let Ok(point) = mouse::usable(&e).and_then(mouse::center) {
            stop::glide(point);
            self.let_people_see()?;
        }
        mouse::still_matches(&e, f)?;
        if kind == UIA_DocumentControlTypeId {
            return Err(EDIT_LIMIT);
        }
        r.target = Some(if editable {
            input::Description {
                role: found.description.role,
                ..Default::default()
            }
        } else {
            found.description
        });
        // SAFETY: The pattern ID matches the requested interface.
        if let Ok(pattern) = unsafe { e.GetCurrentPatternAs(UIA_RangeValuePatternId) } {
            return self.set_range(&pin, &e, pattern, value, r);
        }
        if kind == UIA_EditControlTypeId {
            return self.set_edit(&pin, &e, value, false, r);
        }
        if composite {
            if let Some(edit) = self.child_edit(&pin, &e)?
                && (kind == UIA_SpinnerControlTypeId
                    || writable_edit(&edit, value_pattern(&edit).as_ref()).is_ok())
            {
                let edit_pin = self.edit_pin(&pin, &edit)?;
                return self.set_edit(&edit_pin, &edit, value, true, r);
            }
            // Chrome calls a plain drop-down writable. Typing there would only
            // jump between items, and Ctrl+A would select the whole page.
            if kind == UIA_ComboBoxControlTypeId && opens(&e) && text_range(&e).is_err() {
                return self.set_list(&pin, &e, value, r);
            }
            if value_pattern(&e).is_some_and(|p| writable(&p).is_ok()) {
                return self.set_edit(&pin, &e, value, true, r);
            }
            if kind == UIA_ComboBoxControlTypeId {
                return self.set_list(&pin, &e, value, r);
            }
        }
        Err(UNSUPPORTED)
    }

    fn change(&mut self, pin: &Pin, e: &Element, call: Call, r: &mut input::Report) -> Check<bool> {
        let worker = Worker::start(self)?;
        let popup = matches!(
            call,
            Call::Select(_) | Call::Expand(_, true) | Call::Accept(_)
        );
        self.check_set_route(popup)?;
        if !self.set_related(pin.hwnd)? {
            return Err("control outside plan windows");
        }
        self.verify_root(pin)?;
        self.element_in(pin, e)?;
        enabled(e, false)?;
        if self.busy(&[]) {
            return Err("user holds a modifier or mouse button");
        }
        self.before_change()?;
        self.phase(Phase::Act);
        r.set_started = true;
        let result = worker.run(self, call).map_err(|_| policy::UNKNOWN);
        self.phase(Phase::Check);
        result
    }

    fn focus_set(&mut self, pin: &Pin, e: &Element, r: &mut input::Report) -> Check<()> {
        if !self.change(pin, e, Call::Focus(e.clone()), r)? {
            return Err(policy::UNKNOWN);
        }
        self.set_foreground()?;
        if let Some(ctx) = &mut self.plan {
            ctx.typing = true;
        }
        self.check()?;
        self.acquire(true, true)?;
        let focus = self.confirm_focus()?;
        if !self.same(e, focus)? {
            return Err("focused element changed");
        }
        enabled(focus, true)?;
        self.approve_focus(focus)
    }

    fn set_range(
        &mut self,
        pin: &Pin,
        e: &Element,
        p: IUIAutomationRangeValuePattern,
        value: &str,
        r: &mut input::Report,
    ) -> Check<()> {
        enabled(e, true)?;
        // SAFETY: These are metadata getters on the selected range control.
        let (min, max, step) = unsafe {
            if !p.CurrentIsReadOnly().is_ok_and(|v| !v.as_bool()) {
                return Err(READ_ONLY);
            }
            (
                p.CurrentMinimum().map_err(|_| RANGE)?,
                p.CurrentMaximum().map_err(|_| RANGE)?,
                p.CurrentSmallChange()
                    .ok()
                    .filter(|x| x.is_finite() && *x > 0.0),
            )
        };
        let target = value
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| {
                v.is_finite() && min.is_finite() && max.is_finite() && (min..=max).contains(v)
            })
            .ok_or(RANGE)?;
        let tolerance = step.map_or(1e-9, |x| x / 2.0);
        let close = |actual: f64| (actual - target).abs() <= tolerance;
        let before = current_range(e, &p);
        if before.is_some_and(close) {
            return verified(r, before.map(|x| x.to_string()), |_| true);
        }
        let accepted = self.change(pin, e, Call::Range(p.clone(), target), r)?;
        self.set_foreground()?;
        self.wait_ms(40)?;
        let mut shown = current_range(e, &p);
        if role(e)? == UIA_SliderControlTypeId
            && (!accepted || shown.is_some() && shown == before)
            && let Some(previous) = shown
            && !close(previous)
        {
            self.focus_set(pin, e, r)?;
            shown = self.slider_keys(e, &p, target, tolerance, previous, r)?;
        } else if !accepted && shown.is_none() {
            return Err(UNSUPPORTED);
        }
        self.check()?;
        verified(r, shown.map(|x| x.to_string()), |s| {
            s.parse().is_ok_and(close)
        })
    }

    fn slider_keys(
        &mut self,
        e: &Element,
        p: &IUIAutomationRangeValuePattern,
        target: f64,
        tolerance: f64,
        mut previous: f64,
        r: &mut input::Report,
    ) -> Check<Option<f64>> {
        r.method = Some("keys");
        for _ in 0..200 {
            let key = if target > previous { VK_RIGHT } else { VK_LEFT };
            self.set_key(&[key], r)?;
            self.wait_ms(25)?;
            let Some(shown) = current_range(e, p) else {
                return Ok(None);
            };
            let distance = (shown - target).abs();
            if distance <= tolerance || distance >= (previous - target).abs() {
                return Ok(Some(shown));
            }
            previous = shown;
        }
        Ok(Some(previous))
    }

    fn set_key(&mut self, keys: &[VIRTUAL_KEY], r: &mut input::Report) -> Check<()> {
        enabled(self.confirm_focus()?, true)?;
        let presses: Vec<_> = keys.iter().copied().map(input::Press::Key).collect();
        input::send(self, &input::balanced(&presses), r)
    }

    /// Old Windows text boxes ignore Ctrl+A, but every text box knows Home and
    /// Shift+End. Typing over half a selection would mix old and new text.
    fn select_all(&mut self, e: &Element, old: &str, r: &mut input::Report) -> Check<()> {
        self.set_key(&[VK_CONTROL, VK_A], r)?;
        if self.wait_selected(e, old)? {
            return Ok(());
        }
        self.set_key(&[VK_HOME], r)?;
        self.set_key(&[VK_SHIFT, VK_END], r)?;
        if self.wait_selected(e, old)? {
            return Ok(());
        }
        Err(SELECT)
    }

    fn wait_selected(&mut self, e: &Element, old: &str) -> Check<bool> {
        for _ in 0..8 {
            self.wait_ms(25)?;
            if all_selected(e, old) != Some(false) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn child_edit(&self, pin: &Pin, e: &Element) -> Check<Option<Element>> {
        let err = "editable control search incomplete";
        // SAFETY: The walker and descendants belong to the current UIA client.
        unsafe {
            let walker = self.automation.ControlViewWalker().map_err(|_| err)?;
            let mut parents = vec![e.clone()];
            let mut found = None;
            let mut visited = 0;
            while let Some(parent) = parents.pop() {
                let mut next = walker.GetFirstChildElement(&parent);
                loop {
                    self.time()?;
                    let child = match next {
                        Ok(e) => e,
                        Err(e) if e.code().is_ok() => break,
                        Err(_) => return Err(err),
                    };
                    visited += 1;
                    if visited > 500 {
                        return Err(err);
                    }
                    // An open classic drop-down also lists the other windows.
                    let h = child.CurrentNativeWindowHandle().map_err(|_| err)?;
                    if !h.0.is_null()
                        && windows::root(h) == h
                        && (h == pin.hwnd || !self.set_related(h)?)
                    {
                        next = walker.GetNextSiblingElement(&child);
                        continue;
                    }
                    let kind = role(&child)?;
                    if kind == UIA_EditControlTypeId {
                        if found.replace(child.clone()).is_some() {
                            return Err("ambiguous editable control");
                        }
                    } else if kind == UIA_DocumentControlTypeId {
                        return Err(EDIT_LIMIT);
                    } else if ![UIA_ListControlTypeId, UIA_ListItemControlTypeId].contains(&kind) {
                        parents.push(child.clone());
                    }
                    next = walker.GetNextSiblingElement(&child);
                }
            }
            Ok(found)
        }
    }

    fn edit_pin(&self, original: &Pin, edit: &Element) -> Check<Pin> {
        // SAFETY: Get the handle from the identified edit, never from an arbitrary foreground.
        let native = unsafe { edit.CurrentNativeWindowHandle() }.map_err(|_| EDIT_LIMIT)?;
        let h = windows::root(native);
        if h.0.is_null() || h == original.hwnd {
            return Ok(original.clone());
        }
        if !self.set_related(h)? {
            return Err("editable control outside plan windows");
        }
        pin_window(h, &self.app, &self.automation, self.deadline.0)?.ok_or(EDIT_LIMIT)
    }

    fn read_set_text(
        &self,
        pin: &Pin,
        e: &Element,
        p: Option<&IUIAutomationValuePattern>,
    ) -> Check<String> {
        let safe = || -> Check<()> {
            self.check()?;
            self.verify_root(pin)?;
            self.element_in(pin, e)?;
            enabled(e, true)
        };
        safe()?;
        // SAFETY: Both checks enforce identity and known non-password state.
        let text = unsafe {
            match p {
                Some(p) => p.CurrentValue(),
                None => text_range(e)?.GetText(1001),
            }
        }
        .map_err(|_| "control value unavailable")?;
        safe()?;
        if p.is_none() && text.len() >= 1001 {
            return Err("control value unavailable");
        }
        String::from_utf16(&text).map_err(|_| "control value unavailable")
    }

    fn set_edit(
        &mut self,
        pin: &Pin,
        e: &Element,
        value: &str,
        commit: bool,
        r: &mut input::Report,
    ) -> Check<()> {
        enabled(e, true)?;
        self.approve_set(e)?;
        let pattern = value_pattern(e);
        let p = pattern.as_ref();
        writable_edit(e, p)?;
        let old = self.read_set_text(pin, e, p)?;
        single_line(e, &old)?;
        self.focus_set(pin, e, r)?;
        writable_edit(e, p)?;
        let old = self.read_set_text(pin, e, p)?;
        single_line(e, &old)?;
        self.select_all(e, &old, r)?;
        match input::confirm::type_on_pinned_focus(self, value, r) {
            Ok(()) => {}
            Err(input::typing::MISMATCH) => {
                let shown = self.settled_text(pin, e, p, value)?;
                if !shown.as_ref().is_some_and(|s| same_value(value, s)) {
                    return verified(r, shown, |_| false);
                }
            }
            Err(reason) => return Err(reason),
        }
        if commit {
            self.set_key(&[VK_RETURN], r)?;
        }
        self.wait_ms(60)?;
        if commit {
            self.focus_hwnd = None;
            self.focused = None;
            self.set_foreground()?;
        }
        self.phase(Phase::Verify);
        let shown = self.settled_text(pin, e, p, value)?;
        verified(r, shown, |s| same_value(value, s))
    }

    /// Browsers report typed text a moment late, so a different value is read
    /// again before it counts as wrong.
    fn settled_text(
        &mut self,
        pin: &Pin,
        e: &Element,
        p: Option<&IUIAutomationValuePattern>,
        value: &str,
    ) -> Check<Option<String>> {
        let mut shown = None;
        for _ in 0..10 {
            shown = self.read_set_text(pin, e, p).ok();
            self.check()?;
            if shown.as_ref().is_none_or(|s| same_value(value, s)) {
                break;
            }
            self.wait_ms(50)?;
        }
        Ok(shown)
    }

    fn set_list(
        &mut self,
        pin: &Pin,
        e: &Element,
        value: &str,
        r: &mut input::Report,
    ) -> Check<()> {
        // SAFETY: Requested expansion interface matches the advertised pattern ID.
        let expand: IUIAutomationExpandCollapsePattern =
            unsafe { e.GetCurrentPatternAs(UIA_ExpandCollapsePatternId) }
                .map_err(|_| UNSUPPORTED)?;
        if !expanded(&expand)? && !self.change(pin, e, Call::Expand(expand.clone(), false), r)? {
            return Err(policy::UNKNOWN);
        }
        self.wait_ms(40)?;
        let result = self.select_list_item(value, r).and_then(|found| {
            if windows::class(found.0.hwnd) == windows::COMBO_LIST {
                // SAFETY: Handle of the drop-down whose own list is open.
                let h = unsafe { e.CurrentNativeWindowHandle() }.map_err(|_| UNSUPPORTED)?;
                if h.0.is_null() || !self.change(pin, e, Call::Accept(h), r)? {
                    return Err(UNSUPPORTED);
                }
                self.wait_ms(40)?;
            }
            Ok(found)
        });
        if matches!(result, Err(policy::UNKNOWN)) {
            return Err(policy::UNKNOWN);
        }
        if expanded(&expand)? && !self.change(pin, e, Call::Expand(expand, true), r)? {
            return Err(policy::UNKNOWN);
        }
        let (item_pin, item, selected) = result?;
        self.wait_ms(40)?;
        self.phase(Phase::Verify);
        self.check()?;
        let shown = self
            .list_value(pin, e)
            .or_else(|| self.selected_label(&item_pin, &item, &selected));
        self.check()?;
        verified(r, shown, |s| same_value(value, s))
    }

    fn select_list_item(
        &mut self,
        value: &str,
        r: &mut input::Report,
    ) -> Check<(Pin, Element, IUIAutomationSelectionItemPattern)> {
        let f = Filter {
            name: Some(value.into()),
            role: Some("ListItem".into()),
            id: None,
        };
        let start = Instant::now();
        let item = loop {
            match self.set_find(&f, true) {
                Err("no matching control") if start.elapsed() < Duration::from_millis(250) => {
                    self.wait_ms(25)?;
                }
                result => break result?,
            }
        };
        let pin = item.extra.unwrap_or_else(|| self.pin.clone());
        // The item may be scrolled out of view. Selecting it needs no pointer.
        enabled(&item.element, true)?;
        self.approve_set(&item.element)?;
        // SAFETY: The interface matches SelectionItemPattern on this unique exact item.
        let select: IUIAutomationSelectionItemPattern =
            unsafe { item.element.GetCurrentPatternAs(UIA_SelectionItemPatternId) }
                .map_err(|_| UNSUPPORTED)?;
        mouse::still_matches(&item.element, &f)?;
        if !self.change(&pin, &item.element, Call::Select(select.clone()), r)? {
            return Err(policy::UNKNOWN);
        }
        Ok((pin, item.element, select))
    }

    fn selected_label(
        &self,
        pin: &Pin,
        item: &Element,
        p: &IUIAutomationSelectionItemPattern,
    ) -> Option<String> {
        self.verify_root(pin).ok()?;
        self.element_in(pin, item).ok()?;
        enabled(item, true).ok()?;
        // SAFETY: This item is proven to belong to the same pin and is non-password.
        let name = unsafe {
            if !p.CurrentIsSelected().ok()?.as_bool() {
                return None;
            }
            item.CurrentName().ok()?
        };
        enabled(item, true).ok()?;
        String::from_utf16(&name).ok()
    }

    fn list_value(&self, pin: &Pin, e: &Element) -> Option<String> {
        if let Some(p) = value_pattern(e)
            && let Ok(value) = self.read_set_text(pin, e, Some(&p))
        {
            return Some(value);
        }
        self.element_in(pin, e).ok()?;
        enabled(e, true).ok()?;
        // SAFETY: Read the selection of this proven combo. No action is sent.
        let item = unsafe {
            let selection: IUIAutomationSelectionPattern =
                e.GetCurrentPatternAs(UIA_SelectionPatternId).ok()?;
            let list = selection.GetCurrentSelection().ok()?;
            if list.Length().ok()? != 1 {
                return None;
            }
            list.GetElement(0).ok()?
        };
        self.not_manager(&item).ok()?;
        enabled(&item, true).ok()?;
        // SAFETY: The selection's single item is non-password. Read its label only.
        let name = unsafe { item.CurrentName() }.ok()?;
        enabled(&item, true).ok()?;
        String::from_utf16(&name).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_numeric_prefixes_or_trimmed_text() {
        assert!(same_value("20", "20 pixel"));
        assert!(same_value("-.25", " -0.250 units"));
        assert!(same_value("1e2", "100px"));
        assert!(same_value("20 px", "20.0px"));
        assert!(!same_value("2", "20 pixel"));
        assert!(!same_value("12:30", "12:45"));
        assert!(!same_value("12", "12:45"));
        assert!(!same_value("2026-01-02", "2026-03-04"));
        assert!(!same_value("20 cm", "20 px"));
        assert!(same_value(" Blue ", "Blue"));
        assert!(!same_value("Blue", "blue"));
    }

    #[test]
    fn value_report_distinguishes_readback_and_bounds_the_shown_text() {
        let req = Request {
            click: Default::default(),
            app: "test.exe".into(),
            action: Action::Set(Filter::default(), "24".into()),
            delay: 0,
            json: false,
        };
        let mut r = input::Report::new(&req);
        verified(&mut r, None, |_| unreachable!()).unwrap();
        assert_eq!(r.status, "not_verified");
        assert!(r.value.is_none());
        let shown = format!("24\t{}", "x".repeat(110));
        verified(&mut r, Some(shown), |s| same_value("24", s)).unwrap();
        assert_eq!(r.status, "verified");
        let value = r.value.unwrap();
        assert_eq!(value.chars().count(), 100);
        assert!(value.starts_with("24�"));
        assert_eq!(
            verified(&mut input::Report::new(&req), Some("25".into()), |s| {
                same_value("24", s)
            }),
            Err(input::SET_MISMATCH)
        );
    }
}
