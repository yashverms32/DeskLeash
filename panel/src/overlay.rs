use crate::{
    Check, Drag, Event, Shared,
    layout::{Rect, glide},
    native::{self, Window},
};
use deskleash::panel::{Reply, Switch, Update, VERSION};
use std::{
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, WebviewWindow};

type Overlay = (WebviewWindow, Window);
const BAD: &str = "panel unavailable";
/// Where the card belongs when nothing is in its way.
fn resting(home: Option<[i32; 2]>, corner: usize, height: i32) -> Check<Rect> {
    match home {
        Some(at) => native::desk(at)?.dragged(height, at),
        None => native::monitor(None)?.corner(height, corner),
    }
    .ok_or(BAD)
}
fn refresh(window: &WebviewWindow) -> Check<()> {
    // Plan data travels only in serialized command results, never JS source.
    window.eval("window.refresh()").map_err(|_| BAD)
}

struct Motion {
    from: [i32; 2],
    to: [i32; 2],
    start: Instant,
    total: u32,
}
impl Motion {
    fn position(&self) -> [i32; 2] {
        glide(
            self.from,
            self.to,
            self.start.elapsed().as_millis(),
            self.total,
        )
    }
}
fn point(state: &Shared, pointer: &Overlay, at: [i32; 2], aim: [i32; 2]) -> Check<()> {
    let (r, left, above) = native::monitor(Some(at))?.pointer(at, aim);
    let mut m = state.model.lock().map_err(|_| BAD)?;
    let changed = (left, above) != (m.left, m.above);
    (m.left, m.above) = (left, above);
    drop(m);
    if changed {
        refresh(&pointer.0)?
    }
    pointer.1.show(r)
}

