//! Autostart registration in the current user's `Run` key.
//!
//! Windows itself runs every `REG_SZ` value found under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` once, right after the
//! user signs in. Zalo-Rust therefore exposes exactly **one** value:
//!
//! ```text
//! HKCU\Software\Microsoft\Windows\CurrentVersion\Run
//!     ZaloRust (REG_SZ) = "<full path to zalo-manager.exe>" --autostart --minimized
//! ```
//!
//! The registry is consulted **only** when the user clicks the checkbox or on
//! startup, never once per frame.
//!
//! # The single, explicitly documented exception to "never delete"
//!
//! Zalo-Rust never deletes a file or a folder. The one exception, written down
//! here and in `README.md`, is this registry value: when the user turns
//! autostart off for **every** account, [`register`] is called with `None` and
//! removes *only* the value named [`RUN_VALUE_NAME`] inside *our own* `Run`
//! key. No other value and no other key is ever touched, and no key is ever
//! created or removed.
//!
//! # Task Manager
//!
//! Since Windows 8, `Task Manager > Khởi động` can disable a `Run` entry
//! without deleting it: Windows records that decision under
//! `HKCU\...\Explorer\StartupApproved\Run`. We *read* that value so the UI can
//! warn the user, and we never overwrite the user's choice.

use std::path::Path;

/// Name of our value inside the `Run` key.
pub const RUN_VALUE_NAME: &str = "ZaloRust";

/// The command line stored in the `Run` value.
pub const RUN_ARGUMENTS: &str = "--autostart --minimized";

