//! Verification is optional. Keep snapshots private and discard them on any
//! uncertainty about selection, password state, focus or document length.
use super::{guard::Session, uia};
use crate::input::{
    Backend, Check, Phase,
    confirm::{Edit, Source, Trim, lines},
    typing::Verification,
};
use std::time::{Duration, Instant};
use windows::Win32::UI::Accessibility::*;

const LIMIT: i32 = 64_000;

impl Session {
    pub fn read_for_expect(&self, e: &super::guard::Element) -> Check<String> {
        let safe = || -> Check<()> {
            self.check()?;
            self.under(e, &self.root)?;
            match uia::current_password(e) {
                Some(false) => Ok(()),
                Some(true) => Err("password field"),
                None => Err("unknown password state"),
            }
        };
        safe()?;
        let unavailable = "safe text unavailable";
        self.check_children(e)?;
        safe()?;
        // SAFETY: Both pattern IDs match their requested interfaces. Recheck
        // the password state immediately before and after reading contents.
        let text = unsafe {
            if let Ok(value) =
                e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            {
                safe()?;
                value.CurrentValue()
            } else if self.is_plain_label(e) {
                // Calculator's display is such a label: its text is its name,
                // which look shows as well.
                safe()?;
                e.CurrentName()
            } else {
                let range = e
                    .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                    .and_then(|p| p.DocumentRange())
                    .map_err(|_| unavailable)?;
                safe()?;
                range.GetText(LIMIT + 1)
            }
        }
        .map_err(|_| unavailable)?;
        safe()?;
        if text.len() > LIMIT as usize {
            return Err("text exceeds safe read limit");
        }
        String::from_utf16(&text).map_err(|_| unavailable)
    }

    fn is_plain_label(&self, e: &super::guard::Element) -> bool {
        // SAFETY: Both queries only read the live element.
        unsafe {
            e.CurrentControlType().ok() == Some(UIA_TextControlTypeId)
                && e.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                    .is_err()
        }
    }

    fn check_children(&self, e: &super::guard::Element) -> Check<()> {
        let unavailable = "safe text unavailable";
        // A parent provider may aggregate a protected descendant.
        // SAFETY: The walker and element are on this session's COM thread.
        unsafe {
            let walker = self
                .automation
                .ControlViewWalker()
                .map_err(|_| unavailable)?;
            let mut child = walker.GetFirstChildElement(e);
            loop {
                self.time()?;
                match child {
                    Err(err) if err.code().is_ok() => break,
                    Ok(ref item)
                        if item.CurrentControlType().ok() == Some(UIA_ScrollBarControlTypeId) =>
                    {
                        child = walker.GetNextSiblingElement(item)
                    }
                    _ => return Err("cannot safely read aggregate text"),
                }
            }
        }
        Ok(())
    }

    fn readable(&self) -> Option<()> {
        self.check().ok()?;
        (self.focused_password().ok()? == Some(false)).then_some(())
    }

    fn range_text(&self, range: &IUIAutomationTextRange, limit: i32) -> Option<String> {
        self.readable()?;
        // SAFETY: UIA owns the live range. An extra unit detects truncation.
        let text = unsafe { range.GetText(limit + 1) }.ok()?;
        self.readable()?;
        if text.len() > limit as usize {
            return None;
        }
        String::from_utf16(&text).ok()
    }

    fn writable_pattern(&self) -> Check<IUIAutomationValuePattern> {
        let e = self.confirm_focus()?;
        self.check_children(e)?;
        // SAFETY: ValuePattern belongs to the pinned control. Unknown
        // writability cannot authorize an overwrite.
        unsafe {
            let p = e
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .map_err(|_| "direct set requires ValuePattern")?;
            if p.CurrentIsReadOnly()
                .map_err(|_| "unknown read-only state")?
                .as_bool()
            {
                return Err("focused text control is read-only");
            }
            Ok(p)
        }
    }

    fn is_empty(&self, p: &IUIAutomationValuePattern) -> Check<bool> {
        let unavailable = "cannot prove control empty";
        self.readable().ok_or(unavailable)?;
        // SAFETY: Only read a confirmed non-password control and discard
        // the result if identity or password state changed during the call.
        let empty = unsafe { p.CurrentValue() }
            .map_err(|_| unavailable)?
            .is_empty();
        self.readable().ok_or(unavailable)?;
        Ok(empty)
    }

    pub fn value_empty(&self) -> Check<bool> {
        self.is_empty(&self.writable_pattern()?)
    }

