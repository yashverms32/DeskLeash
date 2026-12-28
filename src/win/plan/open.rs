mod catalog;
pub(super) mod policy;
use super::{
    Check, Desktop, Duration, Instant, Pin, Row, Windows, keyboard, stop, window,
    windows as selection,
};
use crate::plan::{LIMIT, Open, Opening, Progress};
use std::{
    fs::OpenOptions,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use windows::{
    Win32::{
        Foundation::*,
        Security::*,
        Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ},
        System::{Com::*, Threading::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

#[derive(Default)]
pub(in crate::win) struct Cache {
    entries: Option<Vec<policy::Entry>>,
    attempted: Option<Instant>,
}
impl Cache {
    fn refresh(&mut self, load: impl FnOnce() -> Check<Vec<policy::Entry>>) -> Check<()> {
        self.attempted = Some(Instant::now());
        self.entries = None;
        self.entries = Some(load()?);
        Ok(())
    }
    fn due(&self, now: Instant) -> bool {
        self.attempted
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(600))
    }
    pub(in crate::win) fn warm(&mut self) {
        if self.due(Instant::now()) {
            let _ = self.refresh(|| catalog::entries(|| Ok(())));
        }
    }
    fn select(
        &mut self,
        o: &Open,
        info: &mut Opening,
        approved: bool,
        load: impl FnOnce() -> Check<Vec<policy::Entry>>,
    ) -> Check<policy::Entry> {
        if let Some(entries) = &self.entries {
            match policy::choose(o, entries.clone(), info, approved) {
                Err(policy::MISSING) => {}
                result => return result,
            }
        }
        self.refresh(load)?;
        policy::choose(
            o,
            self.entries.clone().ok_or(policy::MISSING)?,
            info,
            approved,
        )
    }
}

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: Exactly one owner per successful process/token open.
        let _ = unsafe { CloseHandle(self.0) };
    }
}
#[derive(Default)]
pub(super) struct State {
    child: Option<Owned>,
    requested: Option<(HWND, u32)>,

    before: Vec<HWND>,
    image: Option<String>,
    handoff: bool,
}
impl State {
    fn exit(&self) -> Option<u32> {
        let h = self.child.as_ref()?.0;
        let mut code = 0;
        // SAFETY: Query a pinned process only once it signals termination.
        unsafe {
            if WaitForSingleObject(h, 0) != WAIT_OBJECT_0 {
                return None;
            }
            GetExitCodeProcess(h, &mut code).ok()?;
        }
        Some(code)
    }
}

fn normal_user() -> Check<()> {
    let err = "open requires a non-elevated process";
    let mut h = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let mut len = 0;
    // SAFETY: Query only this process token, using the matching output type.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut h).map_err(|_| err)?;
        let token = Owned(h);
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            size_of_val(&elevation) as u32,
            &mut len,
        )
        .map_err(|_| err)?;
    }
    if elevation.TokenIsElevated != 0 {
        return Err(err);
    }
    Ok(())
}

fn failure(info: &mut Opening, e: windows::core::Error) -> &'static str {
    let hr = e.code().0 as u32;
    let code = if hr >> 16 == 0x8007 { hr & 0xffff } else { hr };
    info.error = Some(format!(
        "{} (code {code}, HRESULT {hr:#010x})",
        e.code().message()
    ));
    "Windows launch failed"
}

