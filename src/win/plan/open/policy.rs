use crate::{
    input::{self, Check},
    plan::{Open, Opening},
};
use std::path::Path;
use windows::{Win32::Storage::FileSystem::*, core::HSTRING};

pub(super) const BLOCKED: &str = "blocked executable or original filename";
pub(super) const MISSING: &str = "no matching Start menu app";
fn base(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or_default()
}
fn stem(path: &str) -> String {
    let name = base(path).trim().to_lowercase();
    let name = name.strip_suffix(".mui").unwrap_or(&name);
    name.strip_suffix(".exe")
        .unwrap_or(name)
        .replace([' ', '-', '_', '.'], "")
}
fn manager(path: &str) -> bool {
    let n = stem(path);
    [
        "deskleashpanel",
        "bitwarden",
        "1password",
        "onepassword",
        "keepass",
        "lastpass",
        "dashlane",
        "nordpass",
        "protonpass",
        "enpass",
        "roboform",
        "keeperpassword",
        "icloudpasswords",
    ]
    .iter()
    .any(|p| n.contains(p))
}

fn blocked(path: &str) -> bool {
    let n = stem(path);
    manager(path)
        || matches!(
            n.as_str(),
            "cmd"
                | "command"
                | "cmd32"
                | "cmd64"
                | "cmdproxy"
                | "windowspowershell"
                | "wslconfig"
                | "nu"
                | "elvish"
                | "ksh"
                | "csh"
                | "tcsh"
                | "msys2"
                | "ucrt64"
                | "mingw64"
                | "mingw32"
                | "cygwin"
                | "weztermgui"
                | "rio"
                | "contour"
                | "ghostty"
                | "terminus"
                | "ttermpro"
                | "securecrt"
                | "mobaxterm"
                | "wtpreview"
                | "cpl"
                | "devmgmt"
                | "diskmgmt"
                | "dcomcnfg"
                | "odbcconf"
                | "msiexec32"
                | "regasm"
                | "regsvcs"
                | "regini"
                | "regedt"
                | "netplwiz"
                | "optionalfeatures"
                | "systempropertiesadvanced"
                | "systempropertiesprotection"
                | "systempropertiesremote"
                | "computerdefaults"
                | "winrs"
                | "mstsc"
                | "msra"
                | "msdtc"
                | "pnputil"
                | "bdehdcfg"
                | "managebde"
                | "netcfg"
                | "netstat"
                | "wusa"
                | "winrm"
                | "fsutil"
                | "icacls"
                | "takeown"
                | "diskcleanup"
                | "cleanmgr"
                | "rstrui"
                | "msconsole"
                | "hh"
                | "forfiles"
                | "pcalua"
                | "scriptrunner"
                | "jjs"
                | "jconsole"
                | "pythonlauncher"
                | "node64"
                | "node32"
                | "nodejs64"
                | "jython"
                | "wt"
                | "windowsconsolehost"
                | "console"
                | "terminal"
                | "wslhost"
                | "bash"
                | "sh"
                | "zsh"
                | "fish"
                | "dash"
                | "gitbash"
                | "gitcmd"
                | "mintty"
                | "putty"
                | "wezterm"
                | "alacritty"
                | "hyper"
                | "kitty"
                | "tabby"
                | "cmder"
                | "conemu"
                | "conemu64"
                | "ssh"
                | "telnet"
                | "wscript"
                | "cscript"
                | "mshta"
                | "rundll32"
                | "regsvr32"
                | "regedit"
                | "reg"
                | "regedt32"
                | "mmc"
                | "taskschd"
                | "schtasks"
                | "services"
                | "msconfig"
                | "gpedit"
                | "secpol"
                | "taskmgr"
                | "control"
                | "msiexec"
                | "installutil"
                | "runas"
                | "explorer"
                | "applicationframehost"
                | "systemsettings"
                | "eventvwr"
                | "compmgmt"
                | "diskpart"
                | "dism"
                | "sc"
                | "net"
                | "net1"
                | "bcdedit"
                | "wmic"
                | "certutil"
                | "msbuild"
                | "odbcad32"
                | "resmon"
                | "perfmon"
                | "winget"
                | "sudo"
                | "netsh"
                | "msinfo32"
                | "msdt"
                | "taskkill"
                | "shutdown"
                | "py"
                | "pyw"
                | "node"
                | "nodejs"
                | "java"
                | "javaw"
                | "jshell"
                | "deno"
                | "bun"
                | "php"
                | "lua"
                | "dotnet"
                | "csi"
                | "irb"
                | "wish"
                | "tclsh"
                | "rscript"
                | "julia"
        )
        || [
            "powershell",
            "pwsh",
            "windowsterminal",
            "windowspowershell",
            "gitbash",
            "powershellise",
            "conemu",
            "mintty",
            "cygwin",
            "msys2",
            "msys64",
            "archwsl",
            "almalinux",
            "manjaro",
            "wlinux",
            "openconsole",
            "conhost",
            "wsl",
            "ubuntu",
            "debian",
            "kali",
            "opensuse",
            "sles",
            "fedora",
            "archlinux",
            "alpine",
            "oraclelinux",
            "pengwin",
            "suse",
            "rockylinux",
            "python",
            "pypy",
            "ruby",
            "perl",
            "autoit",
            "autohotkey",
            "busybox",
            "nushell",
        ]
        .iter()
        .any(|p| n.starts_with(p))
}

