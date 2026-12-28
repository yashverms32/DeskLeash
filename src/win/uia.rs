//! Reads a window's controls through UI Automation (UIA), the interface that
//! screen readers use.

use super::{bounds, failure};
use crate::{
    error::Error,
    model::{Element, Limits, Tree, limit, screen_text},
    walk::walk,
};
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::HWND,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            Variant::{VARIANT, VT_BOOL},
        },
        UI::Accessibility::*,
    },
    core::Interface,
};

/// Longest wait for one answer from another app.
const CALL_TIMEOUT_MS: u32 = 2_000;
/// Longest whole capture. Without it, many slow answers could add up to minutes.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_VISIBLE: i32 = 16_000;

#[derive(Clone, Copy)]
pub(super) struct Deadline(pub(super) Instant);

impl Deadline {
    pub(super) fn expired(self) -> bool {
        Instant::now() >= self.0
    }

    fn check(self) -> Result<(), Error> {
        if self.expired() {
            return Err(Error::new(
                "capture deadline exceeded before reading the root",
            ));
        }
        Ok(())
    }

    // A call already in progress can overrun. Never start another optional
    // provider call after that, even on a fallback path.
    fn optional<T>(self, call: impl FnOnce() -> windows::core::Result<T>) -> Option<T> {
        if self.expired() {
            return None;
        }
        call().ok()
    }
}

/// Keeps COM (the system UIA is built on) initialized while it is alive.
pub(super) struct Com;

impl Com {
    pub(super) fn start() -> Result<Self, Error> {
        // SAFETY: Every success is balanced by the CoUninitialize in Drop.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| failure("CoInitializeEx", e))?;
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: Balances the successful CoInitializeEx in start().
        unsafe { CoUninitialize() };
    }
}

pub(super) fn capture(hwnd: HWND, limits: Limits) -> Result<Tree, Error> {
    let deadline = Deadline(Instant::now() + CAPTURE_TIMEOUT);
    // Declared before every COM object so it outlives them all.
    let _com = Com::start()?;
    let automation = create_automation(deadline)?;
    let request = create_request(&automation, deadline)?;
    deadline.check()?;
    // SAFETY: UIA validates the window handle.
    let root = unsafe { automation.ElementFromHandle(hwnd) }
        .map_err(|e| failure("ElementFromHandle", e))?;

    subtree(root, limits, &request, deadline, None)
}
pub(super) fn subtree(
    root: IUIAutomationElement,
    limits: Limits,
    request: &IUIAutomationCacheRequest,
    deadline: Deadline,
    window: Option<(HWND, &IUIAutomation)>,
) -> Result<Tree, Error> {
    if window.is_some() {
        // SAFETY: The cache request is live and the property is a constant.
        unsafe { request.AddProperty(UIA_NativeWindowHandlePropertyId) }
            .map_err(|e| failure("AddProperty", e))?;
    }
    walk(
        root,
        limits,
        |element| read(element, request, deadline, window),
        || deadline.expired(),
    )
}

pub(super) fn create_automation(deadline: Deadline) -> Result<IUIAutomation, Error> {
    deadline.check()?;
    // SAFETY: COM is initialized by the caller; the class IDs are constants.
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }
            // Older versions of Windows may only provide CUIAutomation.
            .or_else(|e| {
                if deadline.expired() {
                    Err(e)
                } else {
                    // SAFETY: COM is still initialized on this thread.
                    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
                }
            })
            .map_err(|e| failure("CoCreateInstance(CUIAutomation)", e))?;

    // Only the newer interface has timeouts. Without it we use the defaults.
    deadline.check()?;
    if let Ok(newer) = automation.cast::<IUIAutomation2>() {
        deadline.check()?;
        // SAFETY: Plain setters on a live COM object.
        unsafe { newer.SetConnectionTimeout(CALL_TIMEOUT_MS) }
            .map_err(|e| failure("SetConnectionTimeout", e))?;
        deadline.check()?;
        // SAFETY: As above.
        unsafe { newer.SetTransactionTimeout(CALL_TIMEOUT_MS) }
            .map_err(|e| failure("SetTransactionTimeout", e))?;
        deadline.check()?;
        // By default Windows moves the focus to a control before it presses it,
        // and that can bring the control's window in front of the user's.
        // SAFETY: As above.
        unsafe { newer.SetAutoSetFocus(false) }.map_err(|e| failure("SetAutoSetFocus", e))?;
    }
    Ok(automation)
}