fn inspected_image(
    entry: &policy::Entry,
    info: &mut Opening,
    approved: bool,
) -> Check<std::fs::File> {
    use std::path::{Component, Prefix};
    let path = Path::new(&entry.path);
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err("absolute Start target required");
    };
    if !matches!(prefix.kind(), Prefix::Disk(_))
        || !path.is_absolute()
        || entry.path.get(2..).is_none_or(|s| s.contains(':'))
    {
        return Err("local Start target required");
    }
    // Keep the inspected file open without write/delete sharing until
    // dispatch. Never execute a WindowsApps alias or other reparse point.
    let meta = path.symlink_metadata().map_err(|e| {
        failure(
            info,
            WIN32_ERROR(e.raw_os_error().unwrap_or(5) as u32).into(),
        )
    })?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err("indirect Start target refused");
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)
        .map_err(|e| {
            failure(
                info,
                WIN32_ERROR(e.raw_os_error().unwrap_or(5) as u32).into(),
            )
        })?;
    policy::check(&entry.path, approved)?;
    // A short DOS path can hide the real base name from a string comparison.
    let canonical = path.canonicalize().map_err(|e| {
        failure(
            info,
            WIN32_ERROR(e.raw_os_error().unwrap_or(5) as u32).into(),
        )
    })?;
    let name = canonical
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("invalid Start target")?;
    policy::allowed(name, &[], approved)?;
    if !path
        .file_name()
        .is_some_and(|f| f.eq_ignore_ascii_case(name))
    {
        return Err("resolved executable name changed");
    }
    Ok(file)
}

fn launch(
    entry: &policy::Entry,
    info: &mut Opening,
    approved: bool,
    command: Option<String>,
    check: impl Fn() -> Check<()>,
) -> Check<Option<Owned>> {
    let _image = inspected_image(entry, info, approved)?;
    if let Some(id) = &entry.package {
        if command.is_some() {
            return Err("packaged browser cannot open an address");
        }
        // Package activation goes through an ID, which can be remapped
        // during updates. Re-resolve it before dispatch, never redirect.
        if catalog::package(id).as_ref() != Some(&entry.path) {
            return Err("package target changed");
        }
        // SAFETY: Exact AppsFolder AUMID, verified manifest executable.
        // Null arguments and no file/URI activation or elevation verbs.
        unsafe {
            let manager: IApplicationActivationManager =
                CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
                    .map_err(|e| failure(info, e))?;
            check()?;
            let pid = manager
                .ActivateApplication(&HSTRING::from(id), PCWSTR::null(), AO_NOERRORUI)
                .map_err(|e| failure(info, e))?;
            info.opened = true;
            info.launched_pid = Some(pid);
            Ok(OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            )
            .ok()
            .map(Owned))
        }
    } else {
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        let dir = entry.directory.as_deref().map(HSTRING::from);
        let cwd = dir.as_ref().map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr()));
        let mut command: Option<Vec<u16>> =
            command.map(|line| line.encode_utf16().chain([0]).collect());
        check()?;
        // SAFETY: Absolute application path, no inherited handles, normal
        // environment, no ShellExecute elevation fallback. The only command
        // line is the checked web address, in a buffer Windows may write to.
        unsafe {
            CreateProcessW(
                &HSTRING::from(&entry.path),
                command.as_mut().map(|line| PWSTR(line.as_mut_ptr())),
                None,
                None,
                false,
                Default::default(),
                None,
                cwd,
                &startup,
                &mut pi,
            )
            .map_err(|e| failure(info, e))?;
            info.opened = true;
            info.launched_pid = Some(pi.dwProcessId);
            let _ = CloseHandle(pi.hThread);
            Ok(Some(Owned(pi.hProcess)))
        }
    }
}

fn responsive(hwnd: HWND) -> bool {
    // SAFETY: WM_NULL carries no pointers and changes no input state.
    unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            150,
            None,
        )
        .0 != 0
    }
}

impl Windows {
    fn safe_open(&self) -> Check<()> {
        self.checkpoint()?;
        if !self.side.background && keyboard::busy(&[]) {
            return Err("user holds a modifier or mouse button");
        }
        Ok(())
    }

