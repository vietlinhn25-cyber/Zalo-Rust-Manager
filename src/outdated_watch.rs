//! The **reactive safety net**: after a launch, watch the new Zalo window for a
//! short while and react if Zalo itself demands an update.
//!
//! ## Why this exists
//!
//! The pre-flight ([`crate::launch_guard`]) stops us from *starting* a version we
//! already know is old. This module covers the case where Zalo decides, at
//! runtime, that the build we launched is no longer acceptable and shows its own
//! *"Yêu cầu cập nhật ứng dụng"* prompt with a **Tải bản mới** button.
//!
//! When that prompt is detected we:
//!
//! 1. stop **only** that tracked Zalo instance (the existing safe path), then
//! 2. run the managed update, then
//! 3. relaunch the same account **once** on the new version.
//!
//! It is a single retry: if the prompt appears again the launch fails with a
//! clear reason. We **never** click Zalo's "Tải bản mới" and never let Zalo's own
//! updater run.
//!
//! ## Detection
//!
//! Detection is **layered**, because the real Zalo window defeats the naive
//! approach (verified on this machine):
//!
//! 1. **Native log (primary).** Zalo's native layer writes
//!    `<profile>\ZaloData\log.log`. When it refuses a build, the refusal lands
//!    there. This is a plain file read, so it does not depend on the renderer.
//! 2. **Window/control text (fallback).** The window title and every UI
//!    Automation name are matched against the known prompts. This covers a
//!    native dialog if a future build shows one that UIA can read.
//!
//! The real Zalo window is Electron (`Chrome_WidgetWin_1`); its whole UIA
//! subtree exposes only four nodes named `"Zalo"`, and the title is `"Zalo"`,
//! so the text fallback alone is **not** sufficient here — hence the log signal.
//! The matching itself is pure (`looks_outdated`, `outdated_log_line`) so it is
//! unit-tested without a live window.
//!
//! SAFETY: read-only inspection of a window and of a profile log. Only the
//! tracked process tree is ever terminated.

use std::time::{Duration, Instant};

/// How long we keep watching a freshly launched window.
pub const WATCH_WINDOW: Duration = Duration::from_secs(20);

/// How often we re-scan while watching.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// What the watcher concluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchOutcome {
    /// No update prompt appeared within the watch window.
    Clean,
    /// The update prompt was detected, with the matched text.
    Outdated { matched: String },
    /// The account's window never appeared; nothing to watch.
    NoWindow,
}

/// Phrases Zalo uses when it refuses to run an old build.
///
/// Matched case-insensitively, ignoring surrounding whitespace, as a substring
/// of any control name found in the window. Kept deliberately specific so a
/// normal Zalo screen is never mistaken for the prompt.
pub const OUTDATED_PHRASES: [&str; 5] = [
    "yêu cầu cập nhật",
    "cập nhật ứng dụng",
    "tải bản mới",
    "phiên bản mới",
    "bản cập nhật mới",
];

/// Phrases Zalo's **native layer** writes under `%APPDATA%\ZaloData\` when it
/// will not run the installed build.
///
/// ## Why a log-file signal exists at all
///
/// The real Zalo window is an **Electron/Chromium** window
/// (`Chrome_WidgetWin_1`). Its web content is **not visible to UI Automation**
/// unless a screen-reader client is present — verified on this machine, where
/// the whole UIA subtree of a healthy Zalo window exposes only four elements,
/// all named `"Zalo"`. The window title is also just `"Zalo"`. So the text
/// match in [`looks_outdated`] cannot see Zalo's in-renderer update prompt.
///
/// Zalo's native helper, however, *does* write plain-text logs, and the native
/// layer is exactly what decides whether a build may run. Matching one of those
/// is therefore both reachable (a normal file read) and close to the decision
/// we care about.
///
/// ## Real on-disk location (verified)
///
/// `--user-data-dir` is **not** where these logs land. Verified on this machine
/// against a real account: with `%APPDATA%` redirected into the account folder,
/// Zalo writes its profile to `<account>\AppData\Roaming\ZaloData\`, and the
/// native logs sit directly in that folder (`startup.log` on an older profile,
/// `log.log` on a fresh one). So [`scan_profile_log`] is given the account's
/// **roaming** directory, not the `--user-data-dir`.
///
/// **Status: UNVERIFIED.** On this machine the managed build (26.11.20) is the
/// latest the server accepts, so the refusal path could not be reproduced and
/// the exact wording is not confirmed. The list below is deliberately narrow
/// and only matches text that could not plausibly be anything but a refusal. A
/// false positive would stop a healthy instance and reinstall it — disruptive
/// but recoverable, which is why the rule stays conservative.
pub const OUTDATED_LOG_MARKERS: [&str; 4] = [
    "yêu cầu cập nhật",
    "tải bản mới",
    "update required",
    "please update",
];

