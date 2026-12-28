//! An accepted SendInput batch is still pending until the provider exposes its edit.
use super::{
    typing::{ends_word, next_batch},
    *,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_END};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Document,
    Value,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Trim {
    pub left: i32,
    pub right: i32,
}

pub(crate) fn lines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

// A read that still answers with the same text for this long means the rest of
// the piece is lost, not late. Sending it again too early would double it.
const LOST_MS: u64 = 700;
const RESENDS: usize = 2;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Arrived,
    /// Only this many bytes of the piece arrived. Everything before is right.
    Missing(usize),
    Unknown,
}

pub(crate) struct Edit {
    source: Source,
    before: String,
    selected: String,
    after: String,
    left: usize,
    right: usize,
    confirmed: bool,
    hint: bool,
}

impl Edit {
    pub fn new(source: Source, before: &str, selected: &str, after: &str) -> Self {
        let before = lines(before);
        let after = lines(after);
        Self {
            source,
            confirmed: false,
            hint: false,
            left: before.chars().count(),
            right: after.chars().count(),
            before,
            selected: lines(selected),
            after,
        }
    }
    /// For a box whose value is empty while its document has text. That text
    /// is a gray hint like "Search", which goes away with the first key.
    pub fn with_hint(mut self) -> Self {
        self.hint = true;
        self
    }
    fn drop_hint(&mut self, actual: &str, piece: &str) {
        if self.hint && !actual.is_empty() && piece.starts_with(actual) {
            *self = Self {
                confirmed: self.confirmed,
                ..Self::new(self.source, "", "", "")
            };
        }
    }
    fn trim(&self) -> Trim {
        // Skip fixed counts from BOTH ends, so a missing or extra character
        // changes the size of the returned span. UIA units can differ from
        // Unicode scalars, so a disagreement needs a full read before failure.
        if self.source == Source::Value || self.left + self.right < 1024 {
            return Trim::default();
        }
        Trim {
            left: self.left.saturating_sub(128) as i32,
            right: self.right.saturating_sub(128) as i32,
        }
    }

    fn progress(&self, actual: &str, piece: &str, trim: Trim) -> Option<usize> {
        let mut before = self.before.as_str();
        let mut after = self.after.as_str();
        if trim.left > 0 {
            before = &before[before.char_indices().rev().nth(127)?.0..];
        }
        if trim.right > 0 {
            after = &after[..after.char_indices().nth(128)?.0];
        }
        let middle = actual.strip_prefix(before)?.strip_suffix(after)?;
        if piece.starts_with(middle) {
            Some(middle.len())
        } else if middle == self.selected {
            Some(0)
        } else {
            None
        }
    }

    fn accept(&mut self, arrived: &str) {
        if !arrived.is_empty() {
            self.before.push_str(arrived);
            self.left += arrived.chars().count();
            self.selected.clear();
            self.confirmed = true;
        }
    }

    pub(super) fn confirm(&mut self, b: &mut impl Backend, piece: &str) -> Check<Outcome> {
        let mut trim = self.trim();
        let mut last_progress = b.now_ms();
        let mut best = 0;
        let mut previous = None;
        let mut delay = 3;
        loop {
            b.wait_ms(delay)?;
            delay = (delay * 2).min(40);
            b.check()?;
            let mut actual = b.read_piece(self.source, trim).map(|s| lines(&s));
            if let Some(actual) = &actual {
                self.drop_hint(actual, piece);
            }
            let mut progress = actual
                .as_deref()
                .and_then(|s| self.progress(s, piece, trim));
            if progress.is_none() && trim != Trim::default() {
                trim = Trim::default();
                b.check()?;
                actual = b.read_piece(self.source, trim).map(|s| lines(&s));
                progress = actual
                    .as_deref()
                    .and_then(|s| self.progress(s, piece, trim));
            }
            b.check()?;
            // An unchanged document alone cannot prove that replacing
            // identical selected text has consumed the pending input.
            let identical = self.selected == piece;
            if progress == Some(piece.len()) && (!identical || b.selection_collapsed()) {
                self.accept(piece);
                return Ok(Outcome::Arrived);
            }
            let stable = actual.is_some() && previous == actual;
            if progress.is_none() && stable {
                return Err(MISMATCH);
            }
            if let Some(n) = progress
                && n > best
            {
                best = n;
                last_progress = b.now_ms();
            }
            let waited = b.now_ms().saturating_sub(last_progress);
            if waited >= LOST_MS
                && stable
                && let Some(n) = progress
                && n < piece.len()
            {
                return Ok(Outcome::Missing(n));
            }
            if waited >= 1000 {
                return Ok(Outcome::Unknown);
            }
            previous = actual;
        }
    }
}