pub fn run(
    app: AppHandle,
    rx: Receiver<Event>,
    [card, pointer, notice]: [Overlay; 3],
    history: WebviewWindow,
) -> Check<()> {
    let state = app.state::<Shared>();
    let model = || state.model.lock().map_err(|_| BAD);
    let mut loaded = 0;
    let mut seq = 0;
    let mut bounds: Option<Rect> = None;
    let mut corner = 0;
    let mut tall = 0;
    // The place the user chose, and the pointer's offset while dragging.
    let mut home: Option<[i32; 2]> = None;
    let mut away = false;
    let mut grab: Option<[i32; 2]> = None;
    let place = |r: Option<Rect>| {
        state.bounds.lock().map_err(|_| BAD).map(|mut b| {
            *b = r;
            r
        })
    };
    let mut shown = false;
    let mut pos = [0, 0];
    let mut motion: Option<Motion> = None;
    let mut working = None;
    let mut said = None;
    let mut low = false;
    let mut fade: Option<Instant> = None;
    let mut recordable = false;
    loop {
        // Another chat's panel may own the tray menu, so follow the saved
        // choice. Past plans always stay out of recordings.
        let on = state.marker.on(Switch::InRecordings);
        if on != recordable {
            for window in [card.1, pointer.1, notice.1] {
                window.recordable(on)?
            }
            recordable = on
        }
        let wait = if motion.is_some() { 10 } else { 50 };
        let event = match rx.recv_timeout(Duration::from_millis(wait)) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout) => None,
            Err(_) => return Err(BAD),
        };
        if let Some(event) = event {
            match event {
                Event::Loaded(kind) => {
                    let mask = match kind.as_str() {
                        "card" => 1,
                        "pointer" => 2,
                        "history" => 4,
                        "notice" => 8,
                        _ => return Err(BAD),
                    };
                    if loaded & mask != 0 {
                        return Err(BAD);
                    }
                    loaded |= mask;
                    if loaded == 15 {
                        state.reply(Reply::Ready { version: VERSION })
                    }
                }
                Event::Measured(id, height) if id == seq && bounds.is_none() => {
                    tall = height;
                    (corner, away) = (0, false);
                    let r = resting(home, corner, tall)?;
                    card.1.show(r)?;
                    bounds = place(Some(r))?;
                    point(&state, &pointer, pos, pos)?;
                    card.0.eval("window.confirmPaint()").map_err(|_| BAD)?;
                }
                Event::Painted(id) if id == seq && !shown && bounds.is_some() => {
                    if !card.1.visible() || !pointer.1.visible() {
                        return Err(BAD);
                    }
                    shown = true;
                    state.reply(Reply::Shown { seq })
                }
                // Another tab, a question or a failed step changed the height.
                Event::Measured(_, height) if bounds.is_some() => {
                    tall = height;
                    let r = resting(home.filter(|_| !away), corner, tall)?;
                    if bounds != Some(r) {
                        card.1.show(r)?;
                        bounds = place(Some(r))?;
                    }
                }
                Event::Drag(phase) => match (phase, bounds) {
                    (Drag::Start, Some(r)) => {
                        let [x, y] = native::cursor()?;
                        grab = Some([x - r.x, y - r.y])
                    }
                    (Drag::Move, Some(old)) => {
                        if let Some([dx, dy]) = grab {
                            let at = native::cursor()?;
                            let to = [at[0] - dx, at[1] - dy];
                            let r = native::desk(at)?.dragged(tall, to).ok_or(BAD)?;
                            if r != old {
                                card.1.show(r)?;
                                bounds = place(Some(r))?;
                                home = Some([r.x, r.y]);
                                away = false
                            }
                        }
                    }
                    _ => grab = None,
                },
                Event::Changed => {
                    if model()?.tabs.is_empty() {
                        card.1.hide();
                        bounds = place(None)?;
                    }
                    refresh(&card.0)?
                }
                Event::Measured(..) | Event::Painted(..) => {}
                Event::Update(msg) => {
                    let aim = match &msg {
                        Update::Aim { seq, x, y, ms, .. } => Some((Some(*seq), [*x, *y], *ms)),
                        Update::Glide { x, y, ms, .. } => Some((None, [*x, *y], *ms)),
                        _ => None,
                    };
                    let show = matches!(msg, Update::Show { .. });
                    let finish = matches!(msg, Update::Finished { .. });
                    let label = matches!(
                        msg,
                        Update::Pointer { .. } | Update::Aim { .. } | Update::Glide { .. }
                    );
                    model()?.update(msg, native::time(), Instant::now())?;
                    if show {
                        working = Some(native::Working::new()?);
                        seq = model()?.latest();
                        bounds = place(None)?;
                        shown = false;
                        motion = None;
                        pos = native::cursor()?;
                    }
                    if show || label {
                        refresh(&pointer.0)?
                    }
                    if !label {
                        refresh(&card.0)?
                    }
                    if finish {
                        drop(working.take());
                        refresh(&history)?;
                    }
                    if let Some((id, to, total)) = aim {
                        let old = bounds.ok_or(BAD)?;
                        let monitor = native::monitor(None)?;
                        // The text lets clicks through, but some controls are
                        // found by window bounds, so it leaves the target too.
                        if monitor.notice(low).near(to, 24) {
                            low = !low;
                            if notice.1.visible() {
                                notice.1.show(monitor.notice(low))?
                            }
                        }
                        if id.is_some() && monitor.covers(old, to) {
                            let (next, c) = monitor.card(tall, Some(to)).ok_or(BAD)?;
                            (corner, away) = (c, true);
                            card.1.show(next)?;
                            bounds = place(Some(next))?
                        }
                        // Only the card must arrive synchronously. Cosmetic
                        // movement runs on this thread between pipe updates.
                        if native::animate() && pos != to {
                            point(&state, &pointer, pos, to)?;
                            motion = Some(Motion {
                                from: pos,
                                to,
                                start: Instant::now(),
                                total,
                            });
                        } else {
                            motion = None;
                            pos = to;
                            point(&state, &pointer, pos, pos)?;
                        }
                        if let Some(seq) = id {
                            state.reply(Reply::Aimed { seq })
                        }
                    }
                }
            }
        }
        if let Some(m) = &motion {
            pos = m.position();
            point(&state, &pointer, pos, m.to)?;
            if pos == m.to {
                motion = None
            }
        }
        let text = model()?.announce(Instant::now(), || state.marker.paused());
        if text != said {
            said = text;
            refresh(&notice.0)?;
            if text.is_some() {
                fade = None;
                notice.1.show(native::monitor(None)?.notice(low))?
            } else {
                fade = Some(Instant::now() + Duration::from_millis(400));
                low = false
            }
        }
        if fade.is_some_and(|end| Instant::now() >= end) {
            fade = None;
            notice.1.hide()
        }
        let expired = model()?
            .hide_pointer
            .is_some_and(|end| Instant::now() >= end);
        if expired {
            model()?.hide_pointer = None;
            motion = None;
            pointer.1.hide();
        }
    }
}
