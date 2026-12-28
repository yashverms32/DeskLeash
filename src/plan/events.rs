//! Only the hook thread writes movement history. Atomics let the runner
//! publish a single expected cursor warp without blocking that thread.
use crate::input::{Check, Point};
use std::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst,
};

pub(crate) const ESC: &str = "stopped by Esc";
pub(crate) const USER_KEY: &str = "stopped by user input: key";
pub(crate) const USER_BUTTON: &str = "stopped by user input: mouse button or wheel";
pub(crate) const USER_MOVE: &str = "stopped by user input: mouse movement";

pub(crate) fn is_stop(reason: &str) -> bool {
    [
        ESC,
        USER_KEY,
        USER_BUTTON,
        USER_MOVE,
        "cancelled",
        super::risk::DECLINED,
        super::risk::UNSIGNED,
        crate::data::PAUSED,
        crate::mcp::display::CLOSED,
        crate::mcp::display::LOST,
        crate::mcp::display::AIM,
    ]
    .contains(&reason)
}

#[derive(Default)]
pub(crate) struct Signals {
    pub tag: AtomicUsize,
    reason: AtomicU8,
    pub swallowing: AtomicBool,
    pub own_esc: AtomicBool,
    /// The card is asking, so the user has to be free to use the mouse.
    asking: AtomicBool,
    background: AtomicBool,
    activity: AtomicU64,
    switches: AtomicU64,
    last: AtomicU64,
    warp: AtomicU64,
    since: AtomicU32,
    pending: AtomicBool,
    // Thirteen 25 ms buckets approximate a sliding 300 ms window.
    distance: [AtomicU64; 13],
}

fn pack(p: Point) -> u64 {
    (p.x as u32 as u64) << 32 | p.y as u32 as u64
}

impl Signals {
    pub fn reset(&self, tag: usize, point: Point) {
        self.tag.store(tag, SeqCst);
        self.reason.store(0, SeqCst);
        self.swallowing.store(false, SeqCst);
        self.own_esc.store(false, SeqCst);
        self.pending.store(false, SeqCst);
        self.asking.store(false, SeqCst);
        self.background.store(false, SeqCst);
        self.last.store(pack(point), SeqCst);
        self.still();
    }
    fn still(&self) {
        for slot in &self.distance {
            slot.store(0, SeqCst)
        }
    }
    /// Only Esc stops the plan while the card asks.
    pub fn ask(&self, asking: bool) {
        self.still();
        self.asking.store(asking, SeqCst);
    }

    pub fn activity(&self) -> u64 {
        self.activity.load(SeqCst)
    }
    pub fn switches(&self) -> u64 {
        self.switches.load(SeqCst)
    }
    pub fn switching(&self) {
        self.switches.fetch_add(1, SeqCst);
    }
    pub fn arm(&self, before: u64) -> Check<()> {
        self.background(false);
        if self.activity() != before {
            return Err(super::side::RACED);
        }
        self.poll(false)
    }
    pub fn background(&self, on: bool) {
        self.still();
        self.background.store(on, SeqCst);
    }
    fn free(&self) -> bool {
        self.asking.load(SeqCst) || self.background.load(SeqCst)
    }

    fn stop(&self, reason: u8) {
        if reason == 1 {
            self.reason.store(1, SeqCst);
            return;
        }
        let _ = self.reason.compare_exchange(0, reason, SeqCst, SeqCst);
    }

    pub fn poll(&self, esc_down: bool) -> Check<()> {
        if esc_down && !self.own_esc.load(SeqCst) {
            self.stop(1)
        }
        match self.reason.load(SeqCst) {
            0 => Ok(()),
            1 => Err(ESC),
            2 => Err(USER_KEY),
            3 => Err(USER_BUTTON),
            _ => Err(USER_MOVE),
        }
    }

    pub fn key(&self, tag: usize, esc: bool, down: bool) -> bool {
        if tag == self.tag.load(SeqCst) {
            // Hook delivery may lag SendInput's return. Record the tagged
            // down here too, before Windows updates its async key state.
            if esc && down {
                self.own_esc.store(true, SeqCst)
            }
            return false;
        }
        if down {
            self.activity.fetch_add(1, SeqCst);
        }
        if down && (esc || !self.free()) {
            self.stop(if esc { 1 } else { 2 })
        }
        if !esc {
            return false;
        }
        let matching = self.swallowing.swap(down, SeqCst);
        down || matching
    }

    pub fn button(&self, tag: usize) {
        if tag != self.tag.load(SeqCst) {
            self.activity.fetch_add(1, SeqCst);
            self.switching();
            if !self.free() {
                self.stop(3)
            }
        }
    }

    pub fn expect_move(&self, p: Point, time: u32) {
        self.warp.store(pack(p), SeqCst);
        self.since.store(time, SeqCst);
        self.pending.store(true, SeqCst);
    }

    pub fn placed(&self, p: Point) {
        // Some systems produce no move callback for SetCursorPos. In that
        // case the next small bump should be measured from the new point.
        if self.pending.load(SeqCst) {
            self.last.store(pack(p), SeqCst)
        }
    }

    /// True only for our tag or our pending exact cursor warp.
    pub fn movement(&self, tag: usize, p: Point, time: u32) -> bool {
        let old = self.last.swap(pack(p), SeqCst);
        if tag == self.tag.load(SeqCst) {
            return true;
        }
        if self.pending.load(SeqCst)
            && self.warp.load(SeqCst) == pack(p)
            && time.wrapping_sub(self.since.load(SeqCst)) <= 100
            && self.pending.swap(false, SeqCst)
        {
            return true;
        }
        self.activity.fetch_add(1, SeqCst);
        if self.free() {
            return false;
        }
        let dx = p.x.abs_diff((old >> 32) as i32).min(13);
        let dy = p.y.abs_diff(old as i32).min(13);
        let delta = ((dx * dx + dy * dy) * 256).isqrt();
        let bucket = time / 25;
        let mut sum = delta;
        let mut current = delta;
        for slot in &self.distance {
            let entry = slot.load(SeqCst);
            let age = bucket.wrapping_sub((entry >> 32) as u32);
            if age <= 12 {
                sum = sum.saturating_add(entry as u32)
            }
            if age == 0 {
                current = current.saturating_add(entry as u32)
            }
        }
        self.distance[bucket as usize % 13].store(((bucket as u64) << 32) | current as u64, SeqCst);
        if sum > 12 * 16 {
            self.stop(4)
        }
        false
    }
}
