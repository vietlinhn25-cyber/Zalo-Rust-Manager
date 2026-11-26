//! Portable-mode support: keep all state next to the executable.
//!
//! ## Why
//!
//! On a machine protected by Deep Freeze (or any setup that reverts the system
//! drive on reboot), the default config location
//! `%LOCALAPPDATA%\Zalo-Rust\config.json` lives on `C:` and is **wiped on every
//! reboot** — the user's accounts, storage root and managed version are lost,
//! while the persistent drive keeps everything else. The same is true of the
//! executable itself when it is installed on `C:`.
//!
//! Portable mode fixes the config half: when a marker file exists next to the
//! executable, the config (and logs) live *there* instead, so as long as the
//! application folder is on the persistent drive the settings survive.
//!
//! ## Rules
//!
//! * Detection is a plain file check — no deletion, no move, no junction.
//! * "Move to portable" **copies** the existing config next to the executable and
//!   creates the marker; the original on `C:` is left untouched.
//! * Nothing here ever removes a file.
//!
//! ## Warning text
//!
//! [`system_drive_warning`] explains, in Vietnamese, that under Deep Freeze both
//! the executable and the active config are lost on reboot when they sit on the
//! system drive, and that the executable must be kept on the persistent drive.

use std::path::{Path, PathBuf};

/// Marker file that enables portable mode.
pub const PORTABLE_MARKER: &str = "zalo-rust.portable";

/// The directory that holds the running executable, if it can be determined.
pub fn exe_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.parent().map(|p| p.to_path_buf())
}

/// `true` when the portable marker sits next to the executable.
pub fn is_portable() -> bool {
    exe_dir()
        .map(|d| d.join(PORTABLE_MARKER).is_file())
        .unwrap_or(false)
}

/// The portable config directory: the executable's own folder.
pub fn portable_dir() -> Option<PathBuf> {
    exe_dir()
}

