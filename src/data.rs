//! Shared, fail-closed policy for the CLI and stdio server.
use crate::input::{Check, parse::Options};
use serde::Deserialize;
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering::SeqCst},
};

pub(crate) const PAUSED: &str =
    "paused by the user; only the user can resume, from the tray icon or with: deskleash resume";
const INVALID: &str = "invalid DeskLeash settings.json";
static FAILED_PAUSE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Settings {
    pub blocked_apps: Vec<String>,
    pub idle_ms: u32,
    pub idle_wait_ms: u32,
    /// Keep the app a plan works in in front. The tray menu turns it off.
    #[serde(skip)]
    pub in_front: bool,
    /// Give people time to see where the plan clicks. Also in the tray menu.
    #[serde(skip)]
    pub slow_pointer: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            blocked_apps: vec![],
            idle_ms: 2000,
            idle_wait_ms: 30000,
            in_front: false,
            slow_pointer: false,
        }
    }
}
impl Settings {
    pub fn allow(&self, app: &str) -> Check<()> {
        if app.eq_ignore_ascii_case("deskleash-panel.exe") {
            return Err("the agent panel is protected");
        }
        if self
            .blocked_apps
            .iter()
            .any(|b| crate::win::service::same_name(b, app))
        {
            Err("app blocked by settings.json")
        } else {
            Ok(())
        }
    }
    pub fn apps(&self, apps: &[String]) -> Check<()> {
        apps.iter().try_for_each(|app| self.allow(app))
    }
}

/// Choices in the tray menu. Each file means the choice is not at its default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    InFront,
    SlowPointer,
    /// Let screenshots and recordings show the card, pointer and notice.
    InRecordings,
}
impl Switch {
    fn file(self) -> &'static str {
        match self {
            Self::InFront => "behind",
            Self::SlowPointer => "quick",
            Self::InRecordings => "recordable",
        }
    }
    fn default_on(self) -> bool {
        self != Self::InRecordings
    }
}

#[derive(Clone)]
pub(crate) struct Data {
    pub dir: PathBuf,
    // A debug fixture can only add a second pause check.
    real: Option<PathBuf>,
    pub fixture: Option<usize>,
}
pub(crate) fn optional(path: &Path) -> Check<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e)
            if e.kind() == ErrorKind::NotFound
                && matches!(fs::symlink_metadata(path),Err(e) if e.kind()==ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        _ => Err("file unreadable"),
    }
}
fn paused(dir: &Path) -> bool {
    match fs::metadata(dir) {
        Ok(m) if !m.is_dir() => return true,
        Err(e) if e.kind() != ErrorKind::NotFound => return true,
        _ => {}
    }
    let path = dir.join("paused");
    !matches!(fs::symlink_metadata(&path),Err(e) if e.kind()==ErrorKind::NotFound)
}
impl Data {
    pub fn local() -> Check<Self> {
        // Not under AppData. The Claude app is a Store-style package, and Windows
        // gives such apps a private copy of new folders there. A terminal or
        // Notepad would then look at different files than the server.
        let dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or("USERPROFILE unavailable")?
            .join(".deskleash");
        Ok(Self::at(dir))
    }
    pub fn at(dir: PathBuf) -> Self {
        Self {
            dir,
            real: None,
            fixture: None,
        }
    }
    pub fn server() -> Check<Self> {
        let data = Self::local()?;
        #[cfg(debug_assertions)]
        if let Ok(raw) = std::env::var("DESKLEASH_TEST_HWND") {
            let h = raw
                .parse::<usize>()
                .ok()
                .filter(|h| *h != 0)
                .ok_or("bad test window")?;
            crate::win::service::fixture_window(h)?;
            let dir = PathBuf::from(format!("target/live-mcp-{h}"));
            if !dir.is_dir() {
                return Err("missing fixture directory");
            }
            return Ok(Self {
                dir,
                real: Some(data.dir),
                fixture: Some(h),
            });
        }
        Ok(data)
    }
    pub fn ready(&self) -> Check<()> {
        if FAILED_PAUSE.load(SeqCst)
            || paused(&self.dir)
            || self.real.as_deref().is_some_and(paused)
        {
            Err(PAUSED)
        } else {
            Ok(())
        }
    }
    pub fn pause(&self) -> Check<()> {
        let result = fs::create_dir_all(&self.dir)
            .and_then(|_| fs::File::create_new(self.dir.join("paused"))?.sync_all());
        match result {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
            Err(_) => {
                FAILED_PAUSE.store(true, SeqCst);
                Err("cannot persist pause; this process will stay paused")
            }
        }
    }
    pub fn resume(&self) -> Check<()> {
        match fs::remove_file(self.dir.join("paused")) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(_) => Err("cannot clear pause marker"),
        }
    }
    /// The default unless the user changed it. A small file, like the pause, so
    /// the menu never has to rewrite the user's settings.
    pub fn on(&self, switch: Switch) -> bool {
        fs::symlink_metadata(self.dir.join(switch.file())).is_err() == switch.default_on()
    }
    pub fn set(&self, switch: Switch, on: bool) -> Check<()> {
        let path = self.dir.join(switch.file());
        let result = if on == switch.default_on() {
            fs::remove_file(path)
        } else {
            fs::create_dir_all(&self.dir).and_then(|_| fs::File::create_new(path).map(drop))
        };
        match result {
            Err(e) if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::AlreadyExists) => {
                Err("cannot save the choice")
            }
            _ => Ok(()),
        }
    }
    pub fn settings(&self) -> Check<Settings> {
        let mut settings = read_settings(&self.dir)?;
        settings.in_front = self.on(Switch::InFront);
        settings.slow_pointer = self.on(Switch::SlowPointer);
        if let Some(real) = &self.real {
            let base = read_settings(real)?;
            settings.blocked_apps.extend(base.blocked_apps);
            settings.idle_ms = settings.idle_ms.max(base.idle_ms);
        }
        Ok(settings)
    }
}
fn read_settings(dir: &Path) -> Check<Settings> {
    let Some(bytes) =
        optional(&dir.join("settings.json")).map_err(|_| "cannot read DeskLeash settings.json")?
    else {
        return Ok(Settings::default());
    };
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(INVALID);
    }
    let settings: Settings = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    for app in &settings.blocked_apps {
        Options::default()
            .option("", "--app", app)
            .map_err(|_| INVALID)?;
    }
    Ok(settings)
}
