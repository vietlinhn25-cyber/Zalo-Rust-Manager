//! A plain-text launch log next to the manager's config/exe.
//!
//! ## Why
//!
//! When a launch fails with no window, the user needs a durable, readable record
//! of *exactly* what the manager did: which `Zalo.exe`, with which arguments, in
//! which environment, under which PID, and what happened. That is the evidence a
//! stuck card never gave before.
//!
//! ## Where
//!
//! Next to `config.json` when the manager runs normally
//! (`%LOCALAPPDATA%\Zalo-Rust\zalo-launch.log`), or next to the executable in
//! portable mode. Either way it is a directory the manager already writes to, so
//! no new location is invented.
//!
//! ## Rotation (never delete)
//!
//! The file grows without bound otherwise. When it exceeds [`MAX_BYTES`] it is
//! **renamed** to `zalo-launch.log.1` (then `.2`, …) and a fresh file is started.
//! Nothing is ever deleted, matching the project's central rule. The number of
//! kept rotations is bounded by renaming over the oldest *only if* it does not
//! exist; a slot that already exists gets the next number, so no file is ever
//! overwritten or removed.
//!
//! SAFETY: this module only ever *creates* and *renames* files.

use std::path::{Path, PathBuf};

/// Rotate once the log passes this size (256 KB — thousands of launches).
pub const MAX_BYTES: u64 = 256 * 1024;

/// The log file name (same in normal and portable mode).
pub const LOG_FILE_NAME: &str = "zalo-launch.log";

/// The log path next to a config file, or next to the executable when no config
/// path is available.
pub fn log_path(config_path: Option<&Path>) -> Option<PathBuf> {
    if let Some(cfg) = config_path {
        if let Some(dir) = cfg.parent() {
            return Some(dir.join(LOG_FILE_NAME));
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join(LOG_FILE_NAME)))
}

/// Appends one already-formatted block to the log at `path`, rotating first if
/// the file is already at or over [`MAX_BYTES`].
///
/// Returns the path written to, or an error string. A failure to log is never
/// fatal to a launch; callers ignore it.
pub fn append(path: &Path, block: &str) -> Result<(), String> {
    rotate_if_needed(path);
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("Không mở được nhật ký khởi chạy: {e}"))?;
    writeln!(f, "{block}").map_err(|e| format!("Không ghi được nhật ký khởi chạy: {e}"))
}

/// Renames the log to the next free `.N` suffix when it is at least
/// [`MAX_BYTES`] long. Never deletes and never overwrites an existing rotation.
pub fn rotate_if_needed(path: &Path) {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size < MAX_BYTES {
        return;
    }
    // Find the first suffix whose target does not exist, so a rename can never
    // clobber a previous rotation.
    for n in 1..=1000u32 {
        let target = PathBuf::from(format!("{}.{n}", path.display()));
        if !target.exists() {
            let _ = std::fs::rename(path, &target);
            return;
        }
    }
}

/// Formats one launch attempt as a single log block.
///
/// Kept pure so the exact textual shape is unit-tested without touching disk.
pub fn format_launch(
    account: &str,
    exe: &str,
    args: &[String],
    env: &[(&str, String)],
    pid: Option<u32>,
) -> String {
    let mut s = String::new();
    s.push_str("=== launch ===\n");
    s.push_str(&format!("account: {account}\n"));
    s.push_str(&format!("exe: {exe}\n"));
    if args.is_empty() {
        s.push_str("args: (none)\n");
    } else {
        for a in args {
            s.push_str(&format!("arg: {a}\n"));
        }
    }
    if env.is_empty() {
        s.push_str("env: (none redirected)\n");
    } else {
        for (k, v) in env {
            s.push_str(&format!("env {k}={v}\n"));
        }
    }
    match pid {
        Some(p) => s.push_str(&format!("pid: {p}\n")),
        None => s.push_str("pid: (spawn failed)\n"),
    }
    s
}