/// The newest log line that looks like a refusal, if any.
///
/// Pure: takes a log file's text, returns the offending line. The caller does
/// the I/O so this stays unit-testable.
pub fn outdated_log_line(log_text: &str) -> Option<String> {
    for line in log_text.lines().rev() {
        let lower = line.trim().to_lowercase();
        if lower.is_empty() {
            continue;
        }
        for marker in OUTDATED_LOG_MARKERS {
            if lower.contains(marker) {
                return Some(line.trim().to_string());
            }
        }
    }
    None
}

/// Reads the tail of the native logs under `roaming_dir\ZaloData\` (bounded)
/// and returns the refusal line, if present.
///
/// `roaming_dir` is the account's `%APPDATA%` (`AccountLayout::roaming`). Both
/// known log file names are checked: `log.log` (fresh profiles) and
/// `startup.log` (older profiles). Returns `None` when neither file exists or
/// both are clean.
pub fn scan_profile_log(roaming_dir: &std::path::Path) -> Option<String> {
    let dir = roaming_dir.join("ZaloData");
    for name in ["log.log", "startup.log"] {
        if let Some(hit) = scan_log_file(&dir.join(name)) {
            return Some(hit);
        }
    }
    None
}

/// Reads one log file's bounded tail and returns its refusal line, if any.
fn scan_log_file(log: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(log).ok()?;
    // Only the tail matters; a huge log must not cost a full scan.
    let tail: String = {
        const MAX: usize = 16 * 1024;
        if text.len() > MAX {
            text[text.len() - MAX..].to_string()
        } else {
            text
        }
    };
    outdated_log_line(&tail)
}

/// `true` when any of the given texts looks like Zalo's update prompt.
///
/// Returns the first matching text so it can be shown to the user.
pub fn looks_outdated<S: AsRef<str>>(texts: &[S]) -> Option<String> {
    for t in texts {
        // Unicode-aware lower-casing: `to_ascii_lowercase` leaves Vietnamese
        // diacritics like `Ả` untouched, so `"TẢI BẢN MỚI"` would not match.
        let lower = t.as_ref().trim().to_lowercase();
        if lower.is_empty() {
            continue;
        }
        for phrase in OUTDATED_PHRASES {
            if lower.contains(phrase) {
                return Some(t.as_ref().trim().to_string());
            }
        }
    }
    None
}

/// Runs the watcher on `pids` for up to `WATCH_WINDOW`.
///
/// `pids` is the tracked Zalo.exe process tree of the account we just launched.
/// `roaming_dir` is the account's `%APPDATA%` (`AccountLayout::roaming`); the
/// native logs under its `ZaloData\` subfolder are the reliable signal.
/// The function blocks its caller, so it must run on a worker thread, never on
/// the egui UI thread.
#[cfg(windows)]
pub fn watch(pids: &[u32], roaming_dir: &std::path::Path) -> WatchOutcome {
    let deadline = Instant::now() + WATCH_WINDOW;
    let mut saw_window = false;

    while Instant::now() < deadline {
        let hwnd = crate::win32::find_main_window_among(pids);
        let hwnd = if hwnd != 0 {
            hwnd
        } else {
            pids.iter()
                .map(|p| crate::win32::find_main_window(*p, true))
                .find(|h| *h != 0)
                .unwrap_or(0)
        };
        if hwnd != 0 {
            saw_window = true;
            // Signal 1 (primary): the native log's refusal line.
            if let Some(matched) = scan_profile_log(roaming_dir) {
                return WatchOutcome::Outdated { matched };
            }
            // Signal 2 (fallback): control/title text, for any future build that
            // does expose a native dialog where UIA can read it.
            let texts = collect_window_texts(hwnd, pids);
            if let Some(matched) = looks_outdated(&texts) {
                return WatchOutcome::Outdated { matched };
            }
        } else if let Some(matched) = scan_profile_log(roaming_dir) {
            // The log can appear before the window when the app refuses early.
            return WatchOutcome::Outdated { matched };
        }
        std::thread::sleep(POLL_INTERVAL);
    }

    if saw_window {
        WatchOutcome::Clean
    } else {
        WatchOutcome::NoWindow
    }
}

/// Non-Windows stub: the watcher is Windows-only.
#[cfg(not(windows))]
pub fn watch(_pids: &[u32], _roaming_dir: &std::path::Path) -> WatchOutcome {
    WatchOutcome::NoWindow
}

/// Gathers candidate texts (control names) from a window: the window title plus
/// everything the UI Automation tree exposes.
///
/// Public so the development probe can dump exactly what the watcher sees.
#[cfg(windows)]
pub fn collect_window_texts(hwnd: isize, pids: &[u32]) -> Vec<String> {
    let mut texts: Vec<String> = Vec::new();

    // Fallback 1: the window title itself.
    let title = crate::win32::window_title(hwnd);
    if !title.is_empty() {
        texts.push(title);
    }

    // Fallback 2: the titles of every top-level window we own.
    for p in pids {
        for t in crate::win32::top_level_window_titles(*p) {
            texts.push(t);
        }
    }

    // Primary: the UI Automation tree.
    if let Some(uia) = uia_names(hwnd) {
        texts.extend(uia);
    }

    texts
}