/// Lists what to fetch in one trip. Each separate question to another process is
/// slow, so we ask for an element's properties and its children together.
pub(super) fn create_request(
    automation: &IUIAutomation,
    deadline: Deadline,
) -> Result<IUIAutomationCacheRequest, Error> {
    deadline.check()?;
    // SAFETY: Simple calls on live COM objects with constant arguments.
    let request =
        unsafe { automation.CreateCacheRequest() }.map_err(|e| failure("CreateCacheRequest", e))?;
    // Values and text are left out on purpose: they could be a password.
    for property in [
        UIA_ControlTypePropertyId,
        UIA_NamePropertyId,
        UIA_AutomationIdPropertyId,
        UIA_BoundingRectanglePropertyId,
        UIA_IsEnabledPropertyId,
        UIA_HasKeyboardFocusPropertyId,
        UIA_IsPasswordPropertyId,
        UIA_IsValuePatternAvailablePropertyId,
        UIA_IsKeyboardFocusablePropertyId,
        UIA_IsTextPatternAvailablePropertyId,
    ] {
        deadline.check()?;
        // SAFETY: The property ID is a constant and the request is live.
        unsafe { request.AddProperty(property) }.map_err(|e| failure("AddProperty", e))?;
    }
    deadline.check()?;
    // SAFETY: Getter on a live COM object.
    let control_view = unsafe { automation.ControlViewCondition() }
        .map_err(|e| failure("ControlViewCondition", e))?;
    deadline.check()?;
    // SAFETY: Both COM objects are live.
    unsafe { request.SetTreeFilter(&control_view) }.map_err(|e| failure("SetTreeFilter", e))?;
    let scope = TreeScope(TreeScope_Element.0 | TreeScope_Children.0);
    deadline.check()?;
    // SAFETY: The scope is a valid combination of documented flags.
    unsafe { request.SetTreeScope(scope) }.map_err(|e| failure("SetTreeScope", e))?;
    Ok(request)
}

/// UIA normally substitutes false for missing properties. Only an explicit
/// Boolean can authorize a read, never a value converted from another type.
fn password_state(property: &VARIANT) -> Option<bool> {
    if property.vt() != VT_BOOL {
        return None;
    }
    bool::try_from(property).ok()
}

pub(super) fn current_password(element: &IUIAutomationElement) -> Option<bool> {
    // SAFETY: This live property query explicitly disables UIA defaults.
    let property =
        unsafe { element.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) }.ok()?;
    password_state(&property)
}

pub(super) fn cached_password(element: &IUIAutomationElement) -> Option<bool> {
    // SAFETY: The property is in our cache request. Ignore UIA's default.
    let property =
        unsafe { element.GetCachedPropertyValueEx(UIA_IsPasswordPropertyId, true) }.ok()?;
    password_state(&property)
}

