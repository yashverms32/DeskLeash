//! `deskleash-panel notice` shows each line from stdin as floating text at
//! the bottom of the screen until stdin closes. The live test script uses it.
use crate::{Check, native};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead},
    process,
    sync::Mutex,
    thread,
};
use tauri::{Manager, State};

const BAD: &str = "notice unavailable";
struct Text(Mutex<String>);

#[tauri::command]
fn view(state: State<'_, Text>, initial: bool) -> Result<Value, ()> {
    let _ = initial;
    let text = state.0.lock().map_err(|_| ())?;
    Ok(json!({"kind":"notice","text":*text}))
}

pub fn run() -> Check<()> {
    deskleash::win::initialize().map_err(|_| "PMv2 required")?;
    tauri::Builder::default()
        .manage(Text(Mutex::default()))
        .invoke_handler(tauri::generate_handler![view])
        .setup(|app| {
            let (window, native) = crate::window(app, "notice", "DeskLeash Tests")?;
            native.show(native::monitor(None)?.notice(true))?;
            let handle = app.handle().clone();
            thread::spawn(move || {
                for line in io::stdin().lock().lines() {
                    let Ok(line) = line else { break };
                    if let Ok(mut text) = handle.state::<Text>().0.lock() {
                        *text = line.chars().take(120).collect()
                    }
                    if window.eval("window.refresh()").is_err() {
                        break;
                    }
                }
                process::exit(0)
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .map_err(|_| BAD)
}