/// Formats one launch outcome (exit / no-window) as a log block.
pub fn format_outcome(account: &str, reason: &str, log_tail: &[String]) -> String {
    let mut s = format!("--- outcome ---\naccount: {account}\nreason: {reason}\n");
    for line in log_tail {
        s.push_str(&format!("zalo: {line}\n"));
    }
    s
}

/// Formats one **state transition** as a single, deduplicable log line.
///
/// Only transitions are logged (never a periodic poll), so the log stays small
/// and every line carries information: `LeNgocBaoHan: Đang chạy → Đã thoát
/// (mã thoát -1) pids=[…]`. `pids` is rendered compactly; an empty list is shown
/// as `(không còn)`.
pub fn format_transition(
    account: &str,
    from: &str,
    to: &str,
    pids: &[u32],
    reason: &str,
) -> String {
    let pids_txt = if pids.is_empty() {
        "(không còn)".to_string()
    } else {
        format!(
            "[{}]",
            pids.iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let mut s = format!("{account}: {from} → {to} pids={pids_txt}");
    if !reason.trim().is_empty() {
        s.push_str(&format!(" · {reason}"));
    }
    s
}

/// A bounded, de-duplicating log buffer for the panel.
///
/// Two behaviours, both required by the UX fix:
///
/// * **Dedupe consecutive identical entries** — a state that does not change
///   must not print the same line again; instead the existing entry's counter is
///   bumped and the rendered form becomes `line (xN)`.
/// * **Bound the size** — the buffer keeps at most `cap` distinct entries, so a
///   long-running session can never grow the dialog without bound.
///
/// Only *transitions* and *errors* are ever pushed by the caller; a periodic
/// poll pushes nothing. The de-dupe is still the safety net for a repeated error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DedupeLog {
    /// `(text, count)` pairs, oldest first.
    entries: Vec<(String, u32)>,
    cap: usize,
}

impl Default for DedupeLog {
    fn default() -> Self {
        Self::new(LOG_CAP)
    }
}

/// How many distinct entries the panel keeps. The dialog shows only the tail,
/// but a slightly larger buffer means a burst of transitions is never truncated
/// before the user opens the detailed view.
pub const LOG_CAP: usize = 400;

impl DedupeLog {
    /// Creates an empty log bounded to `cap` distinct entries.
    pub fn new(cap: usize) -> Self {
        Self {
            entries: Vec::new(),
            cap: cap.max(1),
        }
    }

    /// Pushes one line, collapsing a consecutive duplicate into a counter.
    pub fn push(&mut self, line: impl Into<String>) {
        let line = line.into();
        if let Some((last, count)) = self.entries.last_mut() {
            if *last == line {
                *count = count.saturating_add(1);
                return;
            }
        }
        self.entries.push((line, 1));
        if self.entries.len() > self.cap {
            self.entries.remove(0);
        }
    }

    /// The rendered lines, with ` (xN)` appended to any entry seen more than once.
    pub fn lines(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|(text, count)| {
                if *count > 1 {
                    format!("{text} (x{count})")
                } else {
                    text.clone()
                }
            })
            .collect()
    }

    /// Number of stored (distinct) entries.
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when nothing has been logged.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The last `n` rendered lines (for the fixed-height, stick-to-bottom view).
    pub fn tail(&self, n: usize) -> Vec<String> {
        let mut all = self.lines();
        if all.len() > n {
            all.drain(0..all.len() - n);
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("zalo_rust_log_{tag}_{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn format_launch_records_exe_args_env_and_pid() {
        let block = format_launch(
            "TanLinh",
            r"D:\Zalo_Data\_App\Zalo-26.11.20\Zalo-26.11.20\Zalo.exe",
            &["--user-data-dir=D:\\x".to_string()],
            &[("APPDATA", r"D:\Zalo_Data\TanLinh\AppData\Roaming".to_string())],
            Some(4242),
        );
        assert!(block.contains("account: TanLinh"));
        assert!(block.contains("Zalo-26.11.20"));
        assert!(block.contains("--user-data-dir="));
        assert!(block.contains("env APPDATA="));
        assert!(block.contains("pid: 4242"));
    }

    #[test]
    fn append_creates_and_grows_the_file() {
        let dir = scratch("append");
        let log = dir.join(LOG_FILE_NAME);
        append(&log, "block one").unwrap();
        append(&log, "block two").unwrap();
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("block one"));
        assert!(text.contains("block two"));
    }

    #[test]
    fn rotation_renames_instead_of_deleting_and_keeps_the_data() {
        let dir = scratch("rotate");
        let log = dir.join(LOG_FILE_NAME);
        // A file exactly at the limit rotates.
        std::fs::write(&log, "x".repeat(MAX_BYTES as usize)).unwrap();
        rotate_if_needed(&log);
        assert!(!log.exists(), "the live file must have been renamed away");
        let rotated = PathBuf::from(format!("{}.1", log.display()));
        assert!(rotated.is_file(), "the old content must still exist");
        assert_eq!(std::fs::metadata(&rotated).unwrap().len(), MAX_BYTES);

        // A second rotation must not clobber the first.
        std::fs::write(&log, "y".repeat(MAX_BYTES as usize)).unwrap();
        rotate_if_needed(&log);
        assert!(PathBuf::from(format!("{}.2", log.display())).is_file());
        assert_eq!(std::fs::metadata(&rotated).unwrap().len(), MAX_BYTES);
    }

    #[test]
    fn no_rotation_below_the_limit() {
        let dir = scratch("norotate");
        let log = dir.join(LOG_FILE_NAME);
        std::fs::write(&log, "small").unwrap();
        rotate_if_needed(&log);
        assert!(log.is_file());
        assert!(!PathBuf::from(format!("{}.1", log.display())).exists());
    }

    #[test]
    fn log_path_sits_next_to_the_config() {
        let dir = scratch("path");
        let cfg = dir.join("config.json");
        let got = log_path(Some(&cfg)).unwrap();
        assert_eq!(got, dir.join(LOG_FILE_NAME));
    }

    #[test]
    fn dedupe_collapses_consecutive_identical_entries() {
        let mut log = DedupeLog::default();
        log.push("a");
        log.push("b");
        log.push("b");
        log.push("b");
        log.push("a");
        // 4 distinct pushes, with the middle run collapsed into a counter.
        assert_eq!(log.len(), 3);
        assert_eq!(log.lines(), vec!["a", "b (x3)", "a"]);
    }

    #[test]
    fn dedupe_bounds_the_buffer_and_keeps_the_tail() {
        let mut log = DedupeLog::new(3);
        for i in 0..10 {
            log.push(format!("line-{i}"));
        }
        assert_eq!(log.len(), 3, "the buffer must not grow past its cap");
        assert_eq!(log.lines(), vec!["line-7", "line-8", "line-9"]);
        assert_eq!(log.tail(2), vec!["line-8", "line-9"]);
    }

    /// The concrete UX bug: a periodic poll pushed the same "still Running" line
    /// over and over. With dedupe it becomes one line with a counter, and the
    /// caller is expected not to push a poll at all.
    #[test]
    fn repeated_running_lines_become_one_counted_entry() {
        let mut log = DedupeLog::default();
        for _ in 0..50 {
            log.push("LeNgocBaoHan: Đang khởi động → Đang chạy pids=[123]");
        }
        assert_eq!(log.len(), 1);
        assert_eq!(
            log.lines(),
            vec!["LeNgocBaoHan: Đang khởi động → Đang chạy pids=[123] (x50)"]
        );
    }

    #[test]
    fn transition_formatter_includes_states_pids_and_reason() {
        let line = format_transition(
            "LeNgocBaoHan",
            "Đang chạy",
            "Đã thoát",
            &[123, 456],
            "mã thoát -1",
        );
        assert!(line.contains("LeNgocBaoHan"));
        assert!(line.contains("Đang chạy → Đã thoát"));
        assert!(line.contains("pids=[123, 456]"));
        assert!(line.contains("mã thoát -1"));

        // No PIDs and no reason must still be a clean, readable line.
        let bare = format_transition("acc", "Đang khởi động", "Đã chạy", &[], "");
        assert_eq!(bare, "acc: Đang khởi động → Đã chạy pids=(không còn)");
    }
}
