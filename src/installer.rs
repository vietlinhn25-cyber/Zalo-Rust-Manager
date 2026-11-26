//! Running the official Zalo NSIS installer into a chosen folder.
//!
//! ## What Step 0 proved
//!
//! * `ZaloSetup-x64-<version>.exe /S /D=<dir>` installs the **whole** app into
//!   `<dir>` (the real Electron binary ends up at `<dir>\Zalo-<version>\Zalo.exe`).
//! * The installer manifest is `asInvoker`, so **no elevation and no UAC** are
//!   needed; a normal user token is enough.
//! * `/D=` must be the **last** argument and **unquoted**, even when the path
//!   contains spaces (NSIS parses the remainder of the command line literally).
//!   That is why the argument is passed through `CommandExt::raw_arg`.
//! * Redirecting `TEMP`/`TMP`/`LOCALAPPDATA`/`APPDATA`/`USERPROFILE` into a
//!   scratch folder keeps the installer's incidental writes off `C:`. The
//!   exported Zalo payload honours `/D=`.
//!
//! ## Safety
//!
//! * Nothing is ever deleted. The scratch folder is left behind and reported.
//! * Only a Zalo process the installer started itself (a tracked root PID) is
//!   ever stopped, and only via its process tree.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What running the installer produced.
#[derive(Debug, Clone)]
pub struct InstallReport {
    /// The installer's exit code.
    pub exit_code: i32,
    /// The scratch folder the installer environment was redirected into.
    pub scratch: PathBuf,
    /// Best-effort size, in bytes, of the scratch folder afterwards.
    pub scratch_bytes: u64,
    /// Root PIDs the installer left behind (usually empty; a silent install does
    /// not auto-launch Zalo).
    pub leftover_pids: Vec<u32>,
}

/// Errors from the installer run, all with a Vietnamese reason.
#[derive(Debug)]
pub enum InstallError {
    /// The installer could not be started at all.
    Spawn(String),
    /// The installer reported a non-zero exit code.
    ExitCode(i32),
    /// The expected `Zalo-<version>\Zalo.exe` did not appear afterwards.
    MissingPayload { expected: String },
    /// The exe appeared but the Electron runtime files were not all written, so
    /// the app could never open a window. This is the Step 0 failure mode, caught
    /// at install time instead of at launch time.
    IncompletePayload { missing: Vec<String> },
    /// The installer's manifest demanded elevation (CreateProcess error 740).
    NeedsElevation,
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InstallError::Spawn(m) => write!(f, "Không chạy được bộ cài Zalo: {m}"),
            InstallError::ExitCode(c) => {
                write!(f, "Bộ cài Zalo kết thúc với mã lỗi {c}.")
            }
            InstallError::MissingPayload { expected } => {
                write!(f, "Bộ cài không tạo ra tệp mong đợi ({expected}).")
            }
            InstallError::IncompletePayload { missing } => write!(
                f,
                "Bộ cài thiếu {} tệp runtime của Electron ({}). Bản Zalo này sẽ không mở được cửa sổ; \
                 hãy thử cài lại hoặc dùng bộ cài đầy đủ.",
                missing.len(),
                missing.join(", ")
            ),
            InstallError::NeedsElevation => write!(
                f,
                "Bộ cài yêu cầu quyền quản trị (UAC). Hãy chạy lại và chấp nhận hộp thoại UAC."
            ),
        }
    }
}

impl std::error::Error for InstallError {}

/// Builds the installer command with the documented argument order.
///
/// The command is:
/// `ZaloSetup-...exe /S /D=<dir>` where `/D=` is passed raw (unquoted) and last.
/// The environment is redirected into `scratch` so the installer's incidental
/// writes land there instead of on the system drive.
pub fn build_install_command(installer: &Path, target_dir: &Path, scratch: &Path) -> Command {
    let mut cmd = Command::new(installer);
    cmd.arg("/S");

    // `/D=` is passed as a single raw argument, unquoted, and LAST. NSIS takes
    // everything after `/D=` literally, spaces included.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.raw_arg(format!("/D={}", target_dir.display()));
    }
    #[cfg(not(windows))]
    {
        // Non-Windows never runs this; kept so the module still compiles.
        cmd.arg(format!("/D={}", target_dir.display()));
    }

    // Redirect every per-user location the installer might touch.
    cmd.env("TEMP", scratch);
    cmd.env("TMP", scratch);
    let local = scratch.join("LocalAppData");
    let roaming = scratch.join("Roaming");
    let profile = scratch.join("UserProfile");
    cmd.env("LOCALAPPDATA", &local);
    cmd.env("APPDATA", &roaming);
    cmd.env("USERPROFILE", &profile);

    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::null());

    cmd
}