fn finish(
    b: &mut impl Backend,
    r: &mut Report,
    source: Source,
    wanted: &str,
    enter: bool,
) -> Check<()> {
    b.phase(Phase::Verify);
    match b.verify(source, wanted, enter)? {
        Verification::Verified => r.status = "verified",
        Verification::Mismatch if !enter => return Err(MISMATCH),
        Verification::Mismatch => unverified(r, "Enter may submit or change the edit"),
        Verification::Unavailable(reason) => unverified(r, reason),
    }
    Ok(())
}
fn unverified(r: &mut Report, reason: &'static str) {
    r.status = "not_verified";
    r.reason = Some(reason);
}

// Send again only the part of a piece that provably never arrived. The box
// holds a correct prefix and nothing else is queued, so this cannot reorder
// text. A key that was only late would double, and the next check stops on it.
fn deliver(
    b: &mut impl Backend,
    state: &mut Edit,
    piece: &str,
    limit: usize,
    r: &mut Report,
) -> Check<Outcome> {
    let mut piece = piece;
    for attempt in 0..=RESENDS {
        b.phase(Phase::Verify);
        let n = match state.confirm(b, piece)? {
            Outcome::Missing(n) => n,
            other => return Ok(other),
        };
        // Enter may already have submitted something. Never press it twice.
        if attempt == RESENDS || piece == "\n" {
            break;
        }
        b.phase(Phase::Check);
        state.accept(&piece[..n]);
        piece = &piece[n..];
        let again =
            next_batch(&mut piece.chars().peekable(), &b.layout()?, limit).ok_or(MISMATCH)?;
        if again.text != piece {
            return Err("keyboard layout changed while typing");
        }
        focus(b, false, true)?;
        let missing = piece.chars().count();
        r.characters_typed = r.characters_typed.saturating_sub(missing);
        r.resent += missing;
        send(b, &again.events, r)?;
    }
    Err(MISMATCH)
}

fn keys(b: &mut impl Backend, text: &str, r: &mut Report) -> Check<()> {
    r.method = Some("keys");
    let mut edit = b.baseline();
    let mut uncertain = edit
        .is_none()
        .then_some("original text or selection unavailable");
    let mut chars = text.chars().peekable();
    let mut after_word = false;
    while chars.peek().is_some() {
        b.phase(Phase::Check);
        // At 25 ms per WM_CHAR, four keys leave at most 100 ms of
        // queued work. Without feedback, send only two before settling.
        // The first key after a finished word travels alone, because it is
        // the one an app is most likely to lose.
        let limit = match (edit.is_some(), after_word) {
            (true, true) => 1,
            (true, false) => 4,
            (false, _) => 2,
        };
        let batch = next_batch(&mut chars, &b.layout()?, limit).ok_or("empty input batch")?;
        after_word = batch.text.ends_with(ends_word);
        focus(b, false, true)?;
        send(b, &batch.events, r)?;
        if batch.kind == Kind::Navigation {
            pause(b, batch.kind)?;
            acquire_text(b, r)?;
            if batch.text == "\t" || b.changed_focus() || edit.is_none() {
                uncertain = Some("navigation may change the selection or target");
                edit = b.baseline();
                continue;
            }
        }
        let Some(state) = &mut edit else {
            pause(b, batch.kind)?;
            continue;
        };
        match deliver(b, state, &batch.text, limit, r) {
            Ok(Outcome::Arrived) => {}
            Ok(_) | Err(MISMATCH) if batch.text == "\n" => {
                uncertain = Some("Enter may submit or change the edit");
                edit = b.baseline();
            }
            Ok(_) if chars.peek().is_none() => {
                edit = None;
                uncertain = Some("safe readback did not stabilize")
            }
            Ok(_) => return Err("typing confirmation timed out"),
            Err(reason) => return Err(reason),
        }
    }
    // Even after Tab or a submit, check the full final segment whenever
    // it has an independent baseline. It cannot verify earlier segments.
    if let Some(mut state) = edit
        && state.confirmed
    {
        state.before.push_str(&state.after);
        finish(b, r, state.source, &state.before, text.contains('\n'))?;
    }
    if let Some(reason) = uncertain {
        unverified(r, reason)
    }
    Ok(())
}

pub(crate) fn type_on_pinned_focus(b: &mut impl Backend, text: &str, r: &mut Report) -> Check<()> {
    focus(b, false, true)?;
    b.checked_text_role()?;
    keys(b, text, r)
}

