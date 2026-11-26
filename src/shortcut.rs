//! Desktop shortcut (`.lnk`) creation for one account.
//!
//! Double-clicking the created shortcut starts the manager — or hands the
//! request to an already-running manager — with `--launch <name>`, so exactly
//! that one account opens.
//!
//! ## Safety
//!
//! * The target is always [`std::env::current_exe`]: no absolute path is ever
//!   hard-coded, so a moved installation keeps working.
//! * Creating a shortcut overwrites an existing file of the same name. That is
//!   an overwrite of a file **this module** wrote, never a deletion.
//! * Nothing else on disk is created, moved or removed.
//!
//! ## Windows specifics
//!
//! COM is initialised on the calling thread (`CoInitializeEx`) and torn down
//! again (`CoUninitialize`), because the shortcut calls are `STA`-friendly
//! shell calls. The Desktop folder is resolved with
//! `SHGetKnownFolderPath(FOLDERID_Desktop)` and never rebuilt from
//! `%USERPROFILE%`: on OneDrive-redirected or localized systems that path is
//! simply wrong.

use std::path::{Path, PathBuf};

/// Longest file name stem we will build before `.lnk`, in UTF-16 units.
/// Explorer and the shell are happy with far more, but a bounded name keeps the
/// shortcut readable and avoids `MAX_PATH` surprises with long aliases.
const MAX_STEM_UTF16: usize = 96;

/// Maximum character count for the alias part before we truncate it.
const MAX_ALIAS_CHARS: usize = 48;

/// The display-name prefix used for shortcut file names.
const SHORTCUT_PREFIX: &str = "Zalo - ";

/// Result of a successful shortcut creation, for the toast and the tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedShortcut {
    /// Full path of the written `.lnk` file.
    pub path: PathBuf,
    /// Absolute path of the manager executable stored inside the `.lnk`.
    pub target: String,
    /// Arguments stored inside the `.lnk` (always `--launch <name>`).
    pub arguments: String,
    /// `true` when the executable lives in a `target\` build tree.
    pub is_dev_build: bool,
}

/// Builds the file name (without directory) for an account's shortcut.
///
/// The alias is preferred over the raw account name, because that is what the
/// user recognises. Vietnamese characters are preserved — the `.lnk` is written
/// through the UTF-16 API — but characters Windows forbids in a file name are
/// replaced, reserved device names are escaped, trailing dots/spaces are
/// trimmed, and an all-invalid result falls back to the (always safe) account
/// name.
pub fn shortcut_file_name(alias: Option<&str>, account_name: &str) -> String {
    // 1. Try the alias, bounded so a huge alias cannot produce a giant name.
    let alias_source: String = alias
        .unwrap_or("")
        .trim()
        .chars()
        .take(MAX_ALIAS_CHARS)
        .collect();

    let mut stem = sanitize_file_stem(&alias_source);

    // 2. Fall back to the account name (`[a-zA-Z0-9_-]{1,40}`, always legal).
    if stem.is_empty() {
        stem = sanitize_file_stem(account_name);
    }
    if stem.is_empty() {
        stem = "TaiKhoan".to_string();
    }

    // 3. Assemble `Zalo - <stem>.lnk` and trim the *whole* stem again, because
    //    the prefix itself could push us over a boundary.
    let full = format!("{SHORTCUT_PREFIX}{stem}");
    let trimmed = truncate_utf16(&full, MAX_STEM_UTF16);
    let trimmed = trimmed.trim_end_matches(['.', ' ']).to_string();
    let trimmed = if trimmed.is_empty() {
        "Zalo-Rust".to_string()
    } else {
        trimmed
    };

    format!("{trimmed}.lnk")
}

/// Removes every character Windows forbids in a file name and trims the
/// trailing dots/spaces that Win32 silently strips. Reserved device names are
/// escaped by appending an underscore.
fn sanitize_file_stem(input: &str) -> String {
    // `<>:"/\|?*` plus every control character (U+0000..=U+001F) is illegal.
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let illegal =
            ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
        out.push(if illegal { '_' } else { ch });
    }

    let mut cleaned = out.trim().to_string();
    // A name that merely reduces to dots (`"..."`) is not a valid file name.
    cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();

    if cleaned.is_empty() {
        return String::new();
    }
    if is_reserved_device_name(&cleaned) {
        cleaned.push('_');
    }
    cleaned
}

