//! Smoke test: prove a freshly installed Zalo actually launches.
//!
//! After the installer has produced `<staging>\Zalo-<version>\Zalo.exe`, the
//! manager starts that exact binary with a **throwaway** profile inside the
//! staging scratch (never an account's folder), waits a few seconds, and checks
//! that the process tree is alive and has produced a visible top-level window.
//! Then it terminates **only** that tracked process tree (through a Win32 Job
//! Object, plus a tree sweep as a belt-and-braces measure) so nothing is left
//! running from a staging folder that is about to be renamed.
//!
//! If the smoke test fails, the new version is *not* adopted: the staging folder
//! is renamed to `_failed_<timestamp>` and the previous version keeps running.
//!
//! SAFETY: nothing is deleted. Only the processes this module started are ever
//! terminated.

use std::path::Path;
use std::time::{Duration, Instant};

/// How the smoke test ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmokeResult {
    /// The process tree is alive and a visible window appeared.
    Ok { pid: u32, pids: Vec<u32>, waited_ms: u128 },
    /// The process tree died before a window appeared.
    Exited { waited_ms: u128 },
    /// The tree is alive but no top-level window appeared in time.
    NoWindow { pids: Vec<u32>, waited_ms: u128 },
    /// A visible window appeared, but it was an error dialog, not Zalo itself.
    ErrorDialog { title: String, waited_ms: u128 },
    /// The smoke test could not even start the binary.
    SpawnFailed(String),
}

impl SmokeResult {
    pub fn is_ok(&self) -> bool {
        matches!(self, SmokeResult::Ok { .. })
    }

    /// A Vietnamese explanation for the UI/log.
    pub fn reason_text(&self) -> String {
        match self {
            SmokeResult::Ok { pid, waited_ms, .. } => {
                format!("Khởi chạy thành công (PID {pid}, sau {waited_ms} ms).")
            }
            SmokeResult::Exited { waited_ms } => format!(
                "Zalo mới tự thoát sau {waited_ms} ms — có thể thiếu thành phần hoặc xung đột."
            ),
            SmokeResult::NoWindow { waited_ms, .. } => {
                format!("Zalo mới chạy nhưng không tạo cửa sổ sau {waited_ms} ms.")
            }
            SmokeResult::ErrorDialog { title, waited_ms } => format!(
                "Zalo mới hiện hộp thoại lỗi \"{title}\" sau {waited_ms} ms — không dùng bản này."
            ),
            SmokeResult::SpawnFailed(e) => format!("Không chạy được Zalo mới: {e}"),
        }
    }
}

/// Configuration for one smoke test run.
pub struct SmokePlan<'a> {
    /// The freshly installed executable to test.
    pub exe: &'a Path,
    /// A throwaway profile directory (inside the staging scratch).
    pub profile_dir: &'a Path,
    /// Any folder that should act as the redirected `USERPROFILE`.
    pub sandbox_root: &'a Path,
    /// How long to wait for a window, in total.
    pub timeout: Duration,
}