    pub fn write_value(&mut self, text: &str) -> Check<bool> {
        let value = windows::core::BSTR::from(text.replace('\n', "\r\n").as_str());
        self.under(self.confirm_focus()?, &self.root)?;
        let pattern = self.writable_pattern()?;
        if !self.is_empty(&pattern)? {
            return Err("control no longer empty");
        }
        if self.busy(&[]) {
            return Err("user holds a modifier or mouse button");
        }
        self.check()?;
        self.phase(Phase::Act);
        self.time()?;
        if self.plan.is_some() {
            return self.set_async(pattern, value);
        }
        // SAFETY: This exact pattern proved empty and writable, with the
        // window and non-password element still pinned. BSTR lives through the call.
        Ok(unsafe { pattern.SetValue(&value) }.is_ok())
    }

    fn text_pattern(&self) -> Option<IUIAutomationTextPattern> {
        let e = self.focused.as_ref()?;
        // SAFETY: The requested pattern matches the interface.
        unsafe { e.GetCurrentPatternAs(UIA_TextPatternId) }.ok()
    }

    pub fn select_document_end(&self) -> Option<()> {
        // SAFETY: Clone the endpoint from the same provider. Select only
        // after a fresh stop, focus, window and password check.
        unsafe {
            let doc = self.text_pattern()?.DocumentRange().ok()?;
            let caret = doc.Clone().ok()?;
            caret
                .MoveEndpointByRange(
                    TextPatternRangeEndpoint_Start,
                    &doc,
                    TextPatternRangeEndpoint_End,
                )
                .ok()?;
            self.readable()?;
            self.check().ok()?;
            self.time().ok()?;
            caret.Select().ok()
        }
    }

    pub fn collapsed_selection(
        &self,
    ) -> Option<(IUIAutomationTextPattern, IUIAutomationTextRange)> {
        self.readable()?;
        // SAFETY: Both endpoints must belong to the same live selection.
        unsafe {
            let pattern = self.text_pattern()?;
            let ranges = pattern.GetSelection().ok()?;
            if ranges.Length().ok()? != 1 {
                return None;
            }
            let caret = ranges.GetElement(0).ok()?;
            let width = caret
                .CompareEndpoints(
                    TextPatternRangeEndpoint_Start,
                    &caret,
                    TextPatternRangeEndpoint_End,
                )
                .ok()?;
            (width == 0).then_some((pattern, caret))
        }
    }

    pub fn end_selected(&self) -> Option<bool> {
        let (pattern, caret) = self.collapsed_selection()?;
        // SAFETY: Both ranges are from the same provider. The caret must
        // be collapsed or a following type would overwrite the selection.
        unsafe {
            let doc = pattern.DocumentRange().ok()?;
            Some(
                caret
                    .CompareEndpoints(
                        TextPatternRangeEndpoint_End,
                        &doc,
                        TextPatternRangeEndpoint_End,
                    )
                    .ok()?
                    == 0,
            )
        }
    }

    fn value(&self) -> Option<String> {
        // SAFETY: The requested ValuePattern ID matches the COM interface.
        let pattern = unsafe {
            self.focused
                .as_ref()?
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        }
        .ok()?;
        self.readable()?;
        // SAFETY: Getter on a live pattern from the checked focused control.
        let text = unsafe { pattern.CurrentValue() }.ok()?;
        self.readable()?;
        if text.len() > LIMIT as usize {
            return None;
        }
        String::from_utf16(&text).ok()
    }

    pub fn edit_baseline(&self) -> Option<Edit> {
        let element = self.focused.as_ref()?;
        self.readable()?;
        // SAFETY: Inspect the control tree via this session's UIA client.
        unsafe {
            let role = element.CurrentControlType().ok()?;
            if role != UIA_EditControlTypeId && role != UIA_DocumentControlTypeId {
                return None;
            }
        }
        self.check_children(element).ok()?;
        if let Some((expected, text)) = self.expected_document() {
            let hint = text && self.value().is_some_and(|v| v.is_empty());
            return Some(if hint { expected.with_hint() } else { expected });
        }
        // ValuePattern has no selection API. Only an empty initial field
        // makes the replacement position unambiguous without a text range.
        self.value()?
            .is_empty()
            .then(|| Edit::new(Source::Value, "", "", ""))
    }

    /// Also says whether the document has any text.
    fn expected_document(&self) -> Option<(Edit, bool)> {
        let element = self.focused.as_ref()?;
        // SAFETY: All endpoints below come from one live text provider.
        let (doc, before, selection, after) = unsafe {
            let pattern = element
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()?;
            let selections = pattern.GetSelection().ok()?;
            if selections.Length().ok()? != 1 {
                return None;
            }
            let selection = selections.GetElement(0).ok()?;
            let doc = pattern.DocumentRange().ok()?;
            let before = doc.Clone().ok()?;
            let after = doc.Clone().ok()?;
            before
                .MoveEndpointByRange(
                    TextPatternRangeEndpoint_End,
                    &selection,
                    TextPatternRangeEndpoint_Start,
                )
                .ok()?;
            after
                .MoveEndpointByRange(
                    TextPatternRangeEndpoint_Start,
                    &selection,
                    TextPatternRangeEndpoint_End,
                )
                .ok()?;
            (doc, before, selection, after)
        };
        let original = self.range_text(&doc, LIMIT)?;
        let prefix = self.range_text(&before, LIMIT)?;
        let removed = self.range_text(&selection, LIMIT)?;
        let suffix = self.range_text(&after, LIMIT)?;
        Some((
            expected(&original, &prefix, &removed, &suffix)?,
            !original.is_empty(),
        ))
    }