/// Runs the installer into `target_dir`, using `scratch` for its redirected
/// environment, then verifies the payload exists.
///
/// `expected_inner` is the relative path that must exist afterwards, e.g.
/// `Zalo-26.11.20\Zalo.exe`. Returns an [`InstallReport`] on success.
#[cfg(windows)]
pub fn run_installer(
    installer: &Path,
    target_dir: &Path,
    scratch: &Path,
    expected_inner: &str,
) -> Result<InstallReport, InstallError> {
    std::fs::create_dir_all(scratch)
        .map_err(|e| InstallError::Spawn(format!("không tạo được thư mục tạm: {e}")))?;
    std::fs::create_dir_all(target_dir)
        .map_err(|e| InstallError::Spawn(format!("không tạo được thư mục cài đặt: {e}")))?;

    let before = crate::win32::process_snapshot();
    let before_zalo: std::collections::HashSet<u32> = before
        .iter()
        .filter(|p| p.exe_name.eq_ignore_ascii_case("Zalo.exe"))
        .map(|p| p.pid)
        .collect();

    let mut cmd = build_install_command(installer, target_dir, scratch);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            // CreateProcess error 740 (ERROR_ELEVATION_REQUIRED) means the
            // manifest asked for elevation. The real installer does not, but a
            // future one might.
            const ERROR_ELEVATION_REQUIRED: i32 = 740;
            if e.raw_os_error() == Some(ERROR_ELEVATION_REQUIRED) {
                return Err(InstallError::NeedsElevation);
            }
            return Err(InstallError::Spawn(e.to_string()));
        }
    };

    let status = child
        .wait()
        .map_err(|e| InstallError::Spawn(format!("không chờ được bộ cài: {e}")))?;
    let exit_code = status.code().unwrap_or(-1);

    // Detect any Zalo process the installer left running (it normally launches
    // none in silent mode; if it did, we only ever touch the new ones).
    let after = crate::win32::process_snapshot();
    let leftover_pids: Vec<u32> = after
        .iter()
        .filter(|p| p.exe_name.eq_ignore_ascii_case("Zalo.exe") && !before_zalo.contains(&p.pid))
        .map(|p| p.pid)
        .collect();

    if exit_code != 0 {
        return Err(InstallError::ExitCode(exit_code));
    }

    let expected = target_dir.join(expected_inner);
    if !expected.is_file() {
        return Err(InstallError::MissingPayload {
            expected: expected.display().to_string(),
        });
    }

    // The exe alone is not enough: a partial extraction can leave `Zalo.exe`
    // without any of Chromium's runtime loaders, and the app then dies at ICU
    // init without ever creating a window (the Step 0 failure). Verify the whole
    // runtime here, so a broken install is refused *before* it is promoted and
    // before any account is ever launched from it.
    if let Some(version_dir) = expected.parent() {
        let status = crate::app_install::check_payload(version_dir);
        if let crate::app_install::PayloadStatus::Incomplete { missing } = status {
            return Err(InstallError::IncompletePayload { missing });
        }
    }

    Ok(InstallReport {
        exit_code,
        scratch: scratch.to_path_buf(),
        scratch_bytes: dir_size_bounded(scratch),
        leftover_pids,
    })
}

/// Non-Windows stub: the installer runs only on Windows.
#[cfg(not(windows))]
pub fn run_installer(
    _installer: &Path,
    _target_dir: &Path,
    _scratch: &Path,
    _expected_inner: &str,
) -> Result<InstallReport, InstallError> {
    Err(InstallError::Spawn(
        "bộ cài Zalo chỉ chạy trên Windows".to_string(),
    ))
}

