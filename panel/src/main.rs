#![windows_subsystem = "windows"]

mod layout;
mod model;
mod native;
mod notice;
mod origin;
mod overlay;
mod tray;

use deskleash::panel::{self, Marker, Reply, Update, VERSION};
use serde_json::{Value, json};
use std::{
    io, process,
    sync::{
        Mutex,
        mpsc::{self, SyncSender},
    },
    thread,
};
use tauri::{State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

type Check<T> = Result<T, &'static str>;
enum Event {
    Loaded(String),
    Update(Update),
    Measured(u64, i32),
    Painted(u64),
    Changed,
    Drag(Drag),
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Drag {
    Start,
    Move,
    End,
}
struct Shared {
    model: Mutex<model::Model>,
    bounds: Mutex<Option<layout::Rect>>,
    marker: Marker,
    events: SyncSender<Event>,
    replies: SyncSender<Reply>,
}
impl Shared {
    fn send(&self, event: Event) {
        if self.events.try_send(event).is_err() {
            process::exit(1)
        }
    }
    fn reply(&self, reply: Reply) {
        if self.replies.try_send(reply).is_err() {
            process::exit(1)
        }
    }
    fn pause(&self) {
        // Do not leave a working-looking panel behind if persistence failed.
        if self.marker.pause().is_err() {
            process::exit(1)
        }
    }
}

#[tauri::command]
fn view(window: WebviewWindow, state: State<'_, Shared>, initial: bool) -> Result<Value, ()> {
    if initial {
        state.send(Event::Loaded(window.label().into()))
    }
    let m = state.model.lock().map_err(|_| ())?;
    Ok(match window.label() {
        "card" => json!({
            "kind": "card",
            "card": m.card(),
            "tabs": m.tabs.iter().map(|c| json!({
                "seq": c.seq, "time": c.time, "result": c.result,
            })).collect::<Vec<_>>(),
            "working": m.working(),
            "paused": state.marker.paused(),
        }),
        "pointer" => json!({"kind":"pointer","label":m.label,"left":m.left,"above":m.above}),
        "history" => json!({"kind":"history","history":m.history}),
        "notice" => json!({"kind":"notice","text":m.notice}),
        _ => return Err(()),
    })
}
#[tauri::command]
fn measured(window: WebviewWindow, state: State<'_, Shared>, seq: u64, height: i32) {
    if window.label() == "card" && (1..=100_000).contains(&height) {
        state.send(Event::Measured(seq, height))
    }
}
#[tauri::command]
fn painted(window: WebviewWindow, state: State<'_, Shared>, seq: u64) {
    if window.label() == "card" {
        state.send(Event::Painted(seq))
    }
}
#[tauri::command]
fn stop(window: WebviewWindow, state: State<'_, Shared>) {
    // No server round trip. The stop hook may already have ended this
    // plan on mouse-down or even on the approach to the button.
    if window.label() == "card" {
        state.pause();
        state.send(Event::Changed)
    }
}
#[tauri::command]
fn tab(window: WebviewWindow, state: State<'_, Shared>, action: &str, seq: u64) -> Result<(), ()> {
    if window.label() == "card" {
        let mut m = state.model.lock().map_err(|_| ())?;
        match action {
            "select" => m.select(seq),
            "close" => m.close(seq),
            "close_all" => m.close_all(),
            _ => return Err(()),
        }
        drop(m);
        state.send(Event::Changed)
    }
    Ok(())
}
/// The page only says when. The position comes from the real pointer.
#[tauri::command]
fn drag(window: WebviewWindow, state: State<'_, Shared>, phase: Drag) {
    if window.label() == "card" {
        state.send(Event::Drag(phase))
    }
}
/// Saying no is always possible. Saying yes takes a real click on this card,
/// after the question has been visible long enough to be read.
#[tauri::command]
fn answer(
    window: WebviewWindow,
    state: State<'_, Shared>,
    seq: u64,
    allow: bool,
) -> Result<bool, ()> {
    if window.label() != "card" {
        return Err(());
    }
    let bounds = *state.bounds.lock().map_err(|_| ())?;
    let mut m = state.model.lock().map_err(|_| ())?;
    let ready = m
        .card()
        .and_then(|c| c.ask.as_ref())
        .is_some_and(|a| a.seq == seq && a.since.elapsed().as_millis() >= 700);
    if allow && !(ready && origin::physical_click(|p| bounds.is_some_and(|r| r.near(p, 0)))) {
        return Ok(false);
    }
    if m.answer(seq, allow) {
        drop(m);
        state.reply(Reply::Answer { seq, allow });
        state.send(Event::Changed)
    }
    Ok(true)
}

fn window(app: &tauri::App, kind: &str, title: &str) -> Check<(WebviewWindow, native::Window)> {
    let overlay = kind != "history";
    let win = WebviewWindowBuilder::new(app, kind, WebviewUrl::App("index.html".into()))
        .title(title)
        .visible(false)
        .focused(false)
        .focusable(!overlay)
        .inner_size(if overlay { 344. } else { 420. }, 520.)
        .transparent(overlay)
        .decorations(!overlay)
        .shadow(!overlay)
        .resizable(!overlay)
        .skip_taskbar(overlay)
        .always_on_top(overlay)
        .incognito(true)
        .devtools(false)
        .disable_drag_drop_handler()
        .on_navigation(|url| {
            url.scheme() == "http"
                && url.host_str() == Some("tauri.localhost")
                && matches!(url.path(), "/" | "/index.html")
        })
        .build()
        .map_err(|_| "cannot build panel")?;
    let native =
        native::Window::protect(win.hwnd().map_err(|_| "no window handle")?.0 as usize, kind)?;
    win.on_window_event({
        let handle = win.clone();
        move |event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if !overlay {
                    let _ = handle.hide();
                }
            }
        }
    });
    Ok((win, native))
}