/// `true` for `CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9` — with or
/// without an extension, case-insensitively.
fn is_reserved_device_name(name: &str) -> bool {
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let upper = name.trim().to_ascii_uppercase();
    let base = upper.split('.').next().unwrap_or("");
    RESERVED.contains(&base)
}

/// Truncates to at most `max` UTF-16 units without splitting a character.
fn truncate_utf16(s: &str, max: usize) -> String {
    let mut used = 0usize;
    let mut out = String::new();
    for ch in s.chars() {
        let w = ch.len_utf16();
        if used + w > max {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}

/// The command-line arguments stored inside the shortcut.
///
/// Always `--launch <name>`; the name is validated before it is ever printed
/// here, so it can contain no space or quote.
pub fn shortcut_arguments(account_name: &str) -> String {
    format!("--launch {account_name}")
}

/// The `.lnk` description shown in the shortcut's tooltip and Properties.
pub fn shortcut_description(display_name: &str) -> String {
    format!("Mở Zalo: {display_name}")
}

/// Creates (or overwrites) the Desktop shortcut for one account and then reads
/// it back to prove it is correct.
#[cfg(windows)]
pub fn create_desktop_shortcut(
    account_name: &str,
    alias: Option<&str>,
) -> Result<CreatedShortcut, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Không xác định được đường dẫn Zalo-Rust: {e}"))?;
    let display = match alias {
        Some(a) if !a.trim().is_empty() => a.trim().to_string(),
        _ => account_name.to_string(),
    };

    let desktop = desktop_dir()?;
    let name = shortcut_file_name(alias, account_name);
    let link_path = desktop.join(&name);

    let target = crate::config::short_path(&exe);
    let arguments = shortcut_arguments(account_name);
    let description = shortcut_description(&display);
    let working_dir = exe
        .parent()
        .map(crate::config::short_path)
        .unwrap_or_else(|| crate::config::short_path(&exe));

    write_shortcut(&link_path, &exe, &arguments, &description, &working_dir)?;

    // Read the file back and verify what really landed on disk.
    let (got_target, got_args) = read_shortcut(&link_path)?;
    if !paths_equal(&got_target, &target) || got_args.trim() != arguments {
        return Err(format!(
            "Shortcut tạo ra không đúng (đích: {got_target}, tham số: {got_args})."
        ));
    }

    Ok(CreatedShortcut {
        path: link_path,
        target: got_target,
        arguments: got_args,
        is_dev_build: is_dev_build_path(&exe),
    })
}

/// Non-Windows stub so the crate keeps compiling (and so the UI logic can be
/// exercised) on other platforms. Shortcuts are a Windows-only concept.
#[cfg(not(windows))]
pub fn create_desktop_shortcut(
    _account_name: &str,
    _alias: Option<&str>,
) -> Result<CreatedShortcut, String> {
    Err("Tạo shortcut chỉ hoạt động trên Windows.".to_string())
}

/// `true` when the executable sits inside a Cargo build directory, which means
/// the shortcut points at a development build rather than an installed app.
pub fn is_dev_build_path(exe: &Path) -> bool {
    exe.components().any(|c| {
        c.as_os_str()
            .to_str()
            .map(|s| s.eq_ignore_ascii_case("target"))
            .unwrap_or(false)
    })
}

/// Compares two paths the way Windows does: separators and case are ignored.
fn paths_equal(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.replace('/', "\\").to_lowercase();
    norm(a).trim_end_matches('\\') == norm(b).trim_end_matches('\\')
}

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

/// Resolves the real Desktop folder through the shell known-folder API.
#[cfg(windows)]
pub fn desktop_dir() -> Result<PathBuf, String> {
    // Test/dev override: lets an automated scenario write into a scratch folder
    // instead of the user's real Desktop. Only ever set by our own tooling.
    if let Ok(dir) = std::env::var("ZALO_RUST_DESKTOP_DIR") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return Ok(PathBuf::from(dir));
        }
    }

    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        // 3-argument form: the out-pointer is the *return value* in windows-rs
        // 0.58, not an `out` parameter.
        let raw = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("Không tìm được thư mục Desktop: {e}"))?;
        let path = raw.to_string().map_err(|e| {
            CoTaskMemFree(Some(raw.0 as *const core::ffi::c_void));
            format!("Đường dẫn Desktop không đọc được: {e}")
        })?;
        CoTaskMemFree(Some(raw.0 as *const core::ffi::c_void));

        if path.is_empty() {
            return Err("Thư mục Desktop rỗng.".to_string());
        }
        Ok(PathBuf::from(path))
    }
}