    fn document(&self, trim: Trim) -> Option<String> {
        // SAFETY: Reacquire the pattern because the provider can replace its document.
        let range = unsafe {
            self.focused
                .as_ref()?
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()?
                .DocumentRange()
                .ok()?
        };
        if trim == Trim::default() {
            return self.range_text(&range, LIMIT);
        }
        // SAFETY: Both moves shrink this fresh range. Reject clamping or
        // unsupported units rather than mistaking truncation for an edit.
        unsafe {
            for (endpoint, count) in [
                (TextPatternRangeEndpoint_Start, trim.left),
                (TextPatternRangeEndpoint_End, -trim.right),
            ] {
                if count != 0
                    && range
                        .MoveEndpointByUnit(endpoint, TextUnit_Character, count)
                        .ok()?
                        != count
                {
                    return None;
                }
            }
        }
        self.range_text(&range, 1024)
    }

    pub fn snapshot(&self, source: Source, trim: Trim) -> Option<String> {
        match source {
            Source::Document => self.document(trim),
            Source::Value => self.value(),
        }
    }

    pub fn verify_text(
        &self,
        source: Source,
        wanted: &str,
        multiline: bool,
    ) -> Check<Verification> {
        let end = Instant::now() + Duration::from_secs(1);
        let mut first = true;
        poll(wanted, multiline, || {
            if !first {
                self.sleep_checked(Duration::from_millis(50))?
            }
            first = false;
            self.time()?;
            let actual = self.snapshot(source, Trim::default());
            self.time()?;
            Ok((actual, Instant::now() >= end))
        })
    }
}

// A match is positive evidence immediately. Two identical early snapshots
// may just mean the application has not drained its input queue yet.
fn poll(
    wanted: &str,
    multiline: bool,
    mut sample: impl FnMut() -> Check<(Option<String>, bool)>,
) -> Check<Verification> {
    let normalized = lines(wanted);
    let mut previous = None;
    loop {
        let (actual, final_read) = sample()?;
        if let Some(text) = actual.as_deref()
            && (text == wanted || lines(text) == normalized)
        {
            return Ok(Verification::Verified);
        }
        if final_read {
            return Ok(if actual.is_none() {
                Verification::Unavailable("safe readback unavailable")
            } else if actual != previous {
                Verification::Unavailable("readback did not stabilize")
            } else if multiline {
                Verification::Unavailable("Enter may submit or change the edit")
            } else {
                Verification::Mismatch
            });
        }
        // An unavailable or truncated read breaks the consecutive pair.
        previous = actual;
    }
}

fn expected(original: &str, before: &str, selected: &str, after: &str) -> Option<Edit> {
    (original == format!("{before}{selected}{after}"))
        .then(|| Edit::new(Source::Document, before, selected, after))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn samples(wanted: &str, multiline: bool, reads: &[Option<&str>]) -> Verification {
        let mut iter = reads.iter();
        poll(wanted, multiline, || {
            let reading = iter.next().unwrap().map(str::to_owned);
            Ok((reading, iter.len() == 0))
        })
        .unwrap()
    }
    #[test]
    fn slow_stable_unstable_and_unsafe_readback() {
        let old = Some("pending");
        let new = Some("different");
        assert_eq!(
            samples("ok", false, &[old, old, old, Some("ok")]),
            Verification::Verified
        );
        assert_eq!(
            samples("ok", false, &[old, new, new]),
            Verification::Mismatch
        );
        for reads in [
            &[old, old, new][..],
            &[new, None, new],
            &[old, old, None],
            &[old],
        ] {
            assert!(matches!(
                samples("ok", false, reads),
                Verification::Unavailable(_)
            ));
        }
        assert_eq!(poll("ok", false, || Err("cancelled")), Err("cancelled"));
    }
    #[test]
    fn enter_accepts_newline_variants_but_never_proves_a_mismatch() {
        for actual in ["a\r\nb", "a\rb", "a\nb"] {
            assert_eq!(
                samples("a\nb", true, &[Some(actual)]),
                Verification::Verified
            );
        }
        assert!(matches!(
            samples("a\nb", true, &[Some(""), Some("")]),
            Verification::Unavailable(_)
        ));
    }

    #[test]
    fn exact_replacement_only() {
        assert!(expected("abc", "a", "b", "c").is_some());
        assert!(expected("abc", "a", "", "c").is_none());
    }
}