    pub(super) fn candidate(&self, o: &Open) -> Check<Option<Pin>> {
        let end = (self.start + Duration::from_millis(LIMIT))
            .min(Instant::now() + Duration::from_secs(10));
        if self.control.is_some()
            && let Some(old) = self.pinned(&o.app)
        {
            let pin = selection::match_window(old.hwnd, &o.app, &self.client.automation, end)?
                .ok_or("pinned window closed")?;
            super::side::identity(old, &pin, &self.client.automation)?;
            let h = self.working(&o.app, old.hwnd, end)?;
            let pin = if h == old.hwnd {
                pin
            } else {
                selection::match_window(h, &o.app, &self.client.automation, end)?
                    .ok_or("pinned window closed")?
            };
            policy::check(
                &pin.content.as_ref().unwrap_or(&pin.frame).path,
                self.shell_allowed(),
            )?;
            return Ok(Some(pin));
        }
        // EnumWindows gives desktop Z order, our approximation of recent use.
        let mut handles = selection::enumerate(None, end)?;
        if let Ok((front, _)) = window::foreground_identity() {
            handles.sort_by_key(|h| *h != front);
        }
        for h in handles {
            self.checkpoint()?;
            if self.required.is_some_and(|v| v != h) || !selection::shown(h, true).unwrap_or(false)
            {
                continue;
            }
            // SAFETY: Read-only availability check for this top-level HWND.
            if !unsafe { windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(h) }.as_bool()
            {
                continue;
            }
            let Ok(process) = selection::pid(h).and_then(super::Process::open) else {
                continue;
            };
            if !process.matches(&o.app) && !process.matches(super::HOST) {
                continue;
            }
            let Some(pin) = selection::match_window(h, &o.app, &self.client.automation, end)?
            else {
                continue;
            };
            // A toolbar or drop-down on top stands for its main window, unless
            // it is what the user has in front or a dialog that blocks the app.
            let main = selection::main_window(h)?;
            let front = window::foreground_identity().is_ok_and(|(f, _)| f == h);
            let pin = if main != h && !front && selection::enabled(main) {
                selection::match_window(main, &o.app, &self.client.automation, end)?.unwrap_or(pin)
            } else {
                pin
            };
            let h = pin.hwnd;
            let target = pin.content.as_ref().unwrap_or(&pin.frame);
            policy::check(&target.path, self.shell_allowed())?;
            self.checkpoint()?;
            if !responsive(h) {
                return Err("frontmost matching window is unresponsive");
            }
            return Ok(Some(pin));
        }
        Ok(None)
    }