/// Best-effort recursive size of a folder, bounded so it cannot stall for long.
pub fn dir_size_bounded(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    let mut visits = 0u32;
    const MAX_VISITS: u32 = 20_000;
    while let Some(d) = stack.pop() {
        visits += 1;
        if visits > MAX_VISITS {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(e.path()),
                Ok(m) => total = total.saturating_add(m.len()),
                Err(_) => {}
            }
        }
    }
    total
}

/// The relative path the real Electron binary must occupy inside a version
/// folder: `Zalo-<version>\Zalo.exe`.
pub fn expected_inner_exe(version: &str) -> String {
    format!("Zalo-{version}\\Zalo.exe")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_d_switch_is_last_and_contains_the_target() {
        // On Windows we can inspect the real command line that `Command` will
        // pass to CreateProcess, so the NSIS contract (unquoted, last `/D=`) is
        // verified end to end.
        #[cfg(windows)]
        {
            let dir = PathBuf::from(r"D:\Zalo Data\_App\_staging\1000");
            let scratch = PathBuf::from(r"D:\Zalo Data\_App\_staging\tmp-1000");
            let cmd = build_install_command(
                Path::new(r"C:\x\ZaloSetup-x64-26.11.20.exe"),
                &dir,
                &scratch,
            );
            let args: Vec<String> = cmd
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            let last = args.last().expect("at least one argument");
            assert_eq!(
                last,
                r"/D=D:\Zalo Data\_App\_staging\1000",
                "`/D=` must be last, unquoted, with the full target path"
            );
            assert!(args.iter().any(|a| a == "/S"), "silent flag present");
            // The unquoted space is the whole point: NSIS takes the remainder
            // literally from `/D=` onwards.
            assert!(last.contains(' '), "the space must survive unquoted");
        }
    }

    #[test]
    fn installer_env_is_redirected_into_the_scratch_folder() {
        // The redirected environment is what keeps the installer's incidental
        // writes off `C:`. Pinned here so the redirect cannot be dropped.
        let dir = PathBuf::from(r"D:\x\_App\_staging\1000");
        let scratch = PathBuf::from(r"D:\x\_App\_staging\tmp-1000");
        let cmd = build_install_command(Path::new(r"C:\x\ZaloSetup-x64-26.11.20.exe"), &dir, &scratch);
        let envs: Vec<(String, String)> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()).unwrap_or_default(),
                )
            })
            .collect();
        for key in ["TEMP", "TMP", "LOCALAPPDATA", "APPDATA", "USERPROFILE"] {
            let found = envs.iter().find(|(k, _)| k == key);
            assert!(found.is_some(), "{key} must be redirected");
            let value = &found.unwrap().1;
            assert!(
                value.starts_with(r"D:\x\_App\_staging"),
                "{key} must point inside the staging scratch, got {value}"
            );
        }
    }

    #[test]
    fn expected_inner_path_matches_the_installer_layout() {
        assert_eq!(expected_inner_exe("26.11.20"), r"Zalo-26.11.20\Zalo.exe");
    }

    #[test]
    fn dir_size_is_bounded_and_additive() {
        let root = std::env::temp_dir().join("zalo_rust_installer_size_test");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.bin"), vec![0u8; 1000]).unwrap();
        std::fs::write(root.join("sub").join("b.bin"), vec![0u8; 2000]).unwrap();
        assert_eq!(dir_size_bounded(&root), 3000);
    }

    #[test]
    fn elevation_error_has_a_clear_message() {
        let e = InstallError::NeedsElevation;
        assert!(e.to_string().contains("UAC"));
    }

    /// The Step 0 failure, caught at install time: an `IncompletePayload` error
    /// names how many runtime files are missing and never claims success.
    #[test]
    fn incomplete_payload_error_names_the_missing_runtime() {
        let e = InstallError::IncompletePayload {
            missing: vec!["icudtl.dat".to_string(), "locales".to_string()],
        };
        let msg = e.to_string();
        assert!(msg.contains('2'), "message must state the count: {msg}");
        assert!(msg.contains("icudtl.dat"), "message must name a file: {msg}");
        assert!(msg.contains("locales"), "message must name a folder: {msg}");
    }
}
