use crate::{
    Check, Shared,
    native::{self, TrayLease, Working},
    origin,
};
use deskleash::panel::{Reply, Switch};
use std::{thread, time::Duration};
use tauri::{
    AppHandle, Manager,
    menu::{CheckMenuItem, Menu, MenuItem},
    tray::TrayIconBuilder,
};

const BAD: &str = "tray unavailable";

pub fn run(app: AppHandle) -> Check<()> {
    let _lease = TrayLease::acquire()?;
    let item = |id: &str, label: &str, enabled| {
        MenuItem::with_id(&app, id, label, enabled, None::<&str>).map_err(|_| BAD)
    };
    let status = item("status", "Ready", false)?;
    let toggle = item("toggle", "Pause", true)?;
    let choice = |id: &str, label: &str, switch| {
        let on = app.state::<Shared>().marker.on(switch);
        CheckMenuItem::with_id(&app, id, label, true, on, None::<&str>).map_err(|_| BAD)
    };
    let front = choice("front", "Work in front", Switch::InFront)?;
    let slow = choice("slow", "Slow pointer", Switch::SlowPointer)?;
    let record = choice("record", "Show in recordings", Switch::InRecordings)?;
    let blocked = item("blocked", "Blocked apps", true)?;
    let history = item("history", "Past plans", true)?;
    let quit = item("quit", "Quit DeskLeash", true)?;
    let menu = Menu::with_items(
        &app,
        &[
            &status, &toggle, &front, &slow, &record, &blocked, &history, &quit,
        ],
    )
    .map_err(|_| BAD)?;
    let icon = app.default_window_icon().ok_or(BAD)?.clone();
    let action = toggle.clone();
    let _tray = TrayIconBuilder::new()
        .icon(icon)
        .menu(&menu)
        .tooltip("DeskLeash")
        .on_menu_event(move |app, event| {
            let state = app.state::<Shared>();
            match event.id().as_ref() {
                "toggle" => {
                    if action.text().is_ok_and(|v| v == "Pause") {
                        state.pause()
                    } else if action.text().is_ok_and(|v| v == "Resume")
                        && state.marker.paused()
                        && origin::physical()
                    {
                        let _ = state.marker.resume();
                    }
                }
                id @ ("front" | "slow" | "record") => {
                    let (item, switch) = match id {
                        "front" => (&front, Switch::InFront),
                        "record" => (&record, Switch::InRecordings),
                        _ => (&slow, Switch::SlowPointer),
                    };
                    let _ = state.marker.set(switch, !state.marker.on(switch));
                    // Show what is saved, also when saving failed.
                    let _ = item.set_checked(state.marker.on(switch));
                }
                "blocked" => {
                    let _ = state.marker.settings_file().and_then(native::edit);
                }
                "history" => {
                    if let Some(win) = app.get_webview_window("history") {
                        let _ = win.unminimize();
                        let _ = win.show();
                        let _ = win.set_focus();
                    }
                }
                "quit" => {
                    if Working::any() {
                        state.pause()
                    }
                    state.reply(Reply::Quit {});
                }
                _ => {}
            }
        })
        .build(&app)
        .map_err(|_| BAD)?;
    let state = app.state::<Shared>();
    let mut last = "";
    loop {
        let paused = state.marker.paused();
        let line = if paused {
            "Paused by you"
        } else if Working::any() {
            "Working"
        } else {
            "Ready"
        };
        if last != line {
            toggle
                .set_text(if paused { "Resume" } else { "Pause" })
                .map_err(|_| BAD)?;
            status.set_text(line).map_err(|_| BAD)?;
            last = line;
        }
        thread::sleep(Duration::from_millis(350));
    }
}