    fn request_front(&mut self, pin: &Pin) -> Check<usize> {
        let h = pin.hwnd;
        pin.alive()?;
        self.safe_open()?;
        if selection::pid(h)? != pin.frame.pid {
            return Err("target window changed");
        }
        if let Some((child, p)) = pin.host_child.zip(pin.content.as_ref()) {
            // SAFETY: Check the hosted child still belongs to this frame.
            if selection::pid(child)? != p.pid || unsafe { GetAncestor(child, GA_ROOT) } != h {
                return Err("hosted content changed");
            }
        }
        self.launch.requested = Some((h, pin.frame.pid));
        self.side.foreground = Some(h);
        if self.side.background {
            window::check_foreground(h, pin.frame.pid).map_err(|_| "window no longer in front")?;
            return Ok(0);
        }
        // SAFETY: Only request foreground for the checked HWND. Both
        // requests can fail or be asynchronous. Poll verifies independently.
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindowAsync(h, SW_RESTORE);
            }
            self.safe_open()?;
            if selection::pid(h)? != pin.frame.pid {
                return Err("target window changed");
            }
            if GetForegroundWindow() == h {
                return Ok(0);
            }
        }
        Ok(keyboard::bring_forward(h, stop::tag()))
    }

    pub(super) fn begin_open(&mut self, o: &Open, row: &mut Row) -> Check<()> {
        self.launch = State::default();
        self.safe_open()?;
        let approved = self.shell_allowed();
        policy::allowed(&o.app, &[], approved)?;
        normal_user()?;
        let info = row.opening.as_mut().ok_or("missing open report")?;
        let start = self.now();
        let choice = (|| {
            // A page always gets a window of its own.
            let existing = if o.page.is_some() {
                None
            } else {
                self.candidate(o)?
            };
            if existing.is_some() {
                return Ok((existing, None));
            }
            if self.required.is_some() {
                return Err("test target not found");
            }
            let load = || catalog::entries(|| self.checkpoint());
            let entry = if let Some(cache) = &self.cache {
                cache.borrow_mut().select(o, info, approved, load)
            } else {
                policy::choose(o, load()?, info, approved)
            }
            .inspect_err(|&why| {
                if why == policy::MISSING {
                    failure(info, ERROR_FILE_NOT_FOUND.into());
                }
            })?;
            let existing = if o.page.is_some() {
                None
            } else {
                self.candidate(o)?
            };
            Ok((existing, Some(entry)))
        })();
        row.times.find_ms = self.now() - start;
        let (existing, entry) = choice?;
        let start = self.now();
        let result = if let Some(pin) = existing {
            self.remember(&o.app, &pin)?;

            self.request_front(&pin)
                .map(|sent| row.events_inserted += sent)
        } else {
            if self.side.background {
                return Err("background launch refused");
            }
            self.launch.before =
                selection::enumerate(None, self.start + Duration::from_millis(LIMIT))?;
            let entry = entry.ok_or(policy::MISSING)?;
            self.launch.image = Some(entry.path.clone());
            let command = match &o.page {
                Some(page) => Some(
                    page.command(&entry.path, &o.app)
                        .ok_or("invalid browser path")?,
                ),
                None => None,
            };
            let child = launch(&entry, info, approved, command, || self.safe_open());
            row.times.act_ms = self.now() - start;
            // Refresh for a future request only. A failed dispatch may
            // already have taken effect, so never launch a second time.
            if child.is_err()
                && let Some(cache) = &self.cache
            {
                let _ = cache
                    .borrow_mut()
                    .refresh(|| catalog::entries(|| self.checkpoint()));
            }
            self.launch.child = child?;
            if let Some(pid) = info.launched_pid.filter(|p| *p != 0 && *p != u32::MAX) {
                self.safe_open()?;
                // SAFETY: Grant only the PID returned by the successful dispatch.
                let _ = unsafe { AllowSetForegroundWindow(pid) };
            }
            Ok(())
        };
        row.times.act_ms = self.now() - start;
        result
    }

    /// The browser window that this step's launch added. A running browser
    /// takes the address over, so the new process says nothing about it.
    fn page_window(&self, o: &Open) -> Check<Option<Pin>> {
        let end = self.start + Duration::from_millis(LIMIT);
        let mut found = None;
        for h in selection::enumerate(None, end)? {
            self.checkpoint()?;
            // SAFETY: Read-only length of the caption. Tooltips have none.
            let titled = unsafe { GetWindowTextLengthW(h) } > 0;
            if !titled
                || self.launch.before.contains(&h)
                || !selection::shown(h, true).unwrap_or(false)
                || selection::main_window(h) != Ok(h)
            {
                continue;
            }
            let Some(pin) = selection::match_window(h, &o.app, &self.client.automation, end)?
            else {
                continue;
            };
            let same = |path: &String| crate::win::service::same_name(path, &pin.frame.path);
            if !self.launch.image.as_ref().is_some_and(same) {
                return Err("cannot establish launched window identity");
            }
            if found.replace(pin).is_some() {
                return Err("ambiguous launched windows");
            }
        }
        Ok(found)
    }

    pub(super) fn poll_open(&mut self, o: &Open, row: &mut Row) -> Check<Progress> {
        if o.page.is_some() && self.launch.requested.is_none() {
            let Some(pin) = self.page_window(o)? else {
                return Ok(Progress::Pending(None));
            };
            // From here on the plan works in this window, not in an older one.
            self.launch.handoff = true;
            self.side.roots.remove(&o.app);
            self.remember(&o.app, &pin)?;
            row.events_inserted += self.request_front(&pin)?;
        }
        let Some(pin) = self.candidate(o)? else {
            return Ok(Progress::Pending(self.launch.exit()));
        };
        let id = (pin.hwnd, pin.frame.pid);
        if self
            .launch
            .requested
            .is_some_and(|(h, pid)| pid != id.1 || !super::side::within(id.0, h))
        {
            return Ok(Progress::Background);
        }
        if self.launch.requested.is_none() {
            let target = pin.content.as_ref().unwrap_or(&pin.frame);
            let info = row.opening.as_ref().ok_or("missing open report")?;
            // A launcher may exit after handing the request to an existing process.
            // Require the exact image, spontaneous foreground and one new window.
            if info.opened && info.launched_pid != Some(target.pid) {
                if self.launch.before.contains(&pin.hwnd) {
                    return Err("cannot establish launched window identity");
                }
                let end = self.start + Duration::from_millis(LIMIT);
                for h in selection::enumerate(None, end)? {
                    if h != pin.hwnd
                        && !self.launch.before.contains(&h)
                        && selection::visible(h)?
                        && selection::pid(h)
                            .and_then(super::Process::open)
                            .is_ok_and(|p| p.matches(&o.app) || p.matches(super::HOST))
                        && selection::match_window(h, &o.app, &self.client.automation, end)?
                            .is_some()
                    {
                        return Err("ambiguous launched windows");
                    }
                }
                self.launch.handoff = window::foreground_identity().ok() == Some(id)
                    && self
                        .launch
                        .image
                        .as_ref()
                        .is_some_and(|path| crate::win::service::same_name(path, &target.path))
            }
            self.remember(&o.app, &pin)?;
            row.events_inserted += self.request_front(&pin)?;
        }
        if window::foreground_identity().ok() != Some(id) {
            return Ok(Progress::Background);
        }
        if selection::validate_window(&pin).is_err() {
            return Ok(Progress::Pending(None));
        }
        // SAFETY: Force a real provider read on the newly acquired root.
        if unsafe { pin.root.CurrentControlType() }.is_err() {
            return Ok(Progress::Pending(None));
        }
        self.checkpoint()?;
        if window::foreground_identity().ok() != Some(id) {
            return Ok(Progress::Background);
        }
        self.remember(&o.app, &pin)?;
        let info = row.opening.as_ref().ok_or("missing open report")?;
        let target = pin.content.as_ref().unwrap_or(&pin.frame);
        if super::policy::new_window(
            info.opened,
            self.launch.before.contains(&pin.hwnd),
            info.launched_pid == Some(target.pid),
            self.launch.handoff,
        ) && self.pinned(&o.app).is_some_and(|r| r.hwnd == pin.hwnd)
        {
            self.opened(pin);
        }
        Ok(Progress::Ready(selection::describe(id.0, 1)))
    }
}

