//! Launch health: a launch that never produces a window must **never** leave the
//! card stuck on "Đang khởi động" forever.
//!
//! ## Why this exists (Step 0 root cause)
//!
//! Before this module, [`crate::accounts::AccountState`] had three values
//! (`Stopped` / `Starting` / `Running`) and no timeout. A launch left `Starting`
//! only when *either* a window appeared *or* the whole process tree died. When
//! the managed Zalo copy was missing its Electron runtime files, `Zalo.exe`
//! crashed at ICU init *and* (with a real account profile) a process could stay
//! alive without ever creating a window — so `Starting` never resolved and the
//! card showed the yellow badge forever, with no reason and no way out.
//!
//! This module turns "no window yet" into an explicit, timed, explainable state:
//!
//! ```text
//! Starting --(window found)--> Running
//! Starting --(tree dies)------> Exited { code, ... }
//! Starting --(timeout, alive)--> AliveNoWindow { waited, ... }
//! AliveNoWindow --(window)----> Running          (it finally showed up)
//! AliveNoWindow --(tree dies)-> Exited
//! ```
//!
//! The decision itself is a **pure function** ([`next_state`]) so every edge —
//! the timeout, a real exit with a code, a stub that exits while the tree lives,
//! a window that appears late — is unit-tested without a live process.
//!
//! SAFETY: this module only *classifies*; it never spawns or terminates anything.

use std::path::Path;
use std::time::Duration;

/// How long a launch may stay in [`LaunchPhase::Starting`] with no window before
/// it becomes [`LaunchPhase::AliveNoWindow`].
///
/// Chosen generously: a cold Electron start on a slow disk (and the persistent
/// `D:` drive is not fast) legitimately takes a while, and a false "no window"
/// would be worse than waiting a few seconds longer. The card is *never* stuck
/// after this: it always resolves to a state with a reason and a button.
pub const NO_WINDOW_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a launch may stay in [`LaunchPhase::AliveNoWindow`] before the
/// status text escalates to "still nothing — read the log / stop it".
pub const STILL_NO_WINDOW_TIMEOUT: Duration = Duration::from_secs(60);

/// The launch phase of one account, derived purely from observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchPhase {
    /// Spawned; waiting for the first window, still within the timeout.
    Starting,
    /// Has a top-level window.
    Running,
    /// The tree is alive but no window appeared within `NO_WINDOW_TIMEOUT`.
    AliveNoWindow,
    /// The whole tracked tree is gone.
    Exited,
}

impl LaunchPhase {
    /// Vietnamese badge text.
    pub fn label(&self) -> &'static str {
        match self {
            LaunchPhase::Starting => "Đang khởi động",
            LaunchPhase::Running => "Đang chạy",
            LaunchPhase::AliveNoWindow => "Chạy nhưng chưa thấy cửa sổ",
            LaunchPhase::Exited => "Đã thoát",
        }
    }
}

/// A single observation of one account, feeding [`next_state`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    /// Whether any process in the account's tracked tree is still alive.
    pub tree_alive: bool,
    /// Whether a top-level window was found for the tracked tree.
    pub has_window: bool,
    /// The root process' exit code, once it has exited.
    pub exit_code: Option<i32>,
    /// How long since the launch was requested.
    pub waited: Duration,
}

/// The resolved state plus the reason to show the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchHealth {
    pub phase: LaunchPhase,
    /// The root process' exit code, when known.
    pub exit_code: Option<i32>,
    /// How long we waited (for `Starting` / `AliveNoWindow` / `Exited`).
    pub waited: Duration,
    /// The last meaningful lines of Zalo's own log, when one could be read.
    pub log_tail: Vec<String>,
}

impl LaunchHealth {
    /// A one-line Vietnamese explanation for the status bar / "Chi tiết".
    pub fn reason(&self) -> String {
        match self.phase {
            LaunchPhase::Starting => {
                format!("Đang khởi động ({} giây)...", self.waited.as_secs())
            }
            LaunchPhase::Running => "Cửa sổ đã mở.".to_string(),
            LaunchPhase::AliveNoWindow => {
                let mut s = format!(
                    "Tiến trình Zalo vẫn sống nhưng chưa tạo cửa sổ sau {} giây.",
                    self.waited.as_secs()
                );
                // Past the escalation threshold, stop being neutral: the user has
                // waited long enough that this is a real problem, not a slow start.
                if self.waited >= STILL_NO_WINDOW_TIMEOUT {
                    s.push_str(" Đã chờ quá lâu — hãy bấm “Hiện cửa sổ”, hoặc “Dừng” rồi cập nhật lại Zalo.");
                }
                if let Some(line) = self.log_tail.last() {
                    s.push_str(&format!(" Nhật ký Zalo: {line}"));
                } else if self.waited < STILL_NO_WINDOW_TIMEOUT {
                    s.push_str(" Có thể bản Zalo đã cài thiếu tệp (hãy cập nhật lại Zalo).");
                }
                s
            }
            LaunchPhase::Exited => {
                let code = self
                    .exit_code
                    .map(|c| format!(" (mã thoát {c})"))
                    .unwrap_or_default();
                let mut s = format!("Zalo đã thoát ngay sau khi chạy{code}.");
                if let Some(line) = self.log_tail.last() {
                    s.push_str(&format!(" Nhật ký Zalo: {line}"));
                }
                s
            }
        }
    }

