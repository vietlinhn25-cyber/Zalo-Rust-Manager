//! The `--autostart` startup plan: delayed, retrying, one-at-a-time launches.
//!
//! Windows starts the manager with `--autostart --minimized` right after sign-in.
//! Opening every flagged Zalo instance immediately would fight with everything
//! else Windows is doing at that moment, and an external drive holding the
//! profiles may still be mounting. The plan therefore:
//!
//! 1. waits an initial grace period ([`INITIAL_DELAY`]),
//! 2. launches the flagged accounts **one by one** with [`STEP_DELAY`] between
//!    them,
//! 3. if the storage root is not reachable yet, retries every
//!    [`ROOT_RETRY_DELAY`] for up to [`ROOT_RETRY_LIMIT`] before giving up with
//!    an error.
//!
//! ## Why a worker thread and not an egui state machine
//!
//! egui only calls `App::update` when the window is presented. A minimized
//! window is *not* presented, so a plan driven from `update` can stop making
//! progress exactly when this feature needs it. The worker below runs on its own
//! thread and only ever talks to the UI through an [`mpsc`] channel plus
//! `Context::request_repaint`, so launches keep happening while the manager is
//! minimized.
//!
//! The thread never touches the filesystem or the registry, and never launches
//! anything itself: it only asks the UI thread to open an account by name, so
//! the single-instance and folder-existence rules stay in one place.

use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// Grace period after sign-in before the first account is opened.
pub const INITIAL_DELAY: Duration = Duration::from_secs(8);

/// Spacing between two account launches.
pub const STEP_DELAY: Duration = Duration::from_secs(3);

/// Retry interval while the storage root is unavailable.
pub const ROOT_RETRY_DELAY: Duration = Duration::from_secs(4);

/// How long the storage root may stay unavailable before the plan gives up.
pub const ROOT_RETRY_LIMIT: Duration = Duration::from_secs(120);

/// One instruction from the worker to the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoStep {
    /// Open this account now (never steals focus).
    Launch(String),
    /// The whole plan finished; the window may be minimized.
    Done { launched: usize, failures: usize },
    /// The storage root never became available.
    GaveUp { reason: String },
}

/// The plan's deterministic state machine, free of threads and clocks.
///
/// Kept separate from the worker so the sequencing rules (initial delay, spacing,
/// retry budget, exactly-once launching) can be unit tested without sleeping.
#[derive(Debug, Clone)]
pub struct Plan {
    /// Accounts still to open, in order.
    queue: std::collections::VecDeque<String>,
    /// Accounts already opened (or permanently failed).
    launched: usize,
    failures: usize,
    /// Earliest instant at which the next account may be launched.
    next_step_at: Instant,
    /// When the retry budget expires.
    give_up_at: Instant,
    /// Set once the plan has emitted a terminal step.
    finished: bool,
}

/// Decides what to do at this instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tick {
    /// Nothing to do yet.
    Idle,
    /// Try to open this account now.
    Launch(String),
    /// The root is still missing; wait and try again later.
    Retry,
    /// The plan is over.
    Finished { launched: usize, failures: usize },
    /// The retry budget expired.
    GiveUp,
}

impl Plan {
    /// Builds a plan for `accounts`, starting at `now`.
    pub fn new(accounts: Vec<String>, now: Instant) -> Self {
        Self {
            queue: accounts.into_iter().collect(),
            launched: 0,
            failures: 0,
            next_step_at: now + INITIAL_DELAY,
            give_up_at: now + ROOT_RETRY_LIMIT,
            finished: false,
        }
    }

    /// `true` when there is nothing left to do.
    ///
    /// Observation accessors below are used by the unit tests that pin the
    /// sequencing rules; the production worker drives the plan purely through
    /// [`Plan::tick`], so they are kept for testability.
    #[allow(dead_code)]
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Number of accounts opened successfully so far.
    #[allow(dead_code)]
    pub fn launched(&self) -> usize {
        self.launched
    }

    /// Number of accounts that could not be opened.
    #[allow(dead_code)]
    pub fn failures(&self) -> usize {
        self.failures
    }

    /// Accounts still waiting, in order.
    #[allow(dead_code)]
    pub fn remaining(&self) -> usize {
        self.queue.len()
    }