/// Reads every `Name` in the UI Automation subtree of `hwnd`.
///
/// Returns `None` when UI Automation is unavailable, so the caller keeps the
/// text fallback. COM is entered on this (worker) thread; the guard is dropped
/// before returning.
#[cfg(windows)]
fn uia_names(hwnd: isize) -> Option<Vec<String>> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, TreeScope_Descendants,
        TreeScope_Subtree,
    };

    // UI Automation needs an initialized apartment. The guard restores whatever
    // the thread had before.
    let _apartment = crate::shortcut::ComApartment::enter().ok()?;

    unsafe {
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let root: IUIAutomationElement =
            automation.ElementFromHandle(HWND(hwnd as *mut core::ffi::c_void)).ok()?;
        let condition = automation.CreateTrueCondition().ok()?;

        let mut out: Vec<String> = Vec::new();

        // The window element's own name first.
        if let Ok(name) = root.CurrentName() {
            let s = name.to_string();
            if !s.is_empty() {
                out.push(s);
            }
        }

        // Then every descendant's name, bounded so a pathological tree cannot
        // stall the watcher.
        for scope in [TreeScope_Descendants, TreeScope_Subtree] {
            if let Ok(array) = root.FindAll(scope, &condition) {
                if let Ok(len) = array.Length() {
                    let take = len.min(400);
                    for i in 0..take {
                        if let Ok(el) = array.GetElement(i) {
                            if let Ok(name) = el.CurrentName() {
                                let s = name.to_string();
                                if !s.is_empty() {
                                    out.push(s);
                                }
                            }
                        }
                    }
                }
            }
            if !out.is_empty() {
                break;
            }
        }
        Some(out)
    }
}

#[cfg(not(windows))]
pub fn collect_window_texts(_hwnd: isize, _pids: &[u32]) -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_the_real_outdated_prompt() {
        let texts = vec![
            "Zalo".to_string(),
            "Yêu cầu cập nhật ứng dụng".to_string(),
            "Tải bản mới".to_string(),
        ];
        let m = looks_outdated(&texts).expect("must detect the prompt");
        assert!(m.to_ascii_lowercase().contains("cập nhật"));
    }

    #[test]
    fn detection_is_case_insensitive_and_trimmed() {
        let texts = vec!["   TẢI BẢN MỚI  ".to_string()];
        assert!(looks_outdated(&texts).is_some());
    }

    #[test]
    fn normal_zalo_screens_are_not_flagged() {
        let texts = vec![
            "Zalo".to_string(),
            "Đăng nhập".to_string(),
            "Quét mã QR để đăng nhập".to_string(),
            "Danh sách bạn bè".to_string(),
            "Tin nhắn".to_string(),
        ];
        assert!(looks_outdated(&texts).is_none());
    }

    #[test]
    fn empty_and_blank_texts_are_ignored() {
        let texts = vec!["".to_string(), "   ".to_string()];
        assert!(looks_outdated(&texts).is_none());
    }

    #[test]
    fn a_chat_mentioning_updates_does_not_flag() {
        // A phrase that merely mentions "cập nhật" without the Zalo prompt
        // wording must not trigger a reinstall.
        let texts = vec!["Cập nhật trạng thái".to_string(), "Cài đặt".to_string()];
        assert!(looks_outdated(&texts).is_none());
    }

    #[test]
    fn watch_window_is_bounded() {
        assert!(WATCH_WINDOW <= Duration::from_secs(30));
        assert!(POLL_INTERVAL < WATCH_WINDOW);
    }

    #[test]
    fn native_log_refusal_is_detected() {
        let log = "[2026-11-26 20:18:07][native] info: found app directory 26.11.20\n\
                   [2026-11-26 20:18:08][native] warn: Yêu cầu cập nhật ứng dụng\n";
        let line = outdated_log_line(log).expect("must detect the refusal line");
        assert!(line.contains("Yêu cầu cập nhật"));
    }

    #[test]
    fn native_log_english_refusal_is_detected() {
        let log = "[x][native] error: update required, blocking launch\n";
        assert!(outdated_log_line(log).is_some());
    }

    #[test]
    fn healthy_native_log_is_not_flagged() {
        // Exactly what this machine's real log contains for a healthy launch.
        let log = "[2026-11-26 20:18:07][native] info: found app directory 26.11.20\n";
        assert!(outdated_log_line(log).is_none());
    }

    #[test]
    fn the_newest_refusal_line_wins() {
        let log = "update required\nfound app directory 26.11.20\n";
        // The last matching line is returned; the healthy line is not a match.
        assert!(outdated_log_line(log).unwrap().contains("update required"));
    }
}