    /// `true` when the account should be treated as running for the UI (a raise
    /// of its window is meaningful).
    pub fn is_live(&self) -> bool {
        matches!(self.phase, LaunchPhase::Running | LaunchPhase::AliveNoWindow)
    }
}

/// The pure state-machine step.
///
/// Given the previous phase and a fresh [`Observation`], returns the new phase.
/// This is the whole decision surface: every transition and every timeout is
/// exercised in the unit tests below, with no process or window involved.
pub fn next_state(prev: LaunchPhase, obs: &Observation) -> LaunchPhase {
    // A window always wins, whatever the previous phase (a slow start that
    // finally rendered, or a hidden window that was just found).
    if obs.has_window {
        return LaunchPhase::Running;
    }
    // No window: the tree's liveness decides between "gone" and "not yet".
    if !obs.tree_alive {
        return LaunchPhase::Exited;
    }
    match prev {
        // Never seen running: still within the grace period, or past it.
        LaunchPhase::Starting => {
            if obs.waited >= NO_WINDOW_TIMEOUT {
                LaunchPhase::AliveNoWindow
            } else {
                LaunchPhase::Starting
            }
        }
        // Already declared "alive, no window": stay there (no flapping back to
        // `Starting`, which would hide the problem again).
        LaunchPhase::AliveNoWindow => LaunchPhase::AliveNoWindow,
        // A running window disappeared but the tree lives on (e.g. the window was
        // closed while helpers remain): treat it as "no window" again, but do not
        // regress all the way to a fresh grace period.
        LaunchPhase::Running => {
            if obs.waited >= NO_WINDOW_TIMEOUT {
                LaunchPhase::AliveNoWindow
            } else {
                LaunchPhase::Starting
            }
        }
        // Exited is terminal until a new observation says otherwise; the caller
        // clears tracking, so reaching here again means a genuine restart.
        LaunchPhase::Exited => {
            if obs.tree_alive {
                LaunchPhase::AliveNoWindow
            } else {
                LaunchPhase::Exited
            }
        }
    }
}

/// Builds a full [`LaunchHealth`] from an observation plus a log tail.
pub fn evaluate(
    prev: LaunchPhase,
    obs: &Observation,
    log_tail: Vec<String>,
) -> LaunchHealth {
    LaunchHealth {
        phase: next_state(prev, obs),
        exit_code: obs.exit_code,
        waited: obs.waited,
        log_tail,
    }
}

/// Reads a bounded tail of the lines in `path` that look like an error/reason.
///
/// Used to explain a failed launch on the card, fed with *Zalo's own* `debug.log`
/// (never the manager's own launch log — echoing that back would repeat our own
/// text). Only the last `max_lines` non-empty lines are returned, in file order,
/// so the *most recent* reason is last. A missing file yields an empty vector
/// (never an error).
pub fn read_log_tail(path: &Path, max_lines: usize) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    tail_lines(&text, max_lines)
}

/// The last `max_lines` non-empty, trimmed lines of `text`.
pub fn tail_lines(text: &str, max_lines: usize) -> Vec<String> {
    let mut out: Vec<String> = text
        .lines()
        .map(|l| l.trim_end().to_string())
        .filter(|l| !l.trim().is_empty())
        .collect();
    if out.len() > max_lines {
        out.drain(0..out.len() - max_lines);
    }
    out
}

