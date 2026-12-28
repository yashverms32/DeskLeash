//! Windows that can show saved passwords. They are never read, photographed or
//! driven, even when a plan or command names them and they are already open.
use super::plan::sensitive;
use crate::input::{Check, private_title};
use windows::Win32::{
    Foundation::{ERROR_SUCCESS, GetLastError, HWND, SetLastError},
    UI::WindowsAndMessaging::GetWindowTextW,
};

pub(super) const PRIVATE: &str = "password manager window, never read or used";

/// Catches password manager pages and popups inside a browser, whose process
/// gives no hint. Only the answer leaves this function, never the title.
pub(super) fn titled(h: HWND) -> bool {
    let mut buf = vec![0; 32768];
    // SAFETY: The binding supplies the exact writable length. A failed or
    // truncated caption counts as private.
    unsafe {
        SetLastError(ERROR_SUCCESS);
        let n = GetWindowTextW(h, &mut buf) as usize;
        (n == 0 && GetLastError() != ERROR_SUCCESS)
            || n + 1 == buf.len()
            || private_title(&String::from_utf16_lossy(&buf[..n]))
    }
}

pub(super) fn check(h: HWND, path: &str) -> Check<()> {
    if sensitive(path) || titled(h) {
        return Err(PRIVATE);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn titles_and_programs_that_hold_passwords_are_private() {
        for title in ["Bitwarden", "Vaults | BITWARDEN Web Vault - Chrome"] {
            assert!(private_title(title), "{title}");
        }
        for title in [
            "1Password - Google Chrome",
            "LastPass Vault - Brave",
            "Google Password Manager",
            "Passwords and 2 more pages - Personal - Microsoft Edge",
            "Passwords \u{2014} Mozilla Firefox",
            "Enpass",
        ] {
            assert!(private_title(title), "{title}");
        }
        for title in [
            "Untitled - Notepad",
            "Change your password - Contoso - Google Chrome",
            "Passwords and accounts - Help",
            "openPassword.rs - Code",
        ] {
            assert!(!private_title(title), "{title}");
        }
        // No such file exists, so only the name can decide.
        assert!(sensitive(r"C:\missing\Bitwarden.exe"));
        assert!(sensitive(r"C:\missing\KeePassXC.exe"));
        assert!(sensitive(r"C:\missing\Enpass.exe"));
        assert!(sensitive(r"C:\missing\iCloudPasswords.exe"));
        assert!(!sensitive(r"C:\missing\Notepad.exe"));
        assert!(sensitive(r"C:\missing\DeskLeash-Panel.exe"));
    }
}