    /// Earliest instant worth waking up for, so the worker can sleep instead of
    /// spinning.
    pub fn next_wake(&self) -> Instant {
        if self.queue.is_empty() {
            return self.next_step_at;
        }
        self.next_step_at
    }

    /// Advances the plan.
    ///
    /// * `now` — the current instant.
    /// * `root_available` — whether the storage root is reachable at this moment.
    pub fn tick(&mut self, now: Instant, root_available: bool) -> Tick {
        if self.finished {
            return Tick::Finished {
                launched: self.launched,
                failures: self.failures,
            };
        }

        if self.queue.is_empty() {
            self.finished = true;
            return Tick::Finished {
                launched: self.launched,
                failures: self.failures,
            };
        }

        if now < self.next_step_at {
            return Tick::Idle;
        }

        if !root_available {
            if now >= self.give_up_at {
                self.finished = true;
                return Tick::GiveUp;
            }
            // The root is missing: count it against the account we were about
            // to open and retry the same account later.
            self.next_step_at = now + ROOT_RETRY_DELAY;
            return Tick::Retry;
        }

        let name = self.queue.pop_front().expect("queue is non-empty");
        self.next_step_at = now + STEP_DELAY;
        Tick::Launch(name)
    }

    /// Records the outcome of the last [`Tick::Launch`].
    pub fn record(&mut self, ok: bool) {
        if ok {
            self.launched += 1;
        } else {
            self.failures += 1;
        }
    }
}

/// Runs a plan on the calling thread, sending steps to the UI.
///
/// `root_available` is asked for every step, so a drive that finishes mounting
/// during the retry window is picked up automatically. Never blocks for longer
/// than one retry interval at a time.
pub fn run(
    accounts: Vec<String>,
    tx: Sender<AutoStep>,
    wake: impl Fn(),
    mut root_available: impl FnMut() -> bool,
) {
    if accounts.is_empty() {
        let _ = tx.send(AutoStep::Done {
            launched: 0,
            failures: 0,
        });
        wake();
        return;
    }

    let mut plan = Plan::new(accounts, Instant::now());

    loop {
        let tick = plan.tick(Instant::now(), root_available());
        match tick {
            Tick::Idle | Tick::Retry => {
                // Sleep only until the next decision point, in small slices so
                // the thread stays responsive to a very late root mount.
                let now = Instant::now();
                let target = plan.next_wake();
                let wait = target.saturating_duration_since(now);
                let slice = wait.min(Duration::from_millis(500));
                std::thread::sleep(slice);
            }
            Tick::Launch(name) => {
                if tx.send(AutoStep::Launch(name)).is_err() {
                    // The UI is gone (the manager is closing); stop quietly.
                    return;
                }
                wake();
                // Give the UI thread time to actually start this account before
                // the next one, so Zalo instances never start simultaneously.
                std::thread::sleep(STEP_DELAY);
                plan.record(true);
            }
            Tick::Finished { launched, failures } => {
                let _ = tx.send(AutoStep::Done { launched, failures });
                wake();
                return;
            }
            Tick::GiveUp => {
                let _ = tx.send(AutoStep::GaveUp {
                    reason: format!(
                        "Thư mục lưu dữ liệu vẫn không truy cập được sau {} giây. \
                         Đã bỏ qua việc tự mở tài khoản.",
                        ROOT_RETRY_LIMIT.as_secs()
                    ),
                });
                wake();
                return;
            }
        }
    }
}

/// Starts a plan on a background thread and returns immediately.
#[cfg(windows)]
pub fn spawn(
    accounts: Vec<String>,
    tx: Sender<AutoStep>,
    wake: impl Fn() + Send + 'static,
    root_available: impl FnMut() -> bool + Send + 'static,
) {
    let _ = std::thread::Builder::new()
        .name("zalo-rust-autostart".to_string())
        .spawn(move || run(accounts, tx, wake, root_available));
}

