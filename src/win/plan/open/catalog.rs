use super::policy::Entry;
use crate::input::Check;
use std::{
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows::{
    Win32::{
        Foundation::*,
        Storage::Packaging::Appx::*,
        System::Com::*,
        UI::Shell::{PropertiesSystem::PSGetPropertyKeyFromName, *},
    },
    core::{HSTRING, Interface, PWSTR, w},
};

const SHELL: &str = "cannot enumerate Start menu AppsFolder";

fn string(result: windows::core::Result<PWSTR>) -> Option<String> {
    let ptr = result.ok()?;
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Only COM task-allocated output strings enter this helper.
    unsafe {
        let value = ptr.to_string().ok();
        CoTaskMemFree(Some(ptr.0.cast()));
        value.filter(|s| !s.is_empty())
    }
}
fn property(item: &IShellItem2, key: &str) -> Option<String> {
    let mut id = PROPERTYKEY::default();
    // SAFETY: A canonical property name and a live shell item.
    unsafe {
        PSGetPropertyKeyFromName(&HSTRING::from(key), &mut id).ok()?;
        string(item.GetString(&id))
    }
}

// Resolve the exact application within a package. The execution alias in
// WindowsApps can be a reparse point, not the binary we need to inspect.
fn manifest(factory: &IAppxFactory, folder: &Path, id: &str) -> Option<String> {
    let path = folder.join("AppxManifest.xml");
    // SAFETY: Read-only stream. All interfaces stay on the client's COM thread.
    unsafe {
        let stream = SHCreateStreamOnFileEx(
            &HSTRING::from(path.as_os_str()),
            STGM_SHARE_DENY_NONE.0,
            0,
            false,
            None,
        )
        .ok()?;
        let apps = factory
            .CreateManifestReader(&stream)
            .ok()?
            .GetApplications()
            .ok()?;
        while apps.GetHasCurrent().ok()?.as_bool() {
            let app = apps.GetCurrent().ok()?;
            if string(app.GetAppUserModelId()).is_some_and(|v| v.eq_ignore_ascii_case(id)) {
                let relative = string(app.GetStringValue(w!("Executable")))?;
                if Path::new(&relative)
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
                {
                    return folder.join(relative).to_str().map(str::to_owned);
                }
                return None;
            }
            let _ = apps.MoveNext().ok()?;
        }
    }
    None
}

fn factory() -> Option<IAppxFactory> {
    // SAFETY: The factory lives only inside the worker COM apartment.
    unsafe { CoCreateInstance(&AppxFactory, None, CLSCTX_INPROC_SERVER) }.ok()
}
pub(super) fn package(id: &str) -> Option<String> {
    resolve_package(&factory()?, id)
}
fn resolve_package(factory: &IAppxFactory, id: &str) -> Option<String> {
    let family = HSTRING::from(id.split_once('!')?.0);
    let (mut count, mut length) = (0, 0);
    // SAFETY: Size query first. The returned pointers borrow the second
    // buffer, which isn't resized or released during this loop.
    unsafe {
        if GetPackagesByPackageFamily(&family, &mut count, None, &mut length, None)
            != ERROR_INSUFFICIENT_BUFFER
            || count > 256
            || length > 65536
        {
            return None;
        }
        let mut buf = vec![0u16; length as usize];
        let mut names = vec![PWSTR::null(); count as usize];
        GetPackagesByPackageFamily(
            &family,
            &mut count,
            Some(names.as_mut_ptr()),
            &mut length,
            Some(PWSTR(buf.as_mut_ptr())),
        )
        .ok()
        .ok()?;
        for name in names.into_iter().take(count as usize) {
            let mut path = vec![0; 32768];
            let mut n = path.len() as u32;
            if GetPackagePathByFullName(name, &mut n, Some(PWSTR(path.as_mut_ptr()))).is_ok()
                && let Some(target) = manifest(factory, Path::new(&terminated(&path)?), id)
            {
                return Some(target);
            }
        }
    }
    None
}

fn terminated(buf: &[u16]) -> Option<String> {
    String::from_utf16(&buf[..buf.iter().position(|v| *v == 0)?]).ok()
}

/// Chrome and Edge put a note in their own shortcuts that says where the
/// shortcut is. It changes nothing in what opens, and it is never passed on.
/// Every other argument still counts.
fn real_arguments(args: &str) -> bool {
    !matches!(args.trim(), "" | "--source-shortcut-location=start-menu")
}

fn shortcut(link: &IShellLinkW, name: &str) -> Option<Entry> {
    let mut buf = vec![0u16; 32768];
    // SAFETY: All shell getters receive the full writable buffer. Do not
    // call Resolve, which can display UI or run installer repair.
    unsafe {
        link.GetPath(&mut buf, null_mut(), 0).ok()?;
        let path = terminated(&buf)?;
        buf.fill(0);
        link.GetArguments(&mut buf).ok()?;
        let arguments = terminated(&buf).is_none_or(|args| real_arguments(&args));
        buf.fill(0);
        link.GetWorkingDirectory(&mut buf).ok()?;
        let directory = terminated(&buf)?;
        Some(Entry {
            name: name.into(),
            path,
            arguments,
            package: None,
            directory: (!directory.is_empty()).then_some(directory),
        })
    }
}

// Some AppsFolder providers expose only the parsing path. Recover the
// working directory from an actual Start shortcut, never from plan data.
fn links(check: &impl Fn() -> Check<()>) -> Check<Vec<Entry>> {
    let mut dirs = Vec::new();
    for id in [FOLDERID_Programs, FOLDERID_CommonPrograms] {
        // SAFETY: Query existing known folders without creating them.
        if let Some(folder) = string(unsafe { SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None) }) {
            dirs.push(PathBuf::from(folder))
        }
    }
    let mut entries = Vec::new();
    while let Some(dir) = dirs.pop() {
        check()?;
        let Ok(files) = dir.read_dir() else { continue };
        for file in files.flatten() {
            check()?;
            let path = file.path();
            let Ok(kind) = file.file_type() else { continue };
            if kind.is_dir() {
                dirs.push(path);
                continue;
            }
            if !kind.is_file()
                || !path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("lnk"))
            {
                continue;
            }
            // SAFETY: Load the link as data only. No shell execution.
            unsafe {
                let link: IShellLinkW =
                    CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|_| SHELL)?;
                let persist: IPersistFile = link.cast().map_err(|_| SHELL)?;
                if persist
                    .Load(&HSTRING::from(path.as_os_str()), STGM_READ)
                    .is_ok()
                    && let Some(entry) = shortcut(
                        &link,
                        &path.file_stem().unwrap_or_default().to_string_lossy(),
                    )
                {
                    entries.push(entry)
                }
            }
        }
    }
    Ok(entries)
}