// VerQueryValue returns pointers into a caller-owned version buffer.
// Validate both the byte range and alignment before constructing slices.
fn query<'a>(data: &'a [u32], key: &str, unit: usize) -> Option<&'a [u16]> {
    let mut ptr = std::ptr::null_mut();
    let mut n = 0;
    // SAFETY: data is the complete version resource returned by Windows.
    unsafe {
        if !VerQueryValueW(data.as_ptr().cast(), &HSTRING::from(key), &mut ptr, &mut n).as_bool() {
            return None;
        }
        let offset = ptr.addr().checked_sub(data.as_ptr().addr())?;
        let bytes = (n as usize).checked_mul(unit)?;
        if !ptr.cast::<u16>().is_aligned() || offset.checked_add(bytes)? > size_of_val(data) {
            return None;
        }
        Some(std::slice::from_raw_parts(ptr.cast::<u16>(), bytes / 2))
    }
}

fn originals(path: &str) -> Check<Vec<String>> {
    let path = HSTRING::from(path);
    // SAFETY: The allocation is DWORD-aligned and at least size bytes long.
    let data = unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return Ok(Vec::new());
        }
        if size > 16 * 1024 * 1024 {
            return Err("oversized version resource");
        }
        let mut data = vec![0u32; size.div_ceil(4) as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast())
            .map_err(|_| "cannot read executable version")?;
        data
    };
    let mut names = Vec::new();
    let translations = query(&data, r"\VarFileInfo\Translation", 1).unwrap_or_default();
    let common = [[0x409, 1200], [0x409, 1252], [0, 1200]];
    for pair in translations.as_chunks::<2>().0.iter().chain(&common) {
        let key = format!(
            r"\StringFileInfo\{:04x}{:04x}\OriginalFilename",
            pair[0], pair[1]
        );
        if let Some(value) = query(&data, &key, 2) {
            let name = String::from_utf16(value).map_err(|_| "invalid version resource")?;
            names.push(name.trim_end_matches('\0').to_string());
        }
    }
    Ok(names)
}

pub(in crate::win) fn sensitive(path: &str) -> bool {
    manager(path) || originals(path).map_or(true, |names| names.iter().any(|name| manager(name)))
}

/// The only blocked programs the user can approve. Shortcuts with arguments,
/// administrator rights and script files stay refused either way.
fn shell(path: &str) -> bool {
    matches!(
        stem(path).as_str(),
        "cmd" | "powershell" | "pwsh" | "pwshdll" | "windowsterminal"
    )
}

