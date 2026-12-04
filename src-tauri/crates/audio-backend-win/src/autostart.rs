//! Windows Current-User startup registration (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).

use std::path::Path;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};
use windows_core::{HSTRING, PCWSTR};

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_VALUE_NAME: &str = "Lunamix";

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an open registry key handle owned exclusively by this guard.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

/// Formats the quoted `Run` registry command line launching `exe_path` silently to the tray.
#[must_use]
pub fn format_run_command(exe_path: &Path) -> String {
    format!("\"{}\" --minimized", exe_path.display())
}

/// Returns `true` when Lunamix is registered under `HKCU\...\Run`.
#[must_use]
pub fn is_autostart_enabled() -> bool {
    let subkey = HSTRING::from(RUN_SUBKEY);
    let value_name = HSTRING::from(APP_VALUE_NAME);
    let mut hkey = HKEY::default();

    // SAFETY: `HKEY_CURRENT_USER` is a valid predefined root key and `subkey` is NUL-terminated UTF-16.
    let open_err = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_READ,
            &mut hkey,
        )
    };
    if open_err != ERROR_SUCCESS {
        return false;
    }
    let _guard = RegKeyGuard(hkey);

    // SAFETY: Queries value existence/size on the open registry key.
    let query_err = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            None,
            None,
            None,
        )
    };
    query_err == ERROR_SUCCESS
}

/// Enables or disables Windows login auto-start for the current executable (`--minimized`).
pub fn set_autostart_enabled(enabled: bool) -> Result<bool, String> {
    let subkey = HSTRING::from(RUN_SUBKEY);
    let value_name = HSTRING::from(APP_VALUE_NAME);
    let mut hkey = HKEY::default();

    // SAFETY: `HKEY_CURRENT_USER` is writable without elevation under the current user's Run key.
    let open_err = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if open_err != ERROR_SUCCESS {
        return Err(format!("RegOpenKeyExW failed with code {}", open_err.0));
    }
    let _guard = RegKeyGuard(hkey);

    if enabled {
        let exe_path = std::env::current_exe()
            .map_err(|e| format!("failed to resolve current executable path: {e}"))?;
        let command = format_run_command(&exe_path);
        let mut utf16_bytes = Vec::with_capacity((command.len() + 1) * 2);
        for unit in command.encode_utf16().chain(std::iter::once(0_u16)) {
            utf16_bytes.extend_from_slice(&unit.to_le_bytes());
        }

        // SAFETY: `hkey` is open with `KEY_SET_VALUE`, and `utf16_bytes` is a NUL-terminated UTF-16LE `REG_SZ` buffer.
        let set_err = unsafe {
            RegSetValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                None,
                REG_SZ,
                Some(&utf16_bytes),
            )
        };
        if set_err != ERROR_SUCCESS {
            return Err(format!("RegSetValueExW failed with code {}", set_err.0));
        }
        Ok(true)
    } else {
        // SAFETY: `hkey` is open with `KEY_SET_VALUE` and `value_name` is NUL-terminated UTF-16.
        let del_err = unsafe { RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr())) };
        if del_err == ERROR_SUCCESS || del_err == ERROR_FILE_NOT_FOUND {
            Ok(false)
        } else {
            Err(format!("RegDeleteValueW failed with code {}", del_err.0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn format_run_command_quotes_path_and_adds_minimized_flag() {
        let path = PathBuf::from(r"C:\Program Files\Lunamix\lunamix.exe");
        assert_eq!(
            format_run_command(&path),
            "\"C:\\Program Files\\Lunamix\\lunamix.exe\" --minimized"
        );
    }
}