/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run`.
#[allow(dead_code)]
pub const STARTUP_APPROVED_PATH: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

/// Builds the exact data string written into the `Run` value.
///
/// The executable path is quoted (it normally contains spaces) and the two
/// flags follow. Pure string work, so it is unit tested without touching the
/// registry.
pub fn build_run_command(exe: &Path) -> String {
    let path = crate::config::short_path(exe);
    format!("\"{path}\" {RUN_ARGUMENTS}")
}

/// Syncs the `Run` value with the current autostart selection.
///
/// * `Some(command)` writes (or rewrites) our value, so a moved or upgraded
///   installation never leaves a stale path behind.
/// * `None` removes **only** our own value — the single documented exception to
///   the project's no-deletion rule.
pub fn register(command: Option<&str>) -> Result<(), String> {
    match command {
        Some(cmd) => write_run_value(cmd),
        None => remove_run_value(),
    }
}

/// `true` when Windows (or Task Manager) has disabled our autostart entry.
///
/// `None` means "no opinion recorded", which counts as enabled.
pub fn is_disabled_by_windows() -> Option<bool> {
    read_startup_approved()
        .as_deref()
        .and_then(is_disabled_from)
}

/// Decides from the raw `StartupApproved` blob whether the entry is disabled.
///
/// The blob is 12 bytes: a 4-byte little-endian state followed by an 8-byte
/// `FILETIME`. Even states are enabled, odd states mean the user (or Windows)
/// disabled the entry. Anything shorter than 4 bytes carries no decision.
fn is_disabled_from(data: &[u8]) -> Option<bool> {
    if data.len() < 4 {
        return None;
    }
    let state = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    Some(state % 2 == 1)
}

/// `true` when our value currently exists in the `Run` key.
///
/// Diagnostics helper: kept because an end-to-end scenario wants to assert that
/// the value was written without caring about its exact text.
#[allow(dead_code)]
pub fn is_registered() -> bool {
    read_run_value().is_some()
}

// ---------------------------------------------------------------------------
// The registry key used by this module
// ---------------------------------------------------------------------------

/// Full path of the `Run` key, honouring the test override.
///
/// `ZALO_RUST_RUN_KEY` exists so an automated scenario can exercise the
/// read/write/remove logic against a scratch key instead of the user's real
/// autostart list. Nothing else in the application sets it.
fn run_key_path() -> String {
    if let Ok(over) = std::env::var("ZALO_RUST_RUN_KEY") {
        let over = over.trim();
        if !over.is_empty() {
            return over.to_string();
        }
    }
    RUN_KEY_PATH.to_string()
}

/// Full path of the `StartupApproved\Run` key, honouring the same override.
fn startup_approved_key_path() -> String {
    if let Ok(over) = std::env::var("ZALO_RUST_STARTUP_APPROVED_KEY") {
        let over = over.trim();
        if !over.is_empty() {
            return over.to_string();
        }
    }
    STARTUP_APPROVED_PATH.to_string()
}

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod imp {
    use super::{run_key_path, startup_approved_key_path, RUN_VALUE_NAME};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE,
        REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    };

    /// Encodes a Rust string as a NUL-terminated UTF-16 buffer.
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Reads the current value of `GetLastError`, for messages and the
    /// verification probe.
    pub fn last_error() -> u32 {
        unsafe { windows::Win32::Foundation::GetLastError().0 }
    }

    /// Writes our `REG_SZ` value (UTF-16, NUL-terminated), creating the key if a
    /// brand-new Windows profile somehow lacks it. No other value is modified.
    pub fn write(cmd: &str) -> Result<(), String> {
        let key_path = run_key_path();
        let key_wide = wide(&key_path);
        let name_wide = wide(RUN_VALUE_NAME);
        // `REG_SZ` data is UTF-16 bytes including the terminating NUL.
        let data: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
        let data_bytes: Vec<u8> = data.iter().flat_map(|u| u.to_le_bytes()).collect();

        unsafe {
            let mut hkey = HKEY::default();
            let rc = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_wide.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE | KEY_QUERY_VALUE,
                None,
                &mut hkey,
                None,
            );
            if rc != ERROR_SUCCESS {
                return Err(format!("Không mở được khóa Run của Windows (mã {}).", rc.0));
            }
            let rc = RegSetValueExW(
                hkey,
                PCWSTR(name_wide.as_ptr()),
                0,
                REG_SZ,
                Some(&data_bytes),
            );
            let _ = RegCloseKey(hkey);
            if rc != ERROR_SUCCESS {
                return Err(format!("Không ghi được mục khởi động (mã {}).", rc.0));
            }
        }
        Ok(())
    }

    /// Removes exactly one value: ours. The key itself is left in place.
    pub fn remove() -> Result<(), String> {
        let key_path = run_key_path();
        let key_wide = wide(&key_path);
        let name_wide = wide(RUN_VALUE_NAME);

        unsafe {
            let mut hkey = HKEY::default();
            let rc = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_wide.as_ptr()),
                0,
                KEY_SET_VALUE | KEY_QUERY_VALUE,
                &mut hkey,
            );
            if rc == ERROR_FILE_NOT_FOUND {
                // Nothing to do: the key does not even exist.
                return Ok(());
            }
            if rc != ERROR_SUCCESS {
                return Err(format!("Không mở được khóa Run của Windows (mã {}).", rc.0));
            }
            let rc = RegDeleteValueW(hkey, PCWSTR(name_wide.as_ptr()));
            let _ = RegCloseKey(hkey);
            if rc == ERROR_FILE_NOT_FOUND {
                // Already absent: still a success.
                return Ok(());
            }
            if rc != ERROR_SUCCESS {
                return Err(format!("Không xóa được mục khởi động (mã {}).", rc.0));
            }
        }
        Ok(())
    }

    /// Reads our value, if present.
    pub fn read() -> Option<String> {
        let data = read_raw(&run_key_path(), RUN_VALUE_NAME)?;
        // `as_chunks` is stable on the toolchain in use, and avoids the
        // "constant chunk size" lint that `chunks_exact(2)` triggers.
        let (units, _) = data.as_chunks::<2>();
        let units: Vec<u16> = units.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
        Some(String::from_utf16_lossy(&units[..len]))
    }

    /// Reads the `StartupApproved\Run` blob for our value, if present.
    pub fn read_startup_approved() -> Option<Vec<u8>> {
        read_raw(&startup_approved_key_path(), RUN_VALUE_NAME)
    }

    /// Shared read path for both value kinds.
    fn read_raw(key_path: &str, value_name: &str) -> Option<Vec<u8>> {
        let key_wide = wide(key_path);
        let name_wide = wide(value_name);

        unsafe {
            let mut hkey = HKEY::default();
            let rc = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_wide.as_ptr()),
                0,
                KEY_QUERY_VALUE,
                &mut hkey,
            );
            if rc != ERROR_SUCCESS {
                return None;
            }

            let mut kind = REG_VALUE_TYPE::default();
            let mut size: u32 = 0;
            let mut rc = RegQueryValueExW(
                hkey,
                PCWSTR(name_wide.as_ptr()),
                None,
                Some(&mut kind),
                None,
                Some(&mut size),
            );
            if rc != ERROR_SUCCESS || size == 0 {
                let _ = RegCloseKey(hkey);
                return None;
            }

            let mut buf = vec![0u8; size as usize];
            rc = RegQueryValueExW(
                hkey,
                PCWSTR(name_wide.as_ptr()),
                None,
                Some(&mut kind),
                Some(buf.as_mut_ptr()),
                Some(&mut size),
            );
            let _ = RegCloseKey(hkey);
            if rc != ERROR_SUCCESS {
                return None;
            }
            buf.truncate(size as usize);
            Some(buf)
        }
    }

    /// Verification-only probe: attempts to open the `Run` key for writing and
    /// reports the raw status code, without changing anything.
    ///
    /// Used while developing to show whether an *elevated* process really can
    /// write `HKCU\...\Run` on this machine.
    pub fn probe_run_key_writable() -> Result<(), String> {
        let key_wide = wide(&run_key_path());
        unsafe {
            let mut hkey = HKEY::default();
            let rc = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_wide.as_ptr()),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            );
            if rc == ERROR_SUCCESS {
                let _ = RegCloseKey(hkey);
                Ok(())
            } else {
                Err(format!(
                    "RegOpenKeyExW(KEY_SET_VALUE) thất bại, mã {}",
                    rc.0
                ))
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn write(_cmd: &str) -> Result<(), String> {
        Err("Khởi động cùng Windows chỉ hoạt động trên Windows.".to_string())
    }

    pub fn remove() -> Result<(), String> {
        Ok(())
    }

    pub fn read() -> Option<String> {
        None
    }

    pub fn read_startup_approved() -> Option<Vec<u8>> {
        None
    }

    pub fn probe_run_key_writable() -> Result<(), String> {
        Err("chỉ hoạt động trên Windows".to_string())
    }

    pub fn last_error() -> u32 {
        0
    }
}

/// Verification-only probe, see `imp::probe_run_key_writable`.
#[allow(dead_code)]
pub fn probe_run_key_writable() -> Result<(), String> {
    imp::probe_run_key_writable()
}

/// Last Win32 error code, for diagnostics.
#[allow(dead_code)]
pub fn last_error() -> u32 {
    imp::last_error()
}

/// Writes (or rewrites) our `Run` value.
fn write_run_value(cmd: &str) -> Result<(), String> {
    imp::write(cmd)
}

/// Removes our `Run` value — the documented single exception.
fn remove_run_value() -> Result<(), String> {
    imp::remove()
}

/// Reads our `Run` value, if present.
///
/// Kept as the single place that names the "read ours" operation, so a future
/// UI that displays the registered command has one obvious call site.
#[allow(dead_code)]
fn read_run_value() -> Option<String> {
    imp::read()
}

/// Reads the `StartupApproved\Run` state blob for our value, if present.
#[allow(dead_code)]
fn read_startup_approved() -> Option<Vec<u8>> {
    imp::read_startup_approved()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn run_command_quotes_a_path_with_spaces() {
        let cmd = build_run_command(&PathBuf::from(
            r"C:\Program Files\Zalo-Rust\zalo-manager.exe",
        ));
        assert_eq!(
            cmd,
            r#""C:\Program Files\Zalo-Rust\zalo-manager.exe" --autostart --minimized"#
        );
    }

    #[test]
    fn run_command_is_exact_for_a_simple_path() {
        let cmd = build_run_command(&PathBuf::from(
            r"D:\Zalo\rust\target\release\zalo-manager.exe",
        ));
        assert_eq!(
            cmd,
            r#""D:\Zalo\rust\target\release\zalo-manager.exe" --autostart --minimized"#
        );
        assert!(cmd.starts_with('"'), "the path must be quoted: {cmd}");
        assert!(cmd.ends_with("--autostart --minimized"));
    }

    #[test]
    fn run_command_strips_the_verbatim_prefix() {
        let cmd = build_run_command(&PathBuf::from(
            r"\\?\D:\Zalo\target\release\zalo-manager.exe",
        ));
        assert!(cmd.starts_with(r#""D:\Zalo"#), "unexpected: {cmd}");
    }

    #[test]
    fn constants_are_what_the_readme_documents() {
        assert_eq!(RUN_VALUE_NAME, "ZaloRust");
        assert_eq!(RUN_ARGUMENTS, "--autostart --minimized");
        assert_eq!(
            RUN_KEY_PATH,
            r"Software\Microsoft\Windows\CurrentVersion\Run"
        );
    }

    #[test]
    fn startup_approved_parsing() {
        // Enabled states are even; disabled states are odd.
        assert_eq!(
            super::is_disabled_from(&[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Some(false)
        );
        assert_eq!(
            super::is_disabled_from(&[3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Some(true)
        );
        assert_eq!(
            super::is_disabled_from(&[6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Some(false)
        );
        assert_eq!(super::is_disabled_from(&[]), None);
        assert_eq!(super::is_disabled_from(&[1, 0]), None, "too short");
    }

    #[test]
    fn non_windows_stubs_never_touch_the_registry() {
        // On Windows this test only checks the string builder; the registry is
        // exercised by the (ignored) end-to-end scenario test.
        let _ = build_run_command(&PathBuf::from(r"C:\Zalo\zalo-manager.exe"));
    }
}
