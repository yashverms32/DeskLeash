use super::*;
use crate::{
    data::Settings,
    plan::{LIMIT, side::WALL},
    win::{
        plan::{Client, Pin, Process, Windows, look::allowed_frame_until},
        service, stop,
        uia::Deadline,
    },
};
use ::windows::Win32::Graphics::Imaging::IWICImagingFactory;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc,
    },
    thread,
    time::Duration,
};

const BOUNDED: &str = "result picture timed out";
const LOST: &str = "pinned window changed or unavailable";
static BUSY: AtomicBool = AtomicBool::new(false);

struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        BUSY.store(false, Relaxed);
    }
}

struct Identity {
    handle: usize,
    pid: u32,
    created: u64,
}
impl Identity {
    fn new(h: HWND, p: &Process) -> Self {
        Self {
            handle: h.0 as usize,
            pid: p.pid,
            created: p.created,
        }
    }
    fn open(&self) -> Check<(HWND, Process)> {
        let h = HWND(self.handle as *mut _);
        let process = Process::open(selection::pid(h)?)?;
        if process.pid != self.pid || process.created != self.created {
            return Err(LOST);
        }
        Ok((h, process))
    }
}

type Sample = (usize, RECT, Vec<u8>);

fn sample(s: &Session, factory: &IWICImagingFactory, settings: &Settings) -> Check<Sample> {
    s.check()?;
    desktop()?;
    allowed_frame_until(s.hwnd, &s.frame, settings, s.deadline.0)?;
    let frame = bounds(s.hwnd)?;
    let mapping = Mapping::new(frame, 96)?;
    let raw = pixels::window(s, mapping, Duration::from_millis(240))?;
    if bounds(s.hwnd)? != frame {
        return Err("window moved during capture");
    }
    Ok((s.hwnd.0 as usize, frame, wic::scale(factory, mapping, raw)?))
}

fn samples(s: &Session, factory: &IWICImagingFactory, settings: &Settings) -> Check<Vec<Sample>> {
    let mut frames = vec![sample(s, factory, settings)?];
    for h in popups(s)?.into_iter().take(POPUPS) {
        s.time()?;
        let candidate =
            for_window(s, h, settings).and_then(|popup| sample(&popup, factory, settings));
        match candidate {
            Ok(frame) => frames.push(frame),
            Err(SECURE_DESKTOP) => return Err(SECURE_DESKTOP),
            Err(_) => {}
        }
    }
    Ok(frames)
}

fn settle(s: &mut Session, settings: &Settings) -> Check<()> {
    let full = s.deadline;
    let end = (Instant::now() + Duration::from_millis(750)).min(full.0);
    s.deadline = Deadline(end);
    let result = (|| {
        let factory = wic::factory()?;
        let mut prior = None;
        while !s.deadline.expired() {
            match samples(s, &factory, settings) {
                Ok(frames) if prior.as_ref() == Some(&frames) => break,
                Ok(frames) => prior = Some(frames),
                Err(why @ (SECURE_DESKTOP | crate::win::vault::PRIVATE)) => return Err(why),
                Err(_) => prior = None,
            }
            s.sleep_checked(
                Duration::from_millis(100).min(end.saturating_duration_since(Instant::now())),
            )?;
        }
        Ok(())
    })();
    s.deadline = full;
    s.time()?;
    match result {
        Err("input deadline exceeded") => Ok(()),
        other => other,
    }
}

struct Capture {
    frame: Identity,
    content: Option<Identity>,
    app: String,
    apps: Vec<String>,
    settings: Settings,
    deadline: Deadline,
    cancel: Arc<AtomicBool>,
}
impl Capture {
    fn check(&self) -> Check<()> {
        if self.cancel.load(Relaxed) || self.deadline.expired() {
            return Err(BOUNDED);
        }
        desktop()
    }

    fn take(self, sent: bool) -> Check<Picture> {
        self.check()?;
        let (h, process) = self.frame.open()?;
        self.verify_frame(h, &process)?;
        let client = Client::start(self.deadline)?;
        self.check()?;
        let pin = Pin::new(h, process, &client.automation)?;
        let mut s = Session::bind(pin, &self.app, client, self.deadline, None, None, true)?;
        s.read_cancel = Some(self.cancel.clone());
        if sent {
            settle(&mut s, &self.settings)?;
        }
        let options = Shot {
            area: Area::Window,
            monitor: None,
            max_side: 800,
            allow_unchecked: false,
            path: None,
        };
        let image = picture(&s, &self.apps, &options, &self.settings, true, true)?;
        self.frame.open()?;
        self.verify_frame(h, &s.frame)?;
        Ok(image)
    }

    fn verify_frame(&self, h: HWND, process: &Process) -> Check<()> {
        let app = allowed_frame_until(h, process, &self.settings, self.deadline.0)?;
        if !service::same_name(&app, &self.app) {
            return Err(LOST);
        }
        if let Some(content) = &self.content {
            let (child, _) = content.open()?;
            if selection::root(child) != h {
                return Err(LOST);
            }
        }
        self.check()
    }
}

pub(in crate::win::plan) fn result(
    d: &Windows,
    app: &str,
    apps: &[String],
    sent: bool,
) -> Check<Option<Picture>> {
    let now = Instant::now();
    let Some(pin) = d.pinned(app) else {
        return Ok(None);
    };
    pin.alive()?;
    let mut end = (now + Duration::from_secs(3)).min(d.start + Duration::from_millis(LIMIT));
    if let Some(since) = d.control.as_ref().and_then(|c| c.since.get()) {
        end = end.min(*since + Duration::from_millis(WALL));
    }
    if Instant::now() >= end {
        return Err(BOUNDED);
    }
    if BUSY.swap(true, Relaxed) {
        return Err("result capture already finishing");
    }
    let slot = Slot;
    let cancel = Arc::new(AtomicBool::new(false));
    let capture = Capture {
        frame: Identity::new(pin.hwnd, &pin.frame),
        content: pin
            .host_child
            .zip(pin.content.as_deref())
            .map(|(h, p)| Identity::new(h, p)),
        app: app.to_owned(),
        apps: apps.to_vec(),
        settings: d.settings.clone(),
        deadline: Deadline(end),
        cancel: cancel.clone(),
    };
    let (tx, rx) = mpsc::sync_channel(1);
    // UIA or the graphics driver may finish a call after its deadline. The
    // runner can still stop waiting and release the plan without its pixels.
    thread::Builder::new()
        .spawn(move || {
            let _slot = slot;
            let _ = tx.send(capture.take(sent));
        })
        .map_err(|_| "cannot start result capture")?;
    let result = (|| loop {
        stop::check()?;
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(BOUNDED);
        }
        match rx.recv_timeout(left.min(Duration::from_millis(10))) {
            Ok(result) => {
                stop::check()?;
                return if Instant::now() < end {
                    result.map(Some)
                } else {
                    Err(BOUNDED)
                };
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("result capture failed"),
        }
    })();
    cancel.store(true, Relaxed);
    result
}