/// A COM apartment guard: `CoInitializeEx` on creation, `CoUninitialize` on drop.
#[cfg(windows)]
pub struct ComApartment {
    /// Whether *this* guard actually initialised COM on the thread.
    owned: bool,
}

#[cfg(windows)]
impl ComApartment {
    /// Enters an STA.
    ///
    /// A `RPC_E_CHANGED_MODE` failure means the thread already lives in another
    /// apartment (eframe/winit do exactly that). Shell shortcut objects can be
    /// created from either apartment, so that specific code is treated as
    /// success and COM is then left alone — calling `CoUninitialize` for an
    /// apartment we did not create would corrupt the thread's COM state.
    pub fn enter() -> Result<Self, String> {
        use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        unsafe {
            // `CoInitializeEx` returns a bare `HRESULT` in windows-rs 0.58, so it
            // is checked explicitly rather than with `?`.
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if hr.is_ok() {
                Ok(Self { owned: true })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self { owned: false })
            } else {
                Err(format!("Không khởi tạo được COM: {hr:?}"))
            }
        }
    }
}

#[cfg(windows)]
impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.owned {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// Writes the `.lnk` itself: `IShellLinkW` + `IPersistFile::Save`.
#[cfg(windows)]
fn write_shortcut(
    link_path: &Path,
    exe: &Path,
    arguments: &str,
    description: &str,
    working_dir: &str,
) -> Result<(), String> {
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    let _com = ComApartment::enter()?;

    let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };

    let link_wide = to_wide(&crate::config::short_path(link_path));
    let exe_wide = to_wide(&crate::config::short_path(exe));
    let args_wide = to_wide(arguments);
    let desc_wide = to_wide(description);
    let dir_wide = to_wide(working_dir);

    unsafe {
        let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("Không tạo được đối tượng shortcut: {e}"))?;

        shell_link
            .SetPath(PCWSTR(exe_wide.as_ptr()))
            .map_err(|e| format!("Không đặt được đường dẫn Zalo-Rust: {e}"))?;
        shell_link
            .SetArguments(PCWSTR(args_wide.as_ptr()))
            .map_err(|e| format!("Không đặt được tham số shortcut: {e}"))?;
        shell_link
            .SetDescription(PCWSTR(desc_wide.as_ptr()))
            .map_err(|e| format!("Không đặt được mô tả shortcut: {e}"))?;
        shell_link
            .SetWorkingDirectory(PCWSTR(dir_wide.as_ptr()))
            .map_err(|e| format!("Không đặt được thư mục làm việc của shortcut: {e}"))?;
        // Icon index 0 of the manager executable itself: the procedural Zalo
        // tile embedded at build time.
        shell_link
            .SetIconLocation(PCWSTR(exe_wide.as_ptr()), 0)
            .map_err(|e| format!("Không đặt được biểu tượng shortcut: {e}"))?;

        let persist: IPersistFile = shell_link
            .cast()
            .map_err(|e| format!("Shortcut không hỗ trợ IPersistFile: {e}"))?;
        persist
            .Save(PCWSTR(link_wide.as_ptr()), true)
            .map_err(|e| format!("Không ghi được file shortcut: {e}"))?;
    }
    Ok(())
}

/// Reads a `.lnk` back: `IPersistFile::Load`, `GetPath`, `GetArguments`.
#[cfg(windows)]
fn read_shortcut(link_path: &Path) -> Result<(String, String), String> {
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};

    let _com = ComApartment::enter()?;

    let link_wide: Vec<u16> = crate::config::short_path(link_path)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("Không tạo được đối tượng shortcut: {e}"))?;
        let persist: IPersistFile = shell_link
            .cast()
            .map_err(|e| format!("Shortcut không hỗ trợ IPersistFile: {e}"))?;
        persist
            .Load(PCWSTR(link_wide.as_ptr()), STGM_READ)
            .map_err(|e| format!("Không đọc lại được shortcut: {e}"))?;

        let mut path_buf = [0u16; 1024];
        shell_link
            .GetPath(&mut path_buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
            .map_err(|e| format!("Không đọc được đường dẫn trong shortcut: {e}"))?;
        let target = wide_until_nul(&path_buf);

        let mut args_buf = [0u16; 1024];
        shell_link
            .GetArguments(&mut args_buf)
            .map_err(|e| format!("Không đọc được tham số trong shortcut: {e}"))?;
        let args = wide_until_nul(&args_buf);

        Ok((target, args))
    }
}