/// Runs the smoke test. Always terminates anything it started before returning.
#[cfg(windows)]
pub fn run(plan: &SmokePlan<'_>) -> SmokeResult {
    std::fs::create_dir_all(plan.profile_dir).ok();
    std::fs::create_dir_all(plan.sandbox_root.join("AppData").join("Local")).ok();
    std::fs::create_dir_all(plan.sandbox_root.join("AppData").join("Roaming")).ok();

    let layout = crate::zalo::smoke_layout(plan.sandbox_root, plan.profile_dir);
    let instance = match crate::zalo::launch_with_profile(plan.exe, &layout, plan.profile_dir) {
        Ok(i) => i,
        Err(e) => return SmokeResult::SpawnFailed(e.to_string()),
    };

    let start = Instant::now();
    let mut pids: Vec<u32> = Vec::new();
    let mut saw_window = false;
    let mut error_title: Option<String> = None;

    while start.elapsed() < plan.timeout {
        pids = crate::win32::pids_in_tree(&[instance.pid], "Zalo.exe");
        if pids.is_empty() && !crate::win32::process_alive(instance.pid) {
            // The whole tree died.
            crate::zalo::terminate_job(instance.job);
            crate::zalo::close_job(instance.job);
            return SmokeResult::Exited {
                waited_ms: start.elapsed().as_millis(),
            };
        }
        // A visible window may be a real Zalo window or a small error dialog.
        // The title check rejects the obvious failures; the size filter in
        // `find_window_for_pid` already ignores tiny dialogs.
        let hwnd = {
            let h = crate::win32::find_main_window_among(&pids);
            if h != 0 {
                h
            } else {
                crate::win32::find_main_window(instance.pid, true)
            }
        };
        if hwnd != 0 {
            let title = crate::win32::window_title(hwnd);
            if looks_like_error_dialog(&title) {
                error_title = Some(title);
            } else {
                saw_window = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let waited = start.elapsed().as_millis();

    // Always stop what we started: the staging folder is about to be renamed.
    crate::zalo::terminate_job(instance.job);
    for pid in &pids {
        crate::win32::terminate_pid(*pid);
    }
    crate::zalo::close_job(instance.job);

    // Wait (bounded) until the tree has really gone. Windows keeps the image
    // file handle open for a short moment after termination, which would make
    // the later `rename` of the staging folder fail with "Access is denied".
    let release_deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < release_deadline {
        let still: Vec<u32> = pids
            .iter()
            .copied()
            .filter(|p| crate::win32::process_alive(*p))
            .collect();
        let root_alive = crate::win32::process_alive(instance.pid);
        if still.is_empty() && !root_alive {
            break;
        }
        for pid in still {
            crate::win32::terminate_pid(pid);
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    if saw_window {
        SmokeResult::Ok {
            pid: instance.pid,
            pids,
            waited_ms: waited,
        }
    } else if let Some(title) = error_title {
        SmokeResult::ErrorDialog { title, waited_ms: waited }
    } else {
        SmokeResult::NoWindow {
            pids,
            waited_ms: waited,
        }
    }
}

/// `true` when a window title looks like a failure dialog rather than the real
/// Zalo window. Kept deliberately small: only unambiguous error titles, so a
/// future Zalo window title is never mistaken for an error.
fn looks_like_error_dialog(title: &str) -> bool {
    let t = title.trim().to_ascii_lowercase();
    if t.is_empty() {
        return false;
    }
    t == "error" || t == "lỗi" || t.starts_with("error:") || t.starts_with("lỗi:")
}

/// Non-Windows stub: the smoke test is Windows-only.
#[cfg(not(windows))]
pub fn run(_plan: &SmokePlan<'_>) -> SmokeResult {
    SmokeResult::SpawnFailed("kiểm tra khởi chạy chỉ chạy trên Windows".to_string())
}

/// The default smoke-test timeout: long enough for Electron's first paint on a
/// cold start, short enough that a hung install does not stall the UI forever.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(25);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_reasons_are_human_readable() {
        let ok = SmokeResult::Ok {
            pid: 42,
            pids: vec![42],
            waited_ms: 8000,
        };
        assert!(ok.is_ok());
        assert!(ok.reason_text().contains("thành công"));

        let exited = SmokeResult::Exited { waited_ms: 500 };
        assert!(!exited.is_ok());
        assert!(exited.reason_text().contains("tự thoát"));

        let no_win = SmokeResult::NoWindow {
            pids: vec![7],
            waited_ms: 25000,
        };
        assert!(!no_win.is_ok());
        assert!(no_win.reason_text().contains("không tạo cửa sổ"));

        let fail = SmokeResult::SpawnFailed("boom".into());
        assert!(!fail.is_ok());
        assert!(fail.reason_text().contains("boom"));

        let err = SmokeResult::ErrorDialog {
            title: "Error".to_string(),
            waited_ms: 3000,
        };
        assert!(!err.is_ok());
        assert!(err.reason_text().contains("Error"));
    }

    #[test]
    fn error_dialog_titles_are_recognised() {
        for t in ["Error", "error", "  Error ", "Lỗi", "error: something"] {
            assert!(looks_like_error_dialog(t), "{t:?} should look like an error");
        }
        for t in ["Zalo", "", "Đăng nhập Zalo", "Zalo PC"] {
            assert!(
                !looks_like_error_dialog(t),
                "{t:?} must NOT be treated as an error dialog"
            );
        }
    }

    #[test]
    fn default_timeout_is_reasonable() {
        assert!(DEFAULT_TIMEOUT >= Duration::from_secs(10));
        assert!(DEFAULT_TIMEOUT <= Duration::from_secs(60));
    }

    #[test]
    fn smoke_plan_borrows_paths() {
        let exe = std::path::PathBuf::from(r"D:\x\Zalo.exe");
        let profile = std::path::PathBuf::from(r"D:\x\profile");
        let sandbox = std::path::PathBuf::from(r"D:\x");
        let plan = SmokePlan {
            exe: &exe,
            profile_dir: &profile,
            sandbox_root: &sandbox,
            timeout: Duration::from_secs(5),
        };
        assert_eq!(plan.exe, exe);
    }
}