fn main() {
    std::panic::set_hook(Box::new(|_| process::exit(1)));
    if run().is_err() {
        process::exit(1)
    }
}
fn run() -> Check<()> {
    if std::env::args().nth(1).as_deref() == Some("notice") {
        return notice::run();
    }
    // A GUI-subsystem executable still receives redirected standard handles.
    // Wait for the job assignment and version check before starting WebView2.
    let mut input = io::stdin().lock();
    if panel::read::<Update>(&mut input)? != (Update::Hello { version: VERSION }) {
        return Err("incompatible server");
    }
    drop(input);
    native::keep_pipes()?;
    deskleash::win::initialize().map_err(|_| "PMv2 required")?;
    let (events, rx) = mpsc::sync_channel(256);
    let (replies, out) = mpsc::sync_channel(16);
    let shared = Shared {
        model: Mutex::default(),
        bounds: Mutex::default(),
        marker: Marker::open()?,
        events: events.clone(),
        replies,
    };
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(msg) = panel::read(&mut input) {
            if events.try_send(Event::Update(msg)).is_err() {
                break;
            }
        }
        process::exit(0)
    });
    thread::spawn(move || {
        let mut output = io::stdout().lock();
        for reply in out {
            if panel::write(&mut output, &reply).is_err() {
                process::exit(1)
            }
            if matches!(reply, Reply::Quit {}) {
                process::exit(0)
            }
        }
    });
    tauri::Builder::default()
        .manage(shared)
        .invoke_handler(tauri::generate_handler![
            view, measured, painted, stop, tab, answer, drag
        ])
        .setup(move |app| {
            let card = window(app, "card", "DeskLeash Plan")?;
            let pointer = window(app, "pointer", "DeskLeash Pointer")?;
            let notice = window(app, "notice", "DeskLeash Notice")?;
            let (history, _) = window(app, "history", "Past plans")?;
            let handle = app.handle().clone();
            thread::spawn(move || {
                if overlay::run(handle, rx, [card, pointer, notice], history).is_err() {
                    process::exit(1)
                }
            });
            thread::spawn(origin::monitor);
            let handle = app.handle().clone();
            thread::spawn(move || {
                let _ = tray::run(handle);
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .map_err(|_| "panel unavailable")
}
