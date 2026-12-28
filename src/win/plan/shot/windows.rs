use super::*;
use crate::{
    data::Settings,
    win::plan::{Pin, Process, look::allowed_frame_until},
};
use std::time::Duration;

pub(in crate::win::plan) const POPUPS: usize = 8;

pub(super) fn union(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

fn overlap(a: RECT, b: RECT) -> Option<RECT> {
    let rect = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
}

pub(in crate::win::plan) fn popups(s: &Session) -> Check<Vec<HWND>> {
    let mut found = Vec::new();
    for h in selection::handles(None, s.deadline.0, !s.passive)? {
        s.time()?;
        if h != s.hwnd
            && selection::pid(h) == Ok(s.frame.pid)
            && selection::shown(h, false) == Ok(true)
            && selection::owned_by(h, s.hwnd, || s.time())?
            && bounds(h).is_ok_and(|r| overlap(r, r).is_some())
        {
            found.push(h);
        }
    }
    Ok(found)
}

pub(in crate::win::plan) fn for_window(
    s: &Session,
    h: HWND,
    settings: &Settings,
) -> Check<Session> {
    s.time()?;
    let process = Process::open(selection::pid(h)?)?;
    if !s.frame.same(&process) {
        return Err("window process changed");
    }
    allowed_frame_until(h, &process, settings, s.deadline.0)?;
    s.time()?;
    s.read_pin(Pin::new(h, process, &s.automation)?)
}

struct Layer {
    frame: RECT,
    popup: bool,
    raw: Vec<u8>,
    masks: Vec<RECT>,
    unchecked: bool,
}

fn capture(
    s: &Session,
    owner: HWND,
    apps: &[String],
    shot: &Shot,
    p: &mut Picture,
    settings: &Settings,
) -> Check<Layer> {
    let main = s.hwnd == owner;
    let check = || {
        s.check()?;
        desktop()?;
        if !selection::shown(s.hwnd, false)? {
            return Err("window hidden or minimized during capture");
        }
        if !main && !selection::owned_by(s.hwnd, owner, || s.time())? {
            return Err("popup owner changed");
        }
        allowed_frame_until(s.hwnd, &s.frame, settings, s.deadline.0)?;
        s.time()
    };
    let scan = |frame, retry: &mut bool| {
        let mut masks = privacy::collect(s, apps, shot, frame, settings, false)?;
        if masks.incomplete && *retry {
            *retry = false;
            let next = privacy::collect(s, apps, shot, frame, settings, false)?;
            masks.rects.extend(next.rects);
            masks.incomplete = next.incomplete;
        }
        privacy::unchecked(masks.incomplete, shot.allow_unchecked)?;
        Ok(masks)
    };
    let mut retry = main;
    for _ in 0..2 {
        check()?;
        let frame = bounds(s.hwnd)?;
        let mapping = Mapping::new(frame, shot.max_side)?;
        let mut masks = timed(&mut p.redact_ms, || scan(frame, &mut retry))?;
        check()?;
        if bounds(s.hwnd)? != frame {
            continue;
        }
        // A popup that produces no frame should leave time for the main image.
        let wait = if main {
            Duration::from_secs(3)
        } else {
            Duration::from_millis(350)
        };
        let raw = timed(&mut p.capture_ms, || pixels::window(s, mapping, wait));
        check()?;
        if bounds(s.hwnd)? != frame {
            continue;
        }
        let raw = raw?;
        if main {
            timed(&mut p.capture_ms, || non_black(&raw))?;
        }
        let after = timed(&mut p.redact_ms, || scan(frame, &mut retry))?;
        check()?;
        if bounds(s.hwnd)? == frame {
            masks.rects.extend(after.rects);
            masks.rects.retain_mut(|r| {
                if let Some(clipped) = overlap(*r, frame) {
                    *r = clipped;
                    true
                } else {
                    false
                }
            });
            return Ok(Layer {
                frame,
                popup: !main,
                raw,
                masks: masks.rects,
                unchecked: masks.incomplete || after.incomplete,
            });
        }
    }
    Err("window moved during capture")
}

fn blend(out: &mut [u8], canvas: RECT, raw: &[u8], frame: RECT, popup: bool) {
    let Some(visible) = overlap(canvas, frame) else {
        return;
    };
    let stride = |r: RECT| (r.right - r.left) as usize * 4;
    let offset =
        |r: RECT, y| (y - r.top) as usize * stride(r) + (visible.left - r.left) as usize * 4;
    let len = stride(visible);
    for y in visible.top..visible.bottom {
        let dst = offset(canvas, y);
        let src = offset(frame, y);
        let dest = &mut out[dst..dst + len];
        let source = &raw[src..src + len];
        if !popup {
            dest.copy_from_slice(source);
            continue;
        }
        for (d, s) in dest
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(source.as_chunks::<4>().0)
        {
            let inverse = 255 - u16::from(s[3]);
            for i in 0..3 {
                d[i] = s[i].saturating_add(((u16::from(d[i]) * inverse + 127) / 255) as u8);
            }
        }
    }
}

#[derive(Default)]
struct Canvas {
    frames: Option<RECT>,
    visible: Option<RECT>,
    raw: Vec<u8>,
    masks: Vec<RECT>,
    unchecked: bool,
}

impl Canvas {
    fn paint(&mut self, layer: Layer, desktop: RECT) -> Check<()> {
        let frames = self.frames.map_or(layer.frame, |r| union(r, layer.frame));
        if let Some(rect) = overlap(frames, desktop) {
            // Keep only the canvas and the current capture in memory.
            if self.visible != Some(rect) {
                let [w, h] = Mapping::new(rect, 1)?.physical_size;
                let mut expanded = vec![128; (w * h * 4) as usize];
                if let Some(previous) = self.visible {
                    blend(&mut expanded, rect, &self.raw, previous, false);
                }
                self.raw = expanded;
                self.visible = Some(rect);
            }
            blend(&mut self.raw, rect, &layer.raw, layer.frame, layer.popup);
        }
        self.frames = Some(frames);
        self.unchecked |= layer.unchecked;
        self.masks.extend(layer.masks);
        Ok(())
    }

    fn finish(mut self, max_side: u32, p: &mut Picture) -> Check<(Vec<u8>, Vec<RECT>)> {
        let rect = self.visible.ok_or("window outside virtual desktop")?;
        p.mapping = Mapping::new(rect, max_side)?;
        p.unchecked = self.unchecked;
        for r in &self.masks {
            p.mapping.mask(&mut self.raw, *r, false);
        }
        Ok((self.raw, self.masks))
    }
}

pub(super) fn compose(
    s: &Session,
    apps: &[String],
    shot: &Shot,
    p: &mut Picture,
    settings: &Settings,
    app_windows: bool,
) -> Check<(Vec<u8>, Vec<RECT>)> {
    s.check()?;
    desktop()?;
    let main = s.hwnd;
    let screen = screen_region(None)?;
    let mut primary = capture(s, main, apps, shot, p, settings)?;
    primary.popup = !app_windows && selection::main_window(main)? != main;
    let main_frame = primary.frame;
    let mut canvas = Canvas::default();
    timed(&mut p.capture_ms, || canvas.paint(primary, screen))?;
    if app_windows {
        let handles = popups(s)?;
        p.popups_missing = handles.len();
        // EnumWindows starts at the front. Paint the frontmost eight
        // from the back so the topmost popup wins.
        for h in handles.into_iter().take(POPUPS).rev() {
            s.check()?;
            let layer = for_window(s, h, settings)
                .and_then(|popup| capture(&popup, main, apps, shot, p, settings));
            if let Ok(layer) = layer
                && timed(&mut p.capture_ms, || canvas.paint(layer, screen)).is_ok()
            {
                p.popups_missing -= 1;
            }
        }
    }
    s.check()?;
    if bounds(main)? != main_frame || screen_region(None)? != screen {
        return Err("window moved during capture");
    }
    let start = Instant::now();
    let result = canvas.finish(shot.max_side, p);
    p.redact_ms += start.elapsed().as_millis() as u64;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect([left, top, right, bottom]: [i32; 4]) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    fn layer(frame: [i32; 4], pixel: [u8; 4], popup: bool) -> Layer {
        let frame = rect(frame);
        Layer {
            frame,
            raw: pixel.repeat(((frame.right - frame.left) * (frame.bottom - frame.top)) as usize),
            masks: Vec::new(),
            unchecked: false,
            popup,
        }
    }

    #[test]
    fn compositing_clips_premultiplied_pixels_at_negative_origins() {
        let canvas = rect([-2, -2, 0, 0]);
        let mut out = [10, 20, 30, 255].repeat(4);
        let raw = [
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [50, 0, 0, 128],
            [0, 100, 0, 255],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 100, 255],
        ]
        .concat();
        blend(&mut out, canvas, &raw, rect([-3, -3, 0, 0]), true);
        assert_eq!(
            out,
            [
                55, 10, 15, 255, 0, 100, 0, 255, 10, 20, 30, 255, 0, 0, 100, 255
            ]
        );
        blend(
            &mut out,
            canvas,
            &[70, 80, 90, 255].repeat(4),
            rect([-1, -1, 1, 1]),
            true,
        );
        assert_eq!(&out[12..], &[70, 80, 90, 255]);
    }

    #[test]
    fn composed_union_maps_to_screen_and_masks_covering_layers() {
        let mut main = layer([-4, 1, 0, 3], [0, 0, 240, 255], false);
        main.masks.push(rect([-1, 2, 0, 3]));
        let mut popup = layer([-1, 2, 4, 5], [0, 240, 0, 255], true);
        popup.masks.push(rect([0, 2, 1, 3]));
        let top = layer([0, 2, 2, 3], [240, 0, 0, 255], true);
        let mut p = Picture::default();
        let mut canvas = Canvas::default();
        for layer in [main, popup, top] {
            canvas.paint(layer, rect([-2, 0, 2, 4])).unwrap();
        }
        let (out, masks) = canvas.finish(2, &mut p).unwrap();
        assert_eq!(p.mapping.origin, [-2, 1]);
        assert_eq!(p.mapping.physical_size, [4, 3]);
        assert_eq!(p.mapping.image_size, [2, 2]);
        assert_eq!(p.mapping.physical(2., 2.), [2, 4]);
        let rgb = |x: usize, y: usize| &out[(y * 4 + x) * 4..(y * 4 + x) * 4 + 3];
        assert_eq!(rgb(0, 0), [0, 0, 240]);
        assert_eq!(rgb(3, 0), [128; 3]);
        assert_eq!(rgb(3, 1), [240, 0, 0]);
        assert_eq!(rgb(3, 2), [0, 240, 0]);
        assert_eq!(rgb(1, 1), [0; 3]);
        assert_eq!(rgb(2, 1), [0; 3]);
        assert_eq!(masks.len(), 2);
    }
}