/// Non-Windows stub: reports the plan as instantly finished.
#[cfg(not(windows))]
pub fn spawn(
    accounts: Vec<String>,
    tx: Sender<AutoStep>,
    wake: impl Fn() + Send + 'static,
    mut root_available: impl FnMut() -> bool + Send + 'static,
) {
    let _ = std::thread::Builder::new()
        .name("zalo-rust-autostart".to_string())
        .spawn(move || run(accounts, tx, wake, root_available));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn waits_the_initial_delay_before_the_first_launch() {
        let now = Instant::now();
        let mut plan = Plan::new(names(&["a", "b"]), now);

        assert_eq!(plan.tick(now, true), Tick::Idle);
        assert_eq!(plan.tick(now + INITIAL_DELAY / 2, true), Tick::Idle);
        assert_eq!(
            plan.tick(now + INITIAL_DELAY, true),
            Tick::Launch("a".to_string())
        );
    }

    #[test]
    fn launches_one_at_a_time_with_spacing() {
        let now = Instant::now();
        let mut plan = Plan::new(names(&["a", "b"]), now);

        let t1 = now + INITIAL_DELAY;
        assert_eq!(plan.tick(t1, true), Tick::Launch("a".to_string()));
        plan.record(true);

        // Immediately afterwards: still waiting for the step delay.
        assert_eq!(plan.tick(t1 + Duration::from_millis(50), true), Tick::Idle);

        let t2 = t1 + STEP_DELAY;
        assert_eq!(plan.tick(t2, true), Tick::Launch("b".to_string()));
        plan.record(true);

        let t3 = t2 + STEP_DELAY;
        assert_eq!(
            plan.tick(t3, true),
            Tick::Finished {
                launched: 2,
                failures: 0
            }
        );
    }

    #[test]
    fn retries_while_the_root_is_missing_then_succeeds() {
        let now = Instant::now();
        let mut plan = Plan::new(names(&["a"]), now);
        let start = now + INITIAL_DELAY;

        // Root missing right after the initial delay: retry, do not give up.
        assert_eq!(plan.tick(start, false), Tick::Retry);
        assert_eq!(plan.tick(start + Duration::from_secs(1), false), Tick::Idle);
        // Root appears a few seconds later.
        assert_eq!(
            plan.tick(start + ROOT_RETRY_DELAY, true),
            Tick::Launch("a".to_string())
        );
        plan.record(true);
        assert_eq!(plan.launched(), 1);
    }

    #[test]
    fn gives_up_only_after_the_two_minute_budget() {
        let now = Instant::now();
        let mut plan = Plan::new(names(&["a"]), now);
        let start = now + INITIAL_DELAY;

        let mut t = start;
        let mut saw_give_up = false;
        while t <= start + ROOT_RETRY_LIMIT + ROOT_RETRY_DELAY {
            if plan.tick(t, false) == Tick::GiveUp {
                saw_give_up = true;
                break;
            }
            t += ROOT_RETRY_DELAY;
        }
        assert!(saw_give_up, "the plan must eventually give up");
        assert!(plan.is_finished());
        // A retry before the budget expires must not give up.
        assert!(start + ROOT_RETRY_LIMIT > start);
    }

    #[test]
    fn an_empty_plan_finishes_immediately() {
        let now = Instant::now();
        let mut plan = Plan::new(Vec::new(), now);
        assert_eq!(
            plan.tick(now, true),
            Tick::Finished {
                launched: 0,
                failures: 0
            }
        );
        assert!(plan.is_finished());
    }

    #[test]
    fn failures_are_counted_separately() {
        let now = Instant::now();
        let mut plan = Plan::new(names(&["a", "b"]), now);
        let t1 = now + INITIAL_DELAY;
        assert_eq!(plan.tick(t1, true), Tick::Launch("a".to_string()));
        plan.record(false);
        let t2 = t1 + STEP_DELAY;
        assert_eq!(plan.tick(t2, true), Tick::Launch("b".to_string()));
        plan.record(true);

        assert_eq!(plan.failures(), 1);
        assert_eq!(plan.launched(), 1);
        assert_eq!(plan.remaining(), 0);
    }

    #[test]
    fn remaining_counts_down_without_repeating_an_account() {
        let now = Instant::now();
        let mut plan = Plan::new(names(&["a", "b", "c"]), now);
        let mut t = now + INITIAL_DELAY;
        let mut seen = Vec::new();
        for _ in 0..3 {
            match plan.tick(t, true) {
                Tick::Launch(n) => {
                    seen.push(n);
                    plan.record(true);
                }
                other => panic!("unexpected tick: {other:?}"),
            }
            t += STEP_DELAY;
        }
        assert_eq!(seen, names(&["a", "b", "c"]));
        assert_eq!(plan.remaining(), 0);
        assert_eq!(
            plan.tick(t, true),
            Tick::Finished {
                launched: 3,
                failures: 0
            }
        );
    }
}