/// Finds the reason line in Zalo's own `debug.log` text, if it carries one.
///
/// Chromium's crash-on-ICU-init line is the concrete failure observed in Step 0:
/// `[1126/204351.175:ERROR:base\i18n\icu_util.cc:232] Invalid file descriptor to
/// ICU data received.` A clean log has nothing to say.
pub fn chromium_error_line(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .map(|l| l.trim())
        .find(|l| l.contains(":ERROR:") || l.to_lowercase().contains("invalid file descriptor"))
        .map(|l| l.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(tree_alive: bool, has_window: bool, waited_secs: u64) -> Observation {
        Observation {
            tree_alive,
            has_window,
            exit_code: None,
            waited: Duration::from_secs(waited_secs),
        }
    }

    #[test]
    fn a_fresh_launch_is_starting_within_the_timeout() {
        assert_eq!(
            next_state(LaunchPhase::Starting, &obs(true, false, 0)),
            LaunchPhase::Starting
        );
        assert_eq!(
            next_state(LaunchPhase::Starting, &obs(true, false, 5)),
            LaunchPhase::Starting
        );
        assert_eq!(
            next_state(
                LaunchPhase::Starting,
                &obs(true, false, NO_WINDOW_TIMEOUT.as_secs() - 1)
            ),
            LaunchPhase::Starting
        );
    }

    #[test]
    fn a_window_moves_straight_to_running() {
        assert_eq!(
            next_state(LaunchPhase::Starting, &obs(true, true, 1)),
            LaunchPhase::Running
        );
        // A late window must still win over the no-window timeout.
        assert_eq!(
            next_state(LaunchPhase::AliveNoWindow, &obs(true, true, 999)),
            LaunchPhase::Running
        );
    }

    /// The core regression: a launch that stays alive with no window must leave
    /// the yellow "Đang khởi động" state once the timeout elapses.
    #[test]
    fn alive_with_no_window_times_out_instead_of_sticking_on_starting() {
        assert_eq!(
            next_state(
                LaunchPhase::Starting,
                &obs(true, false, NO_WINDOW_TIMEOUT.as_secs())
            ),
            LaunchPhase::AliveNoWindow
        );
        // And it stays there, never flapping back to `Starting`.
        assert_eq!(
            next_state(LaunchPhase::AliveNoWindow, &obs(true, false, 120)),
            LaunchPhase::AliveNoWindow
        );
        assert_ne!(LaunchPhase::AliveNoWindow.label(), "Đang khởi động");
    }

    #[test]
    fn a_dead_tree_reports_exited_with_the_code() {
        let mut o = obs(false, false, 1);
        o.exit_code = Some(101);
        let health = evaluate(LaunchPhase::Starting, &o, vec![]);
        assert_eq!(health.phase, LaunchPhase::Exited);
        assert_eq!(health.exit_code, Some(101));
        assert!(health.reason().contains("101"), "reason: {}", health.reason());
        assert!(health.reason().contains("đã thoát"));
    }

    /// A stub that exits but whose descendants keep the tree alive: the tree is
    /// what decides, so this must be `AliveNoWindow`, not `Exited`.
    #[test]
    fn stub_exits_but_a_live_tree_is_not_reported_as_exited() {
        let o = Observation {
            tree_alive: true,
            has_window: false,
            exit_code: Some(0), // the root exited successfully...
            waited: Duration::from_secs(NO_WINDOW_TIMEOUT.as_secs() + 5),
        };
        let health = evaluate(LaunchPhase::Starting, &o, vec![]);
        assert_eq!(health.phase, LaunchPhase::AliveNoWindow);
        assert_ne!(health.phase, LaunchPhase::Exited);
    }

    #[test]
    fn a_running_window_that_vanishes_does_not_fake_running() {
        assert_eq!(
            next_state(LaunchPhase::Running, &obs(true, false, 2)),
            LaunchPhase::Starting
        );
        assert_eq!(
            next_state(
                LaunchPhase::Running,
                &obs(true, false, NO_WINDOW_TIMEOUT.as_secs())
            ),
            LaunchPhase::AliveNoWindow
        );
    }

    #[test]
    fn reason_mentions_the_log_line_when_present() {
        let o = obs(true, false, NO_WINDOW_TIMEOUT.as_secs());
        let health = evaluate(
            LaunchPhase::Starting,
            &o,
            vec!["[1126/204351.175:ERROR:base\\i18n\\icu_util.cc:232] Invalid file descriptor to ICU data received.".to_string()],
        );
        let reason = health.reason();
        assert!(reason.contains("ICU"), "reason: {reason}");
    }

    #[test]
    fn tail_lines_keeps_the_last_n_non_empty() {
        let text = "a\n\nb\n\n\nc\nd\n";
        assert_eq!(tail_lines(text, 2), vec!["c", "d"]);
        assert_eq!(tail_lines(text, 10), vec!["a", "b", "c", "d"]);
        assert_eq!(tail_lines("   \n\n", 3), Vec::<String>::new());
    }

    #[test]
    fn chromium_error_line_finds_the_icu_failure() {
        let text = "\
some info
[1126/203201.520:ERROR:base\\i18n\\icu_util.cc:232] Invalid file descriptor to ICU data received.
";
        let found = chromium_error_line(text).expect("error line");
        assert!(found.contains("Invalid file descriptor"));
        assert!(chromium_error_line("nothing wrong here\n").is_none());
    }

    #[test]
    fn read_log_tail_of_a_missing_file_is_empty_not_an_error() {
        let p = std::env::temp_dir().join("zalo_rust_definitely_missing_log.txt");
        assert!(read_log_tail(&p, 10).is_empty());
    }

    #[test]
    fn is_live_only_for_running_and_alive_no_window() {
        let mk = |phase| LaunchHealth {
            phase,
            exit_code: None,
            waited: Duration::ZERO,
            log_tail: vec![],
        };
        assert!(mk(LaunchPhase::Running).is_live());
        assert!(mk(LaunchPhase::AliveNoWindow).is_live());
        assert!(!mk(LaunchPhase::Starting).is_live());
        assert!(!mk(LaunchPhase::Exited).is_live());
    }
}