fn eligible(b: &impl Backend, text: &str, r: &Report) -> Check<()> {
    if text.contains('\t') {
        return Err("direct set cannot type Tab");
    }
    if text.contains('\n') && !r.target.as_ref().is_some_and(|t| t.role == "Document") {
        return Err("direct set with Enter requires a Document");
    }
    if !b.empty_value()? {
        return Err("direct set requires an empty control");
    }
    Ok(())
}

fn caret(b: &mut impl Backend, r: &mut Report) -> Check<()> {
    b.phase(Phase::Check);
    b.check()?;
    // Never send a chord into a different control, even after a successful set.
    if focus(b, false, true).is_ok() && b.select_end() {
        if b.caret_at_end() {
            return b.check();
        }
        // Providers can publish the selection one message turn later.
        b.wait_ms(15)?;
        if b.caret_at_end() {
            return b.check();
        }
    }
    if !b.background() && focus(b, false, true).is_ok() {
        let chord = balanced(&[Press::Key(VK_CONTROL), Press::Key(VK_END)]);
        let prior = r.events_inserted;
        match send(b, &chord, r) {
            Ok(()) => {
                b.wait_ms(30)?;
                if b.caret_at_end() {
                    return b.check();
                }
            }
            // A partially delivered chord is still an input failure.
            Err(reason) if prior != r.events_inserted => return Err(reason),
            Err(_) => {}
        }
    }
    b.check()?;
    r.reason = Some(if r.status == "verified" {
        "caret at end not confirmed"
    } else {
        "text and caret at end not confirmed"
    });
    Ok(())
}

pub(super) fn type_text(
    b: &mut impl Backend,
    text: &str,
    method: Method,
    r: &mut Report,
) -> Check<()> {
    acquire_text(b, r)?;
    if method == Method::Keys || (method == Method::Auto && r.characters_requested < 100) {
        return keys(b, text, r);
    }
    if let Err(reason) = eligible(b, text, r) {
        if b.background() || method == Method::Set {
            return Err(reason);
        }
        // Eligibility can involve slow provider calls. Recheck editable
        // capability before falling back on the same pinned element.
        focus(b, false, true)?;
        b.checked_text_role()?;
        return keys(b, text, r);
    }
    r.method = Some("set");
    focus(b, false, true)?;
    ready(b, &[])?;
    // Err means the final guard refused before the provider was called.
    // A failing HRESULT alone does not prove that no edit took place.
    let success = b.set_value(text).inspect_err(|why| {
        if *why == crate::plan::side::UNKNOWN {
            r.direct_set = Some(true)
        }
    })?;
    r.direct_set = Some(true);
    if !success {
        b.phase(Phase::Check);
        b.check()?;
        if b.empty_value() != Ok(true) {
            return Err("SetValue failed, edit may have occurred");
        }
        r.direct_set = Some(false);
        if b.background() || method == Method::Set {
            return Err("SetValue failed, control still empty");
        }
        return keys(b, text, r);
    }
    r.characters_typed = r.characters_requested;
    finish(b, r, Source::Value, text, false)?;
    caret(b, r)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_middle_edit_counts_both_ends_and_checks_prefixes() {
        let e = Edit::new(
            Source::Document,
            &"q".repeat(4000),
            "old",
            &"r".repeat(5000),
        );
        let trim = e.trim();
        assert_eq!((trim.left, trim.right), (3872, 4872));
        let before = "q".repeat(128);
        let after = "r".repeat(128);
        let progress = |middle: &str| e.progress(&format!("{before}{middle}{after}"), "abc", trim);
        assert_eq!(progress("old"), Some(0));
        assert_eq!(progress(""), Some(0));
        assert_eq!(progress("ab"), Some(2));
        assert_eq!(progress("ac"), None);
        assert_eq!(progress("abc"), Some(3));
        assert_eq!(progress("abcr"), None);
    }
    #[test]
    fn hint_goes_away_with_the_first_key() {
        let progress = |e: &Edit, actual| e.progress(actual, "firs", Trim::default());
        for hint in ["Search", "s", "firs"] {
            let mut e = Edit::new(Source::Document, "", "", hint).with_hint();
            e.drop_hint("firs", "firs");
            assert_eq!(progress(&e, "firs"), Some(4), "{hint}");
        }
        // Still there, or not a hint after all.
        for hint in [true, false] {
            let mut e = Edit::new(Source::Document, "", "", "Search");
            e.hint = hint;
            e.drop_hint("Search", "firs");
            assert_eq!(progress(&e, "Search"), Some(0));
            e.drop_hint("firsSearch", "firs");
            assert_eq!(progress(&e, "firsSearch"), Some(4));
        }
        let mut e = Edit::new(Source::Document, "", "", "Search");
        e.drop_hint("firs", "firs");
        assert_eq!(progress(&e, "firs"), None);
    }
}
