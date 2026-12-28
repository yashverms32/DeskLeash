//! Side-by-side policy. Provider capability is observed before dispatch.
use super::{Step, shot::Area};
use crate::input::{Action, Button, Check, ClickMethod, typing::Method};

/// The chat gives up on a call after 180 seconds and restarts the server, which
/// would cut a plan off in the middle of a step.
pub(crate) const WALL: u64 = 170_000;
pub(crate) const ACTIVE: &str = "user resumed work in the target app";
pub(crate) const BUSY: &str = "user is busy, plan stopped";
pub(crate) const RACED: &str = "user became active before foreground input";
pub(crate) const UNKNOWN: &str = "control call result unknown";
#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
pub(crate) enum After {
    #[default]
    Back,
    Stay,
    Minimize,
    Close,
}
impl After {
    pub fn destructive(self) -> bool {
        matches!(self, Self::Close | Self::Minimize)
    }
    pub fn sentence(self) -> &'static str {
        match self {
            Self::Back => "Then return to your window",
            Self::Stay => "Then leave the last window in front",
            Self::Minimize => "Then minimize the window it opened",
            Self::Close => "Then close the window it opened",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    Read,
    Control,
    Set,
    Front,
    AlreadyFront,
}
impl Route {
    pub fn front(self, cli: bool) -> bool {
        cli || self == Self::Front
    }
}
pub(crate) fn classify(step: &Step, available: bool) -> Check<Route> {
    Ok(match step {
        Step::Wait(..) | Step::Expect(..) => Route::Read,
        Step::Screenshot(s) if s.area == Area::Window => Route::Read,
        Step::Open(_) if available => Route::AlreadyFront,
        Step::Input(req, _) => match &req.action {
            Action::Click(_, Button::Left, 1) if req.click != ClickMethod::Mouse && available => {
                Route::Control
            }
            Action::Click(..) if req.click == ClickMethod::Control => {
                return Err("control click unavailable");
            }
            // Without a provable field the foreground route still sets the text.
            Action::Type(_, Method::Set) if available => Route::Set,
            Action::Type(text, Method::Auto) if text.chars().count() >= 100 && available => {
                Route::Set
            }
            _ => Route::Front,
        },
        _ => Route::Front,
    })
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Transition {
    Borrow,
    Join,
    Return,
    Background,
}
pub(crate) fn transition(borrowed: bool, front: bool) -> Transition {
    match (borrowed, front) {
        (false, true) => Transition::Borrow,
        (true, true) => Transition::Join,
        (true, false) => Transition::Return,
        (false, false) => Transition::Background,
    }
}
/// Toolbars, drop-downs and dialogs can be windows of their own. Follow the
/// owners up to the window a user would call the app. `stands` is None for a
/// window of another program and false for a hidden or empty helper window.
pub(crate) fn main_of<H: Copy>(
    start: H,
    owner: impl Fn(H) -> Option<H>,
    stands: impl Fn(H) -> Option<bool>,
) -> Option<H> {
    let (mut main, mut next) = (start, start);
    for _ in 0..64 {
        let Some(up) = owner(next) else {
            return Some(main);
        };
        match stands(up) {
            None => return Some(main),
            Some(true) => main = up,
            Some(false) => {}
        }
        next = up;
    }
    None
}
pub(crate) fn wait(front: bool, changing: bool, same_app: bool, idle: bool) -> bool {
    !idle && (front || changing && same_app)
}
/// A starting app often puts itself in front once more after it is ready.
/// Correct that a few times, and later only once, so nobody fights over focus.
pub(crate) fn again(settling: bool, earlier: usize) -> bool {
    earlier < if settling { 3 } else { 1 }
}
pub(crate) fn restore(saved_alive: bool, plan_in_front: bool, user_switched: bool) -> bool {
    saved_alive && plan_in_front && !user_switched
}
/// Even a successful launcher may only have added a tab. Never infer
/// ownership from the launch result or executable name alone.
pub(crate) fn new_window(
    dispatched: bool,
    existed: bool,
    launch_pid: bool,
    unique_handoff: bool,
) -> bool {
    dispatched && !existed && (launch_pid || unique_handoff)
}
pub(crate) fn ending(after: After, done: bool, opened: bool) -> After {
    if !done || after.destructive() && !opened {
        After::Back
    } else {
        after
    }
}
/// The steps are done. Not getting a pause only means the window stays as it is.
pub(crate) fn unfinished(why: &str) -> Option<&'static str> {
    [BUSY, RACED]
        .contains(&why)
        .then_some("skipped, user was busy")
}
pub(crate) fn close_result(gone: bool) -> &'static str {
    if gone {
        "closed"
    } else {
        "window still open, possible save question left alone"
    }
}
pub(crate) fn expired(active: u64, wall: u64) -> bool {
    active >= super::LIMIT || wall >= WALL
}