/// Decodes a NUL-terminated UTF-16 buffer.
#[cfg(windows)]
fn wide_until_nul(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_is_preferred_and_vietnamese_is_kept() {
        assert_eq!(
            shortcut_file_name(Some("Công việc"), "acc_work"),
            "Zalo - Công việc.lnk"
        );
    }

    #[test]
    fn illegal_characters_are_replaced() {
        assert_eq!(
            shortcut_file_name(Some(r#"a<b>c:d"e/f\g|h?i*j"#), "acc"),
            "Zalo - a_b_c_d_e_f_g_h_i_j.lnk"
        );
    }

    #[test]
    fn control_characters_are_replaced() {
        assert_eq!(
            shortcut_file_name(Some("a\u{1}b\tc"), "acc"),
            "Zalo - a_b_c.lnk".replace("  ", " ")
        );
    }

    #[test]
    fn reserved_device_names_are_escaped() {
        assert_eq!(shortcut_file_name(Some("CON"), "acc"), "Zalo - CON_.lnk");
        assert_eq!(shortcut_file_name(Some("lpt1"), "acc"), "Zalo - lpt1_.lnk");
        assert_eq!(
            shortcut_file_name(Some("NUL.txt"), "acc"),
            "Zalo - NUL.txt_.lnk"
        );
    }

    #[test]
    fn trailing_dots_and_spaces_are_trimmed() {
        assert_eq!(
            shortcut_file_name(Some("  Công việc...  "), "acc"),
            "Zalo - Công việc.lnk"
        );
    }

    #[test]
    fn empty_or_all_illegal_alias_falls_back_to_account_name() {
        assert_eq!(shortcut_file_name(None, "acc_work"), "Zalo - acc_work.lnk");
        assert_eq!(
            shortcut_file_name(Some("   "), "acc_work"),
            "Zalo - acc_work.lnk"
        );
        assert_eq!(
            shortcut_file_name(Some("..."), "acc_work"),
            "Zalo - acc_work.lnk"
        );
    }

    #[test]
    fn an_alias_made_only_of_illegal_characters_becomes_underscores() {
        // Every forbidden character is *replaced*, not dropped, so an alias such
        // as `\/:*?"<>|` still yields a short, legal, non-colliding file name
        // rather than falling back to the account name. The result is a valid
        // `.lnk` stem, which is all Windows requires.
        // The alias `\/:*?"<>|` is nine characters, all of them forbidden, so the
        // result is exactly nine underscores.
        assert_eq!(
            shortcut_file_name(Some(r#"\/:*?"<>|"#), "acc_work"),
            "Zalo - _________.lnk"
        );
    }

    #[test]
    fn long_names_are_capped() {
        let long = "A".repeat(400);
        let name = shortcut_file_name(Some(&long), "acc");
        assert!(name.ends_with(".lnk"));
        let stem_units = name.trim_end_matches(".lnk").encode_utf16().count();
        assert!(stem_units <= MAX_STEM_UTF16, "stem too long: {stem_units}");
    }

    #[test]
    fn arguments_and_description_are_exact() {
        assert_eq!(shortcut_arguments("acc_work"), "--launch acc_work");
        assert_eq!(shortcut_description("Công việc"), "Mở Zalo: Công việc");
    }

    #[test]
    fn dev_build_detection() {
        assert!(is_dev_build_path(Path::new(
            r"D:\proj\target\release\zalo-manager.exe"
        )));
        assert!(is_dev_build_path(Path::new(
            r"D:\proj\TARGET\debug\zalo-manager.exe"
        )));
        assert!(!is_dev_build_path(Path::new(
            r"C:\Program Files\Zalo-Rust\zalo-manager.exe"
        )));
    }

    #[test]
    fn path_comparison_ignores_case_and_separators() {
        assert!(paths_equal(r"C:\A\b.exe", r"c:/a/B.EXE"));
        assert!(paths_equal(r"C:\A\", r"c:\a"));
        assert!(!paths_equal(r"C:\A\b.exe", r"C:\A\c.exe"));
    }
}