pub(super) fn check(path: &str, approved: bool) -> Check<()> {
    allowed(path, &originals(path)?, approved)
}
pub(super) fn allowed(path: &str, originals: &[String], approved: bool) -> Check<()> {
    let refused = |p: &str| blocked(p) && !(approved && shell(p));
    if !path.to_ascii_lowercase().ends_with(".exe")
        || refused(path)
        || originals.iter().any(|p| refused(p))
    {
        return Err(BLOCKED);
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub(super) struct Entry {
    pub name: String,
    pub path: String,
    pub package: Option<String>,
    pub directory: Option<String>,
    pub arguments: bool,
}

pub(super) fn choose(
    o: &Open,
    entries: Vec<Entry>,
    info: &mut Opening,
    approved: bool,
) -> Check<Entry> {
    allowed(&o.app, &[], approved)?;
    let mut plain: Vec<Entry> = Vec::new();
    let mut args = false;
    for e in entries {
        // An execution alias is not an inspected app image. Resolve
        // its packaged sibling by manifest instead of following the stub.
        if e.package.is_none()
            && Path::new(&e.path)
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|p| p.eq_ignore_ascii_case("WindowsApps"))
        {
            continue;
        }
        if base(&e.path).to_lowercase() != o.app.to_lowercase()
            || !Path::new(&e.path).is_absolute()
            || o.start_name
                .as_ref()
                .is_some_and(|name| name.to_lowercase() != e.name.to_lowercase())
        {
            continue;
        }
        // There is no safe general-purpose parser for another program's
        // command line. Never dispatch any argument-bearing shortcut.
        if e.arguments {
            args = true;
            continue;
        }
        if plain.iter().any(|p| {
            p.path.eq_ignore_ascii_case(&e.path)
                && p.package == e.package
                && p.directory == e.directory
        }) {
            continue;
        }
        plain.push(e)
    }
    match plain.len() {
        0 if args => Err("Start shortcut arguments refused"),
        0 => Err(MISSING),
        1 => plain.pop().ok_or(MISSING),
        _ => {
            info.start_names = plain.iter().map(|e| input::clean(&e.name)).collect();
            Err("ambiguous Start entries; specify start_name")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn link(name: &str, path: &str) -> Entry {
        Entry {
            name: name.into(),
            path: path.into(),
            directory: None,
            package: None,
            arguments: false,
        }
    }
    fn open(app: &str) -> Open {
        Open {
            app: app.into(),
            start_name: None,
            page: None,
            timeout: 0,
        }
    }

    #[test]
    fn real_and_renamed_targets_are_checked() {
        for n in [
            "cmd",
            "PowerShell",
            "pwsh",
            "powershell_ise",
            "wt",
            "WindowsTerminal",
            "OpenConsole",
            "conhost",
            "wsl",
            "bash",
            "Ubuntu2204",
            "debian",
            "git-bash",
            "mintty",
            "wscript",
            "cscript",
            "mshta",
            "rundll32",
            "regsvr32",
            "regedit",
            "mmc",
            "taskschd",
            "services",
            "msconfig",
            "gpedit",
            "secpol",
            "Taskmgr",
            "control",
            "python",
            "pythonw",
            "py",
            "node",
            "ruby",
            "perl",
            "java",
            "javaw",
            "msiexec",
            "installutil",
            "Bitwarden",
            "1Password",
            "KeePass",
            "KeePassXC",
            "LastPass",
            "Dashlane",
            "NordPass",
            "Proton Pass",
        ] {
            let path = format!(r"C:\Tools\{n}.EXE");
            assert_eq!(allowed(&path, &[], false), Err(BLOCKED), "{n}");
            assert_eq!(allowed("safe.exe", &[path], false), Err(BLOCKED), "{n}");
        }
        assert_eq!(allowed("test.cmd", &[], true), Err(BLOCKED));
        assert!(allowed("CalculatorApp.exe", &[], false).is_ok());
    }

    #[test]
    fn approval_opens_plain_shells_only() {
        for (path, original) in [
            (r"C:\Windows\System32\cmd.exe", "Cmd.Exe.MUI"),
            (r"C:\W\powershell.exe", "PowerShell.EXE.MUI"),
            (r"C:\P\pwsh.exe", "pwsh.dll"),
            (r"C:\T\WindowsTerminal.exe", "WindowsTerminal.exe"),
        ] {
            let original = [original.to_string()];
            assert!(allowed(path, &original, true).is_ok(), "{path}");
            assert_eq!(allowed(path, &original, false), Err(BLOCKED), "{path}");
        }
        for name in ["regedit", "wscript", "powershell_ise", "bash", "Bitwarden"] {
            let path = format!(r"C:\Tools\{name}.exe");
            assert_eq!(allowed(&path, &[], true), Err(BLOCKED), "{name}");
            assert_eq!(allowed("cmd.exe", &[path], true), Err(BLOCKED), "{name}");
        }
        assert_eq!(allowed("run.bat", &[], true), Err(BLOCKED));
    }

    #[test]
    fn shell_alias_uses_manifest_image_and_exact_name() {
        let mut info = Opening::default();
        let mut packaged = link(
            "Notepad",
            r"C:\Program Files\WindowsApps\pkg\Notepad\Notepad.exe",
        );
        packaged.package = Some("Family!App".into());
        let mut o = open("notepad.exe");
        let stub = link(
            "Notepad",
            r"C:\Users\Example\AppData\Local\Microsoft\WindowsApps\notepad.exe",
        );
        let selected = choose(&o, vec![stub, packaged.clone()], &mut info, false).unwrap();
        assert_eq!(selected.package, packaged.package);
        let alias = link("Plain Editor", r"C:\Windows\notepad.exe");
        assert!(
            choose(
                &o,
                vec![link("Notepad", r"C:\Files\notes.txt")],
                &mut info,
                false
            )
            .is_err()
        );
        assert!(info.start_names.is_empty());
        assert!(
            choose(
                &o,
                vec![alias.clone(), packaged.clone(), packaged.clone()],
                &mut info,
                false
            )
            .is_err()
        );
        assert_eq!(info.start_names, ["Plain Editor", "Notepad"]);
        o.start_name = Some("NOTEPAD".into());
        let selected = choose(&o, vec![alias, packaged.clone()], &mut info, false).unwrap();
        assert_eq!(selected.package, packaged.package);
        o.start_name = Some("Note".into());
        assert_eq!(
            choose(&o, vec![packaged], &mut info, false).unwrap_err(),
            MISSING
        );
    }

    #[test]
    fn plain_shortcut_wins_and_arguments_never_execute() {
        let mut info = Opening::default();
        let plain = link("Chrome", r"C:\Chrome\chrome.exe");
        let web = Entry {
            arguments: true,
            name: "App".into(),
            ..plain.clone()
        };
        let o = open("chrome.exe");
        let choice = choose(&o, vec![web.clone(), plain], &mut info, false).unwrap();
        assert_eq!(choice.name, "Chrome");
        assert!(choose(&o, vec![web], &mut info, false).is_err());
        assert_eq!(
            choose(&o, vec![link("Chrome", r"C:\cmd.exe")], &mut info, false).unwrap_err(),
            MISSING
        );
    }
}
