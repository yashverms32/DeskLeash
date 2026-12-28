//! Runtime half of plan/risk.rs: what is really under the pointer or focused,
//! and the question to the user when the plan did not say so beforehand.
use super::{Check, Desktop, Element, Instant, Session, Step, Windows, stop};
use crate::{
    input::{self, Action},
    mcp::{Control, display::Link},
    panel::Label,
    plan::risk::{self, Risk},
};
use std::cell::RefCell;
use windows::Win32::UI::Accessibility::*;

pub(in crate::win) struct Approval {
    allowed: Vec<(usize, Risk)>,
    step: usize,
    click: bool,
    activates: bool,
    enters: bool,
    pub refused: RefCell<Option<Risk>>,
}
impl Approval {
    fn permit(&self, risk: Risk) -> Check<()> {
        risk::permit(&self.allowed, self.step, &risk).inspect_err(|_| {
            self.refused.replace(Some(risk));
        })
    }
}

pub(super) fn pressable(role: UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_ButtonControlTypeId,
        UIA_SplitButtonControlTypeId,
        UIA_MenuItemControlTypeId,
        UIA_HyperlinkControlTypeId,
        UIA_CheckBoxControlTypeId,
        UIA_RadioButtonControlTypeId,
        UIA_TabItemControlTypeId,
        UIA_ListItemControlTypeId,
    ]
    .contains(&role)
}
fn content(role: UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_EditControlTypeId,
        UIA_DocumentControlTypeId,
        UIA_ComboBoxControlTypeId,
        UIA_WindowControlTypeId,
        UIA_PaneControlTypeId,
    ]
    .contains(&role)
}
fn properties(e: &Element) -> Check<(UIA_CONTROLTYPE_ID, String)> {
    let err = "cannot check the control for approval";
    // SAFETY: Metadata getters on a live element from this session.
    unsafe {
        let role = e.CurrentControlType().map_err(|_| err)?;
        let name = e.CurrentName().map_err(|_| err)?;
        Ok((role, String::from_utf16_lossy(&name)))
    }
}

impl Session {
    /// A click often lands on the text or icon inside a button. Look outward
    /// for the control that will react, a few levels at most.
    fn pressed(&self, hit: &Element) -> Check<Option<String>> {
        // SAFETY: Both interfaces belong to this UIA client and thread.
        let walker = unsafe { self.automation.RawViewWalker() }
            .map_err(|_| "cannot check the control for approval")?;
        let mut node = hit.clone();
        for _ in 0..5 {
            self.time()?;
            let (role, name) = properties(&node)?;
            if !content(role) && risk::wording(&name) {
                return Ok(Some(name));
            }
            if pressable(role) || self.same(&node, &self.root)? {
                break;
            }
            // SAFETY: As above. The root check stops the walk inside the app.
            match unsafe { walker.GetParentElement(&node) } {
                Ok(parent) => node = parent,
                Err(_) => break,
            }
        }
        Ok(None)
    }
    /// A password manager can also put its own buttons and menus inside a page. The
    /// name can be on the frame around them, so this looks further out.
    pub(super) fn not_manager(&self, hit: &Element) -> Check<()> {
        let err = "cannot check the control for approval";
        // SAFETY: Both interfaces belong to this UIA client and thread.
        let walker = unsafe { self.automation.RawViewWalker() }.map_err(|_| err)?;
        let mut node = hit.clone();
        for _ in 0..12 {
            self.time()?;
            // SAFETY: Current metadata on the same element as the name check.
            let id = unsafe { node.CurrentAutomationId() }.map_err(|_| err)?;
            if input::manager(&properties(&node)?.1)
                || input::manager(&String::from_utf16_lossy(&id))
            {
                return Err(input::MANAGER);
            }
            if self.same(&node, &self.root)? {
                break;
            }
            // SAFETY: As above. The root check stops the walk inside the app.
            match unsafe { walker.GetParentElement(&node) } {
                Ok(parent) => node = parent,
                Err(_) => break,
            }
        }
        Ok(())
    }
    pub(in crate::win) fn approve_click(&self, hit: &Element) -> Check<()> {
        // Moves and scrolls come through here too, and press nothing.
        if self
            .plan
            .as_ref()
            .is_some_and(|ctx| ctx.label == Label::Clicking)
        {
            self.not_manager(hit)?
        }
        let Some(approval) = self.plan.as_ref().and_then(|ctx| ctx.approval.as_ref()) else {
            return Ok(());
        };
        if approval.click
            && let Some(name) = self.pressed(hit)?
        {
            approval.permit(Risk::press(&name))?
        }
        Ok(())
    }
    pub(super) fn approve_set(&self, target: &Element) -> Check<()> {
        self.not_manager(target)?;
        self.approve_click(target)?;
        if let Some(approval) = self.plan.as_ref().and_then(|ctx| ctx.approval.as_ref()) {
            let (_, name) = properties(target)?;
            if risk::wording(&name) {
                approval.permit(Risk::press(&name))?;
            }
        }
        Ok(())
    }
    pub(in crate::win) fn approve_focus(&self, focused: &Element) -> Check<()> {
        let Some(approval) = self.plan.as_ref().and_then(|ctx| ctx.approval.as_ref()) else {
            return Ok(());
        };
        if approval.activates {
            self.not_manager(focused)?
        }
        if approval.activates
            && let Some(name) = self.pressed(focused)?
        {
            approval.permit(Risk::press(&name))?
        }
        if approval.enters {
            // Code editors name their built-in terminal like this.
            let (_, name) = properties(focused)?;
            if name
                .strip_prefix("Terminal")
                .is_some_and(|rest| !rest.starts_with(char::is_alphabetic))
            {
                approval.permit(Risk::Terminal)?
            }
        }
        Ok(())
    }
}