/// `true` when `letter` is the same drive letter as the Windows system drive.
///
/// The system drive is taken from `%SystemDrive%` (normally `C:`); when that is
/// missing, `C:` is assumed. The comparison is on the drive letter only, so
/// `C:\anything` matches and `D:\...` does not.
pub fn is_on_system_drive(path: &Path) -> bool {
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
    let sys_letter = system.trim_end_matches(['\\', '/']).to_ascii_uppercase();
    match path.components().next() {
        Some(std::path::Component::Prefix(prefix)) => {
            // `Prefix::Disk(b'C')` for `C:\...`; UNC paths have no drive letter.
            match prefix.kind() {
                std::path::Prefix::Disk(letter) => {
                    let letter = (letter as char).to_ascii_uppercase();
                    format!("{letter}:") == sys_letter
                }
                std::path::Prefix::VerbatimDisk(letter) => {
                    let letter = (letter as char).to_ascii_uppercase();
                    format!("{letter}:") == sys_letter
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// The warning to display when the executable or the active config sits on the
/// system drive. `None` when neither does (nothing to warn about).
///
/// `config_path` is the *active* config file. The text is deliberately explicit
/// about Deep Freeze: it is the whole reason this module exists.
pub fn system_drive_warning(exe: Option<&Path>, config_path: Option<&Path>) -> Option<String> {
    let exe_on_system = exe.map(is_on_system_drive).unwrap_or(false);
    let config_on_system = config_path.map(is_on_system_drive).unwrap_or(false);
    if !exe_on_system && !config_on_system {
        return None;
    }

    let mut lines: Vec<String> = Vec::new();
    if exe_on_system {
        lines.push(
            "Ứng dụng Zalo-Rust đang nằm trên ổ đĩa hệ thống (thường là C:).".to_string(),
        );
    }
    if config_on_system {
        lines.push(
            "Cấu hình đang lưu trên ổ đĩa hệ thống (thường là C:).".to_string(),
        );
    }
    lines.push(
        "Nếu máy đang bật Deep Freeze (đóng băng ổ C:), cả hai sẽ BỊ MẤT sau mỗi lần khởi động \
         lại máy. Hãy đặt ứng dụng trên ổ đĩa lưu trữ (ví dụ D:) và dùng nút \
         “Chuyển cấu hình sang cạnh ứng dụng” để cấu hình không bị mất."
            .to_string(),
    );
    Some(lines.join("\n"))
}

/// Copies the current config file next to the executable and writes the marker.
///
/// Returns the destination path on success. The original config is **copied, not
/// moved**, so nothing is lost even if the user changes their mind. Container
/// directories are created as needed; no file is ever deleted.
pub fn enable_portable(src_config: &Path) -> Result<PathBuf, String> {
    let dir = exe_dir().ok_or_else(|| "Không xác định được thư mục của ứng dụng.".to_string())?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Không tạo được thư mục ứng dụng: {e}"))?;

    let dest = dir.join("config.json");
    if src_config.is_file() {
        std::fs::copy(src_config, &dest)
            .map_err(|e| format!("Không sao chép được cấu hình: {e}"))?;
    } else {
        // Nothing to copy yet: create an empty {} so the marker is meaningful.
        std::fs::write(&dest, b"{}\n")
            .map_err(|e| format!("Không tạo được cấu hình mới: {e}"))?;
    }

    let marker = dir.join(PORTABLE_MARKER);
    std::fs::write(&marker, b"portable\n")
        .map_err(|e| format!("Không tạo được tệp đánh dấu portable: {e}"))?;

    Ok(dest)
}

/// Whether to offer portable mode once, unprompted.
///
/// The condition is deliberately narrow (spec item 5): the executable is on a
/// **non-system** drive and portable mode is **not** active yet. In that exact
/// situation — the user has already done the hard part by putting the app on the
/// persistent drive — offering to keep the config beside it prevents the very
/// data loss Deep Freeze causes.
///
/// This never moves or copies anything; it only decides whether the UI may show
/// the offer. The user still has to accept.
pub fn should_offer_portable(exe: Option<&Path>) -> bool {
    if is_portable() {
        return false;
    }
    match exe {
        Some(p) => !is_on_system_drive(p),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_drive_detection_matches_the_system_letter_only() {
        // Whatever the system drive is, a path on it must be flagged and a path
        // on a different letter must not.
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        let sys_letter = system.trim_end_matches('\\').to_ascii_uppercase();
        let sys_path = PathBuf::from(format!("{sys_letter}\\Some\\Folder"));
        assert!(is_on_system_drive(&sys_path));

        // A different drive letter is never the system drive.
        let other = if sys_letter == "D:" { "E:" } else { "D:" };
        let other_path = PathBuf::from(format!("{other}\\Data"));
        assert!(!is_on_system_drive(&other_path));
    }

    #[test]
    fn warning_is_absent_when_nothing_is_on_the_system_drive() {
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        let on_d = system.trim_end_matches('\\').eq_ignore_ascii_case("D:");
        let other = if on_d {
            PathBuf::from(r"E:\App\zalo-manager.exe")
        } else {
            PathBuf::from(r"D:\App\zalo-manager.exe")
        };
        assert!(system_drive_warning(Some(&other), Some(&other)).is_none());
    }

    #[test]
    fn warning_mentions_deep_freeze_and_the_persistent_drive() {
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        let on_sys = PathBuf::from(format!("{}\\App", system.trim_end_matches('\\')));
        let text = system_drive_warning(Some(&on_sys), Some(&on_sys)).expect("a warning");
        assert!(text.contains("Deep Freeze"));
        assert!(text.contains("BỊ MẤT"));
        assert!(text.contains("D:"));
    }

    #[test]
    fn marker_name_is_stable() {
        // Documented in the README; pinned so the docs and code cannot drift.
        assert_eq!(PORTABLE_MARKER, "zalo-rust.portable");
    }

    #[test]
    fn portable_offer_requires_a_non_system_drive() {
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        // The executable on the system drive → no offer.
        let on_sys = PathBuf::from(format!("{}\\App\\z.exe", system.trim_end_matches('\\')));
        assert!(!should_offer_portable(Some(&on_sys)));
        // No executable → no offer.
        assert!(!should_offer_portable(None));
        // On a different drive and portable not active → offer (unless a stray
        // marker happens to sit next to this test binary, which is not the case
        // in a normal `cargo test` run on a build drive).
        let other = if system.trim_end_matches('\\').eq_ignore_ascii_case("D:") {
            PathBuf::from(r"E:\App\z.exe")
        } else {
            PathBuf::from(r"D:\App\z.exe")
        };
        assert_eq!(should_offer_portable(Some(&other)), !is_portable());
    }
}