fn cached_flag(element: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> bool {
    // SAFETY: Getter on a live, cached element.
    unsafe { element.GetCachedPropertyValue(property) }
        .is_ok_and(|v| bool::try_from(&v).unwrap_or(false))
}

#[derive(Clone, Copy)]
struct Content {
    role: UIA_CONTROLTYPE_ID,
    password: Option<bool>,
    offers_value: bool,
    offers_text: bool,
}

impl Content {
    fn cached(element: &IUIAutomationElement) -> Result<Self, Error> {
        // SAFETY: The control type was included in the cache request.
        let role =
            unsafe { element.CachedControlType() }.map_err(|e| failure("CachedControlType", e))?;
        Ok(Self {
            role,
            password: cached_password(element),
            offers_value: cached_flag(element, UIA_IsValuePatternAvailablePropertyId),
            offers_text: cached_flag(element, UIA_IsTextPatternAvailablePropertyId),
        })
    }

    fn keep_children(self) -> bool {
        self.password != Some(true)
    }

    fn allow_value(self, children: &ChildSummary) -> bool {
        self.password == Some(false)
            && self.offers_value
            && (!children.has_content
                || (self.role == UIA_ComboBoxControlTypeId && !children.blocks_combo))
    }

    fn allow_text(self, children: &ChildSummary) -> bool {
        self.password == Some(false) && self.offers_text && !children.has_content
    }

    fn model(self, name: &str, value: Option<String>, text: Option<String>) -> Element {
        // A later check can revoke permission for an earlier value too.
        let readable = self.password == Some(false);
        Element {
            role: role_name(self.role),
            name: if self.password == Some(true) {
                String::new()
            } else {
                limit(name)
            },
            is_password: self.password,
            text_hidden: self.password.is_none() && (self.offers_value || self.offers_text),
            value: if readable { value } else { None },
            text: if readable { text } else { None },
            ..Default::default()
        }
    }

    // The control may have switched to password mode since BuildUpdatedCache.
    // Keep the stricter result so later reads and the model use it too.
    fn confirm(&mut self, element: &IUIAutomationElement, deadline: Deadline) -> Option<()> {
        if self.password != Some(false) || deadline.expired() {
            return None;
        }
        self.password = current_password(element);
        (self.password == Some(false)).then_some(())
    }
}

/// A parent can repeat a child's secret through its own ValuePattern.
#[derive(Default)]
struct ChildSummary {
    has_content: bool,
    blocks_combo: bool,
}

impl ChildSummary {
    fn include(&mut self, child: Content) {
        self.has_content |= child.role != UIA_ScrollBarControlTypeId;
        self.blocks_combo |= child.role == UIA_EditControlTypeId
            || child.role == UIA_DocumentControlTypeId
            || (child.password != Some(false) && (child.offers_value || child.offers_text));
    }
}

fn read(
    element: &IUIAutomationElement,
    request: &IUIAutomationCacheRequest,
    deadline: Deadline,
    window: Option<(HWND, &IUIAutomation)>,
) -> Result<(Element, Vec<IUIAutomationElement>), Error> {
    deadline.check()?;
    // SAFETY: Both COM objects are live.
    let fresh = unsafe { element.BuildUpdatedCache(request) }
        .map_err(|e| failure("BuildUpdatedCache", e))?;
    if let Some((h, _)) = window {
        // SAFETY: The handle was cached, and the root lookup only queries it.
        let native = unsafe { fresh.CachedNativeWindowHandle() }
            .map_err(|e| failure("CachedNativeWindowHandle", e))?;
        if !native.0.is_null() && super::plan::root(native) != h {
            return Err(Error::new("control outside inspected window"));
        }
    }
    // Even if the provider used up our budget, these properties are now local.
    let mut content = Content::cached(&fresh)?;
    let mut summary = ChildSummary::default();
    let mut children = if content.keep_children() && !deadline.expired() {
        match children(&fresh, content, &mut summary, deadline) {
            Err(_) if deadline.expired() => Vec::new(),
            result => result?,
        }
    } else {
        Vec::new()
    };
    let (value, text) = read_contents(&fresh, &mut content, &summary, deadline);
    if !content.keep_children() {
        children.clear();
    }
    if let Some((h, automation)) = window {
        // Under an open classic drop-down Windows lists this window again.
        // SAFETY: The handle was cached. Only a repeat needs the live comparison.
        children.retain(|child| unsafe {
            child.CachedNativeWindowHandle().unwrap_or_default() != h
                || !automation
                    .ElementFromHandle(h)
                    .and_then(|top| automation.CompareElements(&top, child))
                    .is_ok_and(|same| same.as_bool())
        });
    }
    Ok((describe(&fresh, content, value, text)?, children))
}

fn describe(
    element: &IUIAutomationElement,
    content: Content,
    value: Option<String>,
    text: Option<String>,
) -> Result<Element, Error> {
    // SAFETY: All getters below read properties included in BuildUpdatedCache.
    let (rect, name, automation_id, enabled, focused) = unsafe {
        (
            element
                .CachedBoundingRectangle()
                .map_err(|e| failure("CachedBoundingRectangle", e))?,
            if content.password == Some(true) {
                Default::default()
            } else {
                element.CachedName().unwrap_or_default()
            },
            element.CachedAutomationId().unwrap_or_default(),
            element.CachedIsEnabled().is_ok_and(|b| b.as_bool()),
            element.CachedHasKeyboardFocus().is_ok_and(|b| b.as_bool()),
        )
    };
    let area = bounds(rect);
    Ok(Element {
        automation_id: limit(&String::from_utf16_lossy(&automation_id)),
        bounds: (area.width > 0 && area.height > 0).then_some(area),
        enabled,
        focused,
        ..content.model(&String::from_utf16_lossy(&name), value, text)
    })
}

fn read_contents(
    element: &IUIAutomationElement,
    content: &mut Content,
    children: &ChildSummary,
    deadline: Deadline,
) -> (Option<String>, Option<String>) {
    let value = if content.allow_value(children) {
        value(element, content, deadline)
    } else {
        None
    };
    // Only a missing, empty or cut-off value needs a separate screen read.
    let limited = value.as_deref().map(limit);
    let complete = value.as_ref().is_some_and(|v| !v.is_empty()) && value == limited;
    let text = if !complete
        && content.allow_text(children)
        && cached_flag(element, UIA_IsKeyboardFocusablePropertyId)
    {
        visible_text(element, content, deadline)
    } else {
        None
    };
    (limited, text)
}

fn value(
    element: &IUIAutomationElement,
    content: &mut Content,
    deadline: Deadline,
) -> Option<String> {
    // SAFETY: The interface type matches the pattern ID.
    let pattern: IUIAutomationValuePattern =
        deadline.optional(|| unsafe { element.GetCurrentPatternAs(UIA_ValuePatternId) })?;
    content.confirm(element, deadline)?;
    // SAFETY: Getter on a live COM object.
    let text = deadline.optional(|| unsafe { pattern.CurrentValue() })?;
    content.confirm(element, deadline)?;
    Some(String::from_utf16_lossy(&text))
}

/// Collapse a copy at the end and extend it backwards. UIA can move past
/// the visible start, so use the original range when it already fits.
fn tail_range(
    range: &IUIAutomationTextRange,
    budget: i32,
    deadline: Deadline,
) -> Option<IUIAutomationTextRange> {
    let start = TextPatternRangeEndpoint_Start;
    let end = TextPatternRangeEndpoint_End;
    // SAFETY: The range is live and the clone belongs to the same document.
    let tail = deadline.optional(|| unsafe { range.Clone() })?;
    // SAFETY: Both endpoints refer to the same document.
    deadline.optional(|| unsafe { tail.MoveEndpointByRange(start, range, end) })?;
    // SAFETY: The budget is positive and bounded.
    let moved = deadline
        .optional(|| unsafe { tail.MoveEndpointByUnit(start, TextUnit_Character, -budget) })?;
    if moved >= 0 {
        return None;
    }
    // SAFETY: The original range and its clone share a provider.
    let offset = deadline.optional(|| unsafe { tail.CompareEndpoints(start, range, start) })?;
    (offset > 0).then_some(tail)
}

fn visible_text(
    element: &IUIAutomationElement,
    content: &mut Content,
    deadline: Deadline,
) -> Option<String> {
    // SAFETY: The interface type matches the pattern ID.
    let pattern: IUIAutomationTextPattern =
        deadline.optional(|| unsafe { element.GetCurrentPatternAs(UIA_TextPatternId) })?;
    content.confirm(element, deadline)?;
    // SAFETY: Getter on a live COM object.
    let ranges = deadline.optional(|| unsafe { pattern.GetVisibleRanges() })?;
    // SAFETY: UIA returned a live array.
    let count = deadline.optional(|| unsafe { ranges.Length() })?;
    let mut parts = Vec::new();
    let mut remaining = MAX_VISIBLE;
    // Spend the shared budget on the newest ranges first.
    for i in (0..count).rev() {
        if remaining <= 0 {
            break;
        }
        // SAFETY: i is below the reported length.
        let range = deadline.optional(|| unsafe { ranges.GetElement(i) })?;
        // Providers without endpoint movement still get a bounded GetText.
        let tail = tail_range(&range, remaining, deadline);
        let source = tail.as_ref().unwrap_or(&range);
        content.confirm(element, deadline)?;
        // SAFETY: The source is live and the length is positive.
        let text = deadline.optional(|| unsafe { source.GetText(remaining) })?;
        let units = text.len().min(remaining as usize);
        parts.push(String::from_utf16_lossy(&text[..units]));
        remaining -= units as i32 + 1; // Reserve the separator, even for empty ranges.
    }
    content.confirm(element, deadline)?;
    parts.reverse();
    screen_text(&parts.join("\n"))
}

fn children(
    element: &IUIAutomationElement,
    parent: Content,
    summary: &mut ChildSummary,
    deadline: Deadline,
) -> Result<Vec<IUIAutomationElement>, Error> {
    // SAFETY: Children were cached by create_request.
    let list = match unsafe { element.GetCachedChildren() } {
        Ok(list) => list,
        // "Succeeded, but returned nothing" is how UIA says there are no children.
        Err(e) if e.code().is_ok() => return Ok(Vec::new()),
        Err(e) => return Err(failure("GetCachedChildren", e)),
    };
    let mut children = Vec::new();
    if deadline.expired() {
        return Ok(children);
    }
    // SAFETY: Getter on a live COM object.
    let count = unsafe { list.Length() }.map_err(|e| failure("children Length", e))?;
    for i in 0..count {
        if deadline.expired() {
            break;
        }
        // SAFETY: i is below the reported length.
        let child = unsafe { list.GetElement(i) }.map_err(|e| failure("children GetElement", e))?;
        // Stop inspecting cached child properties once neither pattern can be read.
        if parent.allow_value(summary) || parent.allow_text(summary) {
            match Content::cached(&child) {
                Ok(info) => summary.include(info),
                Err(_) => {
                    // A missing role cannot establish that this parent is safe.
                    summary.has_content = true;
                    summary.blocks_combo = true;
                }
            }
        }
        children.push(child);
    }
    Ok(children)
}

pub(super) fn role_name(id: UIA_CONTROLTYPE_ID) -> String {
    // UIA numbers its control types consecutively, starting at Button.
    const NAMES: [&str; 41] = [
        "Button",
        "Calendar",
        "CheckBox",
        "ComboBox",
        "Edit",
        "Hyperlink",
        "Image",
        "ListItem",
        "List",
        "Menu",
        "MenuBar",
        "MenuItem",
        "ProgressBar",
        "RadioButton",
        "ScrollBar",
        "Slider",
        "Spinner",
        "StatusBar",
        "Tab",
        "TabItem",
        "Text",
        "ToolBar",
        "ToolTip",
        "Tree",
        "TreeItem",
        "Custom",
        "Group",
        "Thumb",
        "DataGrid",
        "DataItem",
        "Document",
        "SplitButton",
        "Window",
        "Pane",
        "Header",
        "HeaderItem",
        "Table",
        "TitleBar",
        "Separator",
        "SemanticZoom",
        "AppBar",
    ];
    usize::try_from(id.0 - UIA_ButtonControlTypeId.0)
        .ok()
        .and_then(|i| NAMES.get(i))
        .map_or_else(|| format!("ControlType({})", id.0), |s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{Mutex, mpsc},
        thread,
    };
    use windows::{
        Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::*,
        },
        core::{HSTRING, PCWSTR, w},
    };

    const EDIT: Content = Content {
        role: UIA_EditControlTypeId,
        password: Some(false),
        offers_value: true,
        offers_text: true,
    };

    #[test]
    fn pressing_a_control_does_not_move_the_focus() {
        let _com = Com::start().unwrap();
        let deadline = Deadline(Instant::now() + Duration::from_secs(5));
        let newer: IUIAutomation2 = create_automation(deadline).unwrap().cast().unwrap();
        // SAFETY: Plain getter on a live COM object.
        assert!(!unsafe { newer.AutoSetFocus() }.unwrap().as_bool())
    }

    #[test]
    fn only_boolean_properties_establish_password_state() {
        assert_eq!(password_state(&VARIANT::from(true)), Some(true));
        assert_eq!(password_state(&VARIANT::from(false)), Some(false));
        assert_eq!(password_state(&VARIANT::from(0i32)), None);
        assert_eq!(password_state(&VARIANT::default()), None);
    }

    #[test]
    fn password_state_controls_reads_children_and_serialized_content() {
        let leaf = ChildSummary::default();
        for password in [Some(true), Some(false), None] {
            let info = Content { password, ..EDIT };
            let readable = password == Some(false);
            assert_eq!(info.allow_value(&leaf), readable);
            assert_eq!(info.allow_text(&leaf), readable);
            assert_eq!(info.keep_children(), password != Some(true));

            // Simulate a control becoming protected after a value was read.
            let model = info.model(
                "name-secret",
                Some("value-secret".into()),
                Some("text-secret".into()),
            );
            assert_eq!(model.text_hidden, password.is_none());
            assert_eq!(model.value.is_some(), readable);
            assert_eq!(model.text.is_some(), readable);
            let json = serde_json::to_value(&model).unwrap();
            assert_eq!(json["is_password"], serde_json::json!(password));
            if password == Some(true) {
                assert_eq!(json["name"], "");
                assert!(!json.to_string().contains("secret"));
            } else {
                assert_eq!(json["name"], "name-secret");
            }
        }
    }

    #[test]
    fn unknown_controls_only_hide_offered_patterns() {
        for offers_value in [true, false] {
            for offers_text in [true, false] {
                let info = Content {
                    password: None,
                    offers_value,
                    offers_text,
                    ..EDIT
                };
                let model = info.model("label", None, None);
                assert_eq!(model.text_hidden, offers_value || offers_text);
            }
        }
    }

    #[test]
    fn only_scrollbars_are_ignored_for_ordinary_parents() {
        let mut children = ChildSummary::default();
        children.include(Content {
            role: UIA_ScrollBarControlTypeId,
            ..EDIT
        });
        assert!(EDIT.allow_value(&children));
        assert!(EDIT.allow_text(&children));
        children.include(Content {
            role: UIA_ButtonControlTypeId,
            ..EDIT
        });
        assert!(!EDIT.allow_value(&children));
        assert!(!EDIT.allow_text(&children));
    }

    #[test]
    fn combo_value_depends_on_every_direct_child() {
        let combo = Content {
            role: UIA_ComboBoxControlTypeId,
            ..EDIT
        };
        let button = Content {
            role: UIA_ButtonControlTypeId,
            password: None,
            offers_value: false,
            offers_text: false,
        };
        let mut children = ChildSummary::default();
        children.include(button);
        children.include(Content {
            role: UIA_CustomControlTypeId,
            ..EDIT
        });
        assert!(combo.allow_value(&children));
        assert!(!combo.allow_text(&children));

        for role in [UIA_EditControlTypeId, UIA_DocumentControlTypeId] {
            let mut children = ChildSummary::default();
            children.include(Content {
                role,
                password: Some(false),
                ..button
            });
            assert!(!combo.allow_value(&children));
        }
        for password in [Some(true), None] {
            for offers_text in [true, false] {
                let mut children = ChildSummary::default();
                children.include(button);
                children.include(Content {
                    password,
                    offers_text,
                    offers_value: !offers_text,
                    ..button
                });
                assert!(!combo.allow_value(&children));
            }
        }
    }

    /// Starting UIA on two threads at once can fail, so these tests take turns.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    struct WindowThread {
        id: u32,
        owner: Option<thread::JoinHandle<()>>,
    }

    impl Drop for WindowThread {
        fn drop(&mut self) {
            // SAFETY: The owner created its message queue before sending ready.
            let quit = unsafe { PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0)) };
            let joined = self.owner.take().unwrap().join();
            // Preserve the original assertion if the test is already unwinding.
            if !thread::panicking() {
                joined.unwrap();
                quit.unwrap();
            }
        }
    }

    /// Opens an off-screen window with text boxes and calls `check` with its handle.
    /// Each box is (extra style, contents).
    fn with_text_boxes(boxes: Vec<(i32, String)>, check: impl FnOnce(HWND)) {
        with_size(boxes, 300, 120, check);
    }

    fn with_size(boxes: Vec<(i32, String)>, width: i32, height: i32, check: impl FnOnce(HWND)) {
        // A failed test poisons the lock; that must not fail the others too.
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let (ready, started) = mpsc::channel();
        // UIA asks the window's own thread for answers, so it needs its own thread
        // that keeps handling messages.
        let owner = thread::spawn(move || {
            // SAFETY: Built-in window classes; every string outlives its call.
            unsafe {
                let create = |ex, class, text: PCWSTR, style, x, y, parent| {
                    CreateWindowExW(
                        ex, class, text, style, x, y, width, height, parent, None, None, None,
                    )
                    .unwrap()
                };
                let quiet = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
                let shown = WS_POPUP | WS_VISIBLE;
                let title = w!("DeskLeash test");
                let window = create(quiet, w!("STATIC"), title, shown, -9000, -9000, None);
                for (i, (style, text)) in boxes.iter().enumerate() {
                    let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(*style as u32);
                    let text = HSTRING::from(text);
                    let text = PCWSTR(text.as_ptr());
                    let y = 130 * i as i32;
                    create(
                        WINDOW_EX_STYLE(0),
                        w!("EDIT"),
                        text,
                        style,
                        0,
                        y,
                        Some(window),
                    );
                }
                ready
                    .send((window.0 as usize, GetWindowThreadProcessId(window, None)))
                    .unwrap();
                let mut message = MSG::default();
                loop {
                    match GetMessageW(&mut message, None, 0, 0).0 {
                        -1 => panic!("GetMessageW: {}", windows::core::Error::from_thread()),
                        0 => break,
                        _ => {}
                    }
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        });
        let (window, id) = started.recv().unwrap();
        let _guard = WindowThread {
            id,
            owner: Some(owner),
        };
        check(HWND(window as *mut _));
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn window_thread_exits_during_unwind() {
        let mut window = None;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_text_boxes(vec![], |hwnd| {
                window = Some(hwnd);
                panic!("simulate a failing check");
            });
        }));
        assert!(result.is_err());
        let hwnd = window.expect("the check ran");
        // SAFETY: IsWindow accepts a potentially stale handle.
        assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn password_contents_never_appear() {
        let boxes = vec![
            (ES_PASSWORD, "fake-secret-1234".to_string()),
            (0, "ordinary text".to_string()),
        ];
        with_text_boxes(boxes, |window| {
            let tree = capture(window, Limits::default()).unwrap();
            assert_eq!((tree.skipped, tree.truncated), (0, false));
            let edits: Vec<_> = tree.elements.iter().filter(|e| e.role == "Edit").collect();
            assert_eq!(edits.len(), 2, "{tree:?}");
            let secret = edits
                .iter()
                .find(|e| e.is_password == Some(true))
                .expect("password box");
            assert!(secret.name.is_empty());
            assert!(!tree.elements.iter().any(|e| e.parent == Some(secret.index)));
            assert!(
                !serde_json::to_string(&tree)
                    .unwrap()
                    .contains("fake-secret")
            );
            assert!(secret.value.is_none() && secret.text.is_none());
            assert!(edits.iter().any(
                |e| e.is_password == Some(false) && e.value.as_deref() == Some("ordinary text")
            ));
            assert!(!format!("{tree:?}").contains("fake-secret"));
        });
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn long_text_area_reports_what_is_on_screen() {
        let lines: Vec<String> = (0..100).map(|i| format!("line {i:03} padding")).collect();
        let boxes = vec![(ES_MULTILINE, lines.join("\r\n"))];
        with_text_boxes(boxes, |window| {
            let tree = capture(window, Limits::default()).unwrap();
            // Windows reports a multi-line box as a Document, not an Edit.
            let edit = tree
                .elements
                .iter()
                .find(|e| e.role == "Document")
                .unwrap_or_else(|| panic!("{tree:#?}"));
            assert_eq!(edit.is_password, Some(false));
            assert_eq!(edit.value.as_ref().unwrap().chars().count(), 200);
            let text = edit.text.as_ref().expect("visible text");
            assert!(text.contains("line 000"), "{text}");
            assert!(!text.contains("line 099"), "off-screen text: {text}");
        });
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn oversized_visible_range_keeps_the_newest_line() {
        // Wide, tall and entirely off-screen. All lines fit in the edit's viewport.
        let lines: Vec<_> = (0..100)
            .map(|i| format!("line {i:03} {}", "i".repeat(180)))
            .collect();
        let text = lines.join("\r\n");
        assert!(text.len() > MAX_VISIBLE as usize);
        with_size(vec![(ES_MULTILINE, text)], 4000, 4000, |window| {
            let tree = capture(window, Limits::default()).unwrap();
            let edit = tree.elements.iter().find(|e| e.role == "Document").unwrap();
            let visible = edit.text.as_deref().unwrap();
            assert_eq!(visible.chars().count(), 4000);
            assert!(visible.contains("line 099"), "{visible}");
            assert!(!visible.contains("line 000"));
        });
    }

    #[test]
    fn role_names_match_the_windows_constants() {
        for (id, name) in [
            (UIA_ButtonControlTypeId, "Button"),
            (UIA_EditControlTypeId, "Edit"),
            (UIA_TextControlTypeId, "Text"),
            (UIA_DocumentControlTypeId, "Document"),
            (UIA_WindowControlTypeId, "Window"),
            (UIA_AppBarControlTypeId, "AppBar"),
        ] {
            assert_eq!(role_name(id), name);
        }
        assert_eq!(role_name(UIA_CONTROLTYPE_ID(1)), "ControlType(1)");
        assert_eq!(role_name(UIA_CONTROLTYPE_ID(60000)), "ControlType(60000)");
    }
}