fn panel(control: &Option<std::sync::Arc<Control>>) -> Option<&Control> {
    control.as_deref().filter(|c| c.panel.get().is_some())
}
impl Windows {
    /// None without a panel: the user started this plan in a console.
    pub(super) fn approval(&self, step: &Step) -> Option<Approval> {
        let control = panel(&self.control)?;
        let Step::Input(req, _) = step else {
            return None;
        };
        Some(Approval {
            allowed: control.allowed(),
            step: self.step.get(),
            click: matches!(
                req.action,
                Action::Click(..) | Action::Drag(_) | Action::Set(..)
            ),
            activates: risk::activates(&req.action),
            enters: matches!(
                req.action,
                Action::Type(..) | Action::Key(_) | Action::Set(..)
            ),
            refused: RefCell::default(),
        })
    }
    pub(super) fn shell_allowed(&self) -> bool {
        panel(&self.control)
            .is_some_and(|c| risk::permit(&c.allowed(), self.step.get(), &Risk::Terminal).is_ok())
    }
    pub(super) fn ask_user(&mut self) -> Check<()> {
        let risk = self.risk.take().ok_or(risk::NEEDED)?;
        let item = (self.step.get(), risk);
        self.put_to_user(|link| link.ask(std::slice::from_ref(&item), stop::check))?;
        if let Some(control) = &self.control {
            control.allow(item)
        }
        self.checkpoint()
    }
    /// The user types the password. Nothing is read, pressed or photographed
    /// until they click Continue.
    pub(super) fn ask_sign_in(&mut self, site: &str) -> Check<()> {
        let step = self.step.get();
        self.put_to_user(|link| link.sign_in(step, site, stop::check))?;
        self.keep_front();
        self.checkpoint()
    }
    fn put_to_user(&mut self, ask: impl FnOnce(&Link) -> Check<()>) -> Check<()> {
        let control = self.control.clone().ok_or(risk::UNAVAILABLE)?;
        let link = control.panel.get().ok_or(risk::UNAVAILABLE)?;
        let began = Instant::now();
        // The window may change while the user decides. Pin it again after.
        self.session = None;
        self.hit = None;
        {
            let _asking = stop::Asking::start();
            let result = ask(link);
            self.start += began.elapsed();
            result?;
        }
        stop::background(true);
        self.side.recheck = true;
        self.side.answered();
        link.send(crate::panel::Update::Resumed {});
        Ok(())
    }
}