#[cfg(test)]
mod caching {
    use super::*;
    #[test]
    fn reuse_refresh_on_miss_and_invalidate_on_failure() {
        let mut cache = Cache::default();
        let mut info = Opening::default();
        let mut open = Open {
            app: "a.exe".into(),
            start_name: None,
            page: None,
            timeout: 1,
        };
        let entry = |name: &str| policy::Entry {
            name: name.into(),
            path: format!(r"C:\Apps\{name}"),
            package: None,
            directory: None,
            arguments: false,
        };
        assert_eq!(
            cache
                .select(&open, &mut info, false, || Ok(vec![entry("a.exe")]))
                .unwrap()
                .name,
            "a.exe"
        );
        assert!(
            cache
                .select(&open, &mut info, false, || panic!("unexpected reload"))
                .is_ok()
        );
        let loaded = cache.attempted.unwrap();
        assert!(!cache.due(loaded + Duration::from_secs(599)));
        assert!(cache.due(loaded + Duration::from_secs(600)));
        open.app = "b.exe".into();
        assert_eq!(
            cache
                .select(&open, &mut info, false, || Ok(vec![entry("b.exe")]))
                .unwrap()
                .name,
            "b.exe"
        );
        assert!(cache.refresh(|| Err("inspection failed")).is_err());
        assert!(cache.entries.is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_failures_include_system_message_and_numeric_code() {
        for error in [
            ERROR_ELEVATION_REQUIRED,
            ERROR_ACCESS_DENIED,
            ERROR_ACCESS_DISABLED_BY_POLICY,
            ERROR_FILE_NOT_FOUND,
        ] {
            let mut info = Opening::default();
            let _: &str = failure(&mut info, error.into());
            let message = info.error.unwrap();
            assert!(message.contains(&format!("code {},", error.0)));
            assert!(!message.starts_with(" ("));
            assert!(!info.opened);
        }
    }
}