pub(super) fn entries(check: impl Fn() -> Check<()>) -> Check<Vec<Entry>> {
    let mut result = Vec::new();
    let mut fallback = None;
    // One activation per catalogue, even on machines with many packages.
    let manifests = factory();
    // SAFETY: AppsFolder enumeration is synchronous and read-only. The
    // iterator fills a bounded batch of owned interfaces per call.
    unsafe {
        let folder: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None).map_err(|_| SHELL)?;
        let iter: IEnumShellItems = folder
            .BindToHandler(None, &BHID_EnumItems)
            .map_err(|_| SHELL)?;
        loop {
            check()?;
            let mut items: [Option<IShellItem>; 32] = Default::default();
            let mut fetched = 0;
            iter.Next(&mut items, Some(&mut fetched))
                .map_err(|_| SHELL)?;
            if fetched == 0 {
                break;
            }
            for item in items.into_iter().take(fetched as usize) {
                check()?;
                let item: IShellItem2 = item.ok_or(SHELL)?.cast().map_err(|_| SHELL)?;
                let Some(name) = string(item.GetDisplayName(SIGDN_NORMALDISPLAY)) else {
                    continue;
                };
                let id = property(&item, "System.AppUserModel.ID")
                    .or_else(|| string(item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING)));
                if let Some(id) = id.filter(|s| s.contains('!')) {
                    if let Some(path) = manifests.as_ref().and_then(|f| resolve_package(f, &id)) {
                        result.push(Entry {
                            name,
                            path,
                            package: Some(id),
                            directory: None,
                            arguments: false,
                        })
                    }
                    continue;
                }
                let executable = |path: &str| path.to_ascii_lowercase().ends_with(".exe");
                if let Ok(link) = item.BindToHandler::<_, IShellLinkW>(None, &BHID_SFUIObject)
                    && let Some(e) = shortcut(&link, &name)
                    && executable(&e.path)
                {
                    result.push(Entry {
                        arguments: e.arguments
                            || property(&item, "System.Link.Arguments")
                                .is_some_and(|args| real_arguments(&args)),
                        ..e
                    });
                    continue;
                }
                let Some(path) =
                    property(&item, "System.Link.TargetParsingPath").filter(|p| executable(p))
                else {
                    continue;
                };
                if fallback.is_none() {
                    fallback = Some(links(&check)?)
                }
                for link in fallback
                    .iter()
                    .flatten()
                    .filter(|e| e.path.eq_ignore_ascii_case(&path))
                {
                    if link.name.to_lowercase() == name.to_lowercase() {
                        result.push(Entry {
                            name: name.clone(),
                            arguments: link.arguments
                                || property(&item, "System.Link.Arguments")
                                    .is_some_and(|args| real_arguments(&args)),
                            ..link.clone()
                        });
                    }
                }
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::real_arguments;

    #[test]
    fn only_the_browser_location_note_is_ignored() {
        assert!(!real_arguments(""));
        assert!(!real_arguments("--source-shortcut-location=start-menu"));
        for args in [
            "--source-shortcut-location=start-menu --app-id=x",
            "--source-shortcut-location=start-menu https://a.example",
            "--source-shortcut-location=other",
            "--profile-directory=Default",
        ] {
            assert!(real_arguments(args), "{args}");
        }
    }
}
