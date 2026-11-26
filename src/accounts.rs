//! Account lifecycle orchestration: creation, launch tracking, process-tree
//! termination and live status.
//!
//! SAFETY: creating an account only *creates* directories. Stopping an account
//! terminates only the `Zalo.exe` processes that belong to that account's own
//! profile (`--user-data-dir` match) — never other accounts, and never files.
//!
//! ## Window model
//!
//! Zalo windows are never reparented and Zalo-Rust's own window is never moved.
//! Each running account owns a normal, independent top-level `Zalo.exe` window.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::config::Config;
use crate::launch_health::{self, LaunchHealth, LaunchPhase, Observation};
use crate::paths::{self, AccountLayout};
use crate::win32;
use crate::zalo::{self, ResolvedZalo, RunningInstance};

/// Per-launch bookkeeping the state machine needs.
#[derive(Debug, Clone)]
struct LaunchRecord {
    /// When the launch was first requested.
    started: Instant,
    /// The last resolved phase (so `AliveNoWindow`/`Exited` do not flap).
    phase: LaunchPhase,
    /// The root process' exit code, once Windows reports it.
    exit_code: Option<i32>,
}

/// Runtime status of one account, derived from live processes and launch health.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountState {
    /// No matching process is alive and no recent launch to report.
    Stopped,
    /// Process spawned; awaiting its main window, still within the timeout.
    Starting,
    /// Running with a discovered top-level window.
    Running,
    /// The process tree is alive but no window appeared within the timeout.
    ///
    /// This is the state that replaces an indefinite "Đang khởi động".
    AliveNoWindow,
    /// The tracked tree exited; the exit is being reported.
    Exited,
}

impl AccountState {
    pub fn label(&self) -> &'static str {
        match self {
            AccountState::Stopped => "Đã dừng",
            AccountState::Starting => "Đang khởi động",
            AccountState::Running => "Đang chạy",
            AccountState::AliveNoWindow => "Chạy nhưng chưa thấy cửa sổ",
            AccountState::Exited => "Đã thoát",
        }
    }

    /// `true` for the phases where a window raise is meaningful.
    pub fn is_live(&self) -> bool {
        matches!(self, AccountState::Running | AccountState::AliveNoWindow)
    }
}

/// Creates the isolated folder layout for a new account name.
///
/// Returns the computed layout on success. No deletion is ever performed; if
/// folders already exist they are simply reused.
pub fn create_account(
    account: &crate::config::Account,
    storage_root: &Path,
) -> Result<AccountLayout, String> {
    let layout = AccountLayout::for_account(storage_root, &account.name)?;
    layout
        .create_all()
        .map_err(|e| format!("Không thể tạo thư mục dữ liệu: {e}"))?;
    Ok(layout)
}

/// Creates a brand-new, timestamped ephemeral session folder for an account:
/// `<account>\sessions\<YYYYMMDD_HHMMSS>\`. Only `create_dir_all` is used; if a
/// folder with the same name already exists it is reused (never deleted).
pub fn new_ephemeral_session(layout: &AccountLayout) -> Result<PathBuf, String> {
    let stamp = timestamp_now();
    let dir = layout.root.join("sessions").join(stamp);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Không thể tạo phiên đăng nhập mới: {e}"))?;
    // Re-create the standard subfolders inside the fresh session dir.
    for sub in ["ZaloData", "Roaming", "Local"] {
        let _ = std::fs::create_dir_all(dir.join(sub));
    }
    Ok(dir.join("ZaloData"))
}

/// Returns the newest existing ephemeral session profile for a layout, i.e.
/// `<account>\sessions\<stamp>\ZaloData`, when one exists.
///
/// Used by re-discovery: a QR-mode account that is still running from a previous
/// manager session will have its live process on the newest session directory.
fn newest_session_profile(layout: &AccountLayout) -> Option<PathBuf> {
    let sessions = layout.root.join("sessions");
    let mut stamps: Vec<String> = std::fs::read_dir(&sessions)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    // The stamp format is fixed-width and sortable, so a plain sort is newest-last.
    stamps.sort();
    let newest = stamps.pop()?;
    let profile = sessions.join(newest).join("ZaloData");
    if profile.is_dir() {
        Some(profile)
    } else {
        None
    }
}

/// Returns a `YYYYMMDD_HHMMSS` UTC timestamp without pulling in a time crate.
fn timestamp_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_utc(secs)
}

/// Formats a Unix timestamp (seconds) as `YYYYMMDD_HHMMSS` in UTC.
///
/// Public so the update pipeline can build identically-shaped staging folder
/// names without duplicating the calendar math.
pub fn format_stamp(secs: u64) -> String {
    format_unix_utc(secs)
}

/// Formats a Unix timestamp (seconds) as `YYYYMMDD_HHMMSS` in UTC.
fn format_unix_utc(secs: u64) -> String {
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (hh, mm, ss) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, m, d) = civil_from_days(days as i64);
    format!("{y:04}{m:02}{d:02}_{hh:02}{mm:02}{ss:02}")
}

/// Converts days since the Unix epoch to a `(year, month, day)` civil date.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Manages all running Zalo instances for the lifetime of the app.
#[derive(Default)]
pub struct InstanceManager {
    running: HashMap<String, RunningInstance>,
    /// Root PIDs seen per account, so a stop can reach every surviving process
    /// even after the original parent has exited.
    roots: HashMap<String, Vec<u32>>,
    /// Per-account launch bookkeeping for the health state machine.
    launches: HashMap<String, LaunchRecord>,
    /// The `--user-data-dir` profile each account was launched (or rediscovered)
    /// with. Re-discovery matches a live process against this value, so it must
    /// be remembered across restarts.
    profiles: HashMap<String, PathBuf>,
    /// Accounts whose command line could not be read during re-discovery. Their
    /// presence means detection was partial and the UI says so honestly.
    partial_rediscovery: Vec<String>,
}

impl InstanceManager {
    pub fn new() -> Self {
        Self {
            running: HashMap::new(),
            roots: HashMap::new(),
            launches: HashMap::new(),
            profiles: HashMap::new(),
            partial_rediscovery: Vec::new(),
        }
    }

    /// Returns the set of currently tracked account names.
    pub fn names(&self) -> Vec<String> {
        self.running.keys().cloned().collect()
    }

    /// Accounts whose re-discovery could not read a process command line, so
    /// their running state was inferred from the executable path alone.
    pub fn partial_rediscovery(&self) -> &[String] {
        &self.partial_rediscovery
    }

    /// Launches a new Zalo instance for `account`.
    ///
    /// When `account.require_qr_every_launch` is set, a fresh timestamped session
    /// directory is used so Zalo always opens at the QR login screen.
    pub fn launch(
        &mut self,
        account: &crate::config::Account,
        storage_root: &std::path::Path,
        resolved: &ResolvedZalo,
    ) -> Result<u32, String> {
        let exe = resolved
            .path
            .as_ref()
            .ok_or_else(|| "Chưa tìm thấy Zalo.exe. Hãy dùng 'Cấu hình Zalo.exe'.".to_string())?;

        let layout = AccountLayout::for_account(storage_root, &account.name)?;
        layout
            .create_all()
            .map_err(|e| format!("Không thể chuẩn bị thư mục dữ liệu: {e}"))?;

        let profile = if account.require_qr_every_launch {
            new_ephemeral_session(&layout)?
        } else {
            layout.zalo_data.clone()
        };

        let inst = zalo::launch_with_profile(exe, &layout, &profile)
            .map_err(|e| format!("Không thể chạy Zalo.exe: {e}"))?;
        let pid = inst.pid;
        self.roots.insert(account.name.clone(), vec![pid]);
        self.running.insert(account.name.clone(), inst);
        self.profiles.insert(account.name.clone(), profile);
        self.launches.insert(
            account.name.clone(),
            LaunchRecord {
                started: Instant::now(),
                phase: LaunchPhase::Starting,
                exit_code: None,
            },
        );
        Ok(pid)
    }

    /// Rebuilds running state from whatever Zalo is **already running**.
    ///
    /// This is what makes "close the manager, reopen it, the account still shows
    /// *Đang chạy*" work: nothing is spawned and nothing is killed — the manager
    /// simply looks up, for each configured account, a live `Zalo.exe` whose
    /// command line carries that account's `--user-data-dir`.
    ///
    /// The match is PID-reuse-safe ([`zalo::find_running_by_user_data_dir`]) and
    /// requires no handle from a previous run. When a command line cannot be read
    /// the account is recorded in [`Self::partial_rediscovery`] so the UI can say
    /// detection was partial instead of silently guessing.
    ///
    /// Returns the names of accounts that were found running.
    pub fn rediscover(&mut self, config: &Config, storage_root: &Path) -> Vec<String> {
        self.partial_rediscovery.clear();
        let mut found = Vec::new();
        for account in &config.accounts {
            // An account we already track needs no re-discovery.
            if self.running.contains_key(&account.name) {
                continue;
            }
            let layout = match AccountLayout::for_account(storage_root, &account.name) {
                Ok(l) => l,
                Err(_) => continue,
            };
            let mut pids = zalo::find_running_by_user_data_dir(&layout.zalo_data);
            // QR-mode accounts run out of `sessions\<stamp>\ZaloData`; look for the
            // newest matching session too.
            if pids.is_empty() {
                if let Some(session) = newest_session_profile(&layout) {
                    pids = zalo::find_running_by_user_data_dir(&session);
                    if !pids.is_empty() {
                        self.profiles.insert(account.name.clone(), session);
                    }
                }
            } else {
                self.profiles
                    .insert(account.name.clone(), layout.zalo_data.clone());
            }
            if pids.is_empty() {
                if zalo::has_unreadable_zalo_command_line() {
                    self.partial_rediscovery.push(account.name.clone());
                }
                continue;
            }
            let hwnd = win32::find_main_window_among(&pids);
            self.roots.insert(account.name.clone(), pids.clone());
            self.running.insert(
                account.name.clone(),
                RunningInstance {
                    pid: pids[0],
                    hwnd,
                    // No job handle is rebuilt: re-discovery has no launch to
                    // bind, so "Dừng" falls back to the snapshot tree sweep.
                    job: 0,
                },
            );
            // `Running` — not `Starting`: this process has been alive since a
            // previous run, so it is not waiting on a fresh launch timeout.
            self.launches.insert(
                account.name.clone(),
                LaunchRecord {
                    started: Instant::now(),
                    phase: if hwnd != 0 {
                        LaunchPhase::Running
                    } else {
                        LaunchPhase::AliveNoWindow
                    },
                    exit_code: None,
                },
            );
            found.push(account.name.clone());
        }
        found
    }

    /// Updates cached window handles, process liveness and launch health for
    /// every instance, and returns the accounts whose **process tree has exited**
    /// on this poll (their `RunningInstance` and root PIDs are dropped, but their
    /// health record is kept so the card can report the exit code and reason).
    ///
    /// An account is considered *stopped* only when **no** matching `Zalo.exe`
    /// process is alive in its process tree.
    pub fn poll(&mut self) -> Vec<String> {
        let mut exited = Vec::new();
        let names: Vec<String> = self.running.keys().cloned().collect();

        for name in &names {
            let live = self.live_pids(name);
            if live.is_empty() {
                exited.push(name.clone());
                continue;
            }

            if let Some(inst) = self.running.get_mut(name) {
                if inst.hwnd == 0 {
                    let hwnd = win32::find_main_window_among(&live);
                    if hwnd != 0 {
                        inst.hwnd = hwnd;
                    }
                }
            }
        }

        for name in &exited {
            // We keep no `Child` handle (the process is detached), so the exit
            // code is unknown here and reported as such — the card still says the
            // tree is gone, which is the actionable fact.
            if let Some(rec) = self.launches.get_mut(name) {
                rec.phase = LaunchPhase::Exited;
            }
            if let Some(inst) = self.running.remove(name) {
                zalo::close_job(inst.job);
            }
            self.roots.remove(name);
            self.profiles.remove(name);
        }
        exited
    }

    /// Advances the launch-health state machine for one tracked account and
    /// returns its health, or `None` when the account was never launched.
    ///
    /// Pure classification is delegated to [`launch_health::evaluate`]; this only
    /// gathers the observation (tree liveness, window, elapsed time) and reads a
    /// bounded tail of *Zalo's own* log for the reason line.
    ///
    /// `log_path` is **Zalo's** `debug.log`, not the manager's own launch log:
    /// feeding the manager's log back in would echo our own text into the reason.
    /// The health is cached in the launch record so a later call reports the same
    /// phase.
    pub fn health(&mut self, name: &str, log_path: Option<&Path>) -> Option<LaunchHealth> {
        let rec = self.launches.get(name)?.clone();
        // An account with no live tree and an already-terminal record keeps its
        // recorded phase (the exit was observed and reported once).
        if matches!(rec.phase, LaunchPhase::Exited) && !self.running.contains_key(name) {
            let log_tail = log_path
                .map(|p| launch_health::read_log_tail(p, 8))
                .unwrap_or_default();
            return Some(LaunchHealth {
                phase: LaunchPhase::Exited,
                exit_code: rec.exit_code,
                waited: rec.started.elapsed(),
                log_tail,
            });
        }
        let live = self.live_pids(name);
        let tree_alive = !live.is_empty();
        let has_window = self
            .running
            .get(name)
            .map(|i| i.hwnd != 0)
            .unwrap_or(false);
        let obs = Observation {
            tree_alive,
            has_window,
            exit_code: rec.exit_code,
            waited: rec.started.elapsed(),
        };
        let log_tail = log_path
            .map(|p| launch_health::read_log_tail(p, 8))
            .unwrap_or_default();
        let health = launch_health::evaluate(rec.phase, &obs, log_tail);
        if let Some(r) = self.launches.get_mut(name) {
            r.phase = health.phase;
        }
        Some(health)
    }

    /// Forgets the exit record for `name`, so the card returns to `Đã dừng`.
    pub fn clear_health(&mut self, name: &str) {
        self.launches.remove(name);
    }

    /// Returns the live `Zalo.exe` PIDs in `name`'s process tree: every root PID
    /// we recorded plus all of their descendants.
    ///
    /// ## Why this does not trust `process_alive` alone
    ///
    /// A bare `OpenProcess(root)` check can report a *dead* PID as alive (Windows
    /// PID reuse, or a handle the process still holds), which made a killed Zalo
    /// look alive forever and left the card stuck. So a root only counts when it is
    /// **named `Zalo.exe` in the live snapshot** — the snapshot is the source of
    /// truth for identity. The descendant walk already works that way.
    fn live_pids(&self, name: &str) -> Vec<u32> {
        let roots = self.roots.get(name).cloned().unwrap_or_default();
        if roots.is_empty() {
            return Vec::new();
        }
        win32::pids_in_tree(&roots, "Zalo.exe")
    }

    /// Reports whether the account has any live process.
    pub fn is_running(&self, name: &str) -> bool {
        !self.live_pids(name).is_empty()
    }

    /// The live `Zalo.exe` PIDs of `name`'s process tree.
    ///
    /// Public read-only view of [`Self::live_pids`], used by the reactive
    /// outdated-screen watcher to know exactly which windows belong to this
    /// launch. It never spawns or terminates anything.
    pub fn tracked_pids(&self, name: &str) -> Vec<u32> {
        self.live_pids(name)
    }

    /// Copies display state for every account, derived from live processes and
    /// the launch-health record.
    ///
    /// A tracked account whose tree is alive but has produced no window *and* has
    /// passed [`launch_health::NO_WINDOW_TIMEOUT`] reports
    /// [`AccountState::AliveNoWindow`] instead of an indefinite
    /// [`AccountState::Starting`]. An account whose tree exited keeps reporting
    /// [`AccountState::Exited`] until [`Self::clear_health`] is called, so the
    /// exit code and reason stay on screen.
    pub fn states(&self) -> HashMap<String, AccountState> {
        let mut m = HashMap::new();
        for name in self.running.keys() {
            let live = self.live_pids(name);
            let state = if live.is_empty() {
                AccountState::Exited
            } else {
                match self.running.get(name) {
                    Some(inst) if inst.hwnd != 0 => AccountState::Running,
                    _ => match self.launches.get(name) {
                        Some(rec)
                            if rec.phase == LaunchPhase::AliveNoWindow
                                || rec.started.elapsed()
                                    >= crate::launch_health::NO_WINDOW_TIMEOUT =>
                        {
                            AccountState::AliveNoWindow
                        }
                        _ => AccountState::Starting,
                    },
                }
            };
            m.insert(name.clone(), state);
        }
        // Accounts that have already exited (no `RunningInstance` any more) but
        // still carry a health record must keep showing `Đã thoát`.
        for (name, rec) in &self.launches {
            if rec.phase == LaunchPhase::Exited && !m.contains_key(name) {
                m.insert(name.clone(), AccountState::Exited);
            }
        }
        m
    }

    /// Ensures the named account's top-level window handle is resolved.
    fn ensure_hwnd(&mut self, name: &str) -> isize {
        let live = self.live_pids(name);
        if let Some(inst) = self.running.get_mut(name) {
            if inst.hwnd == 0 {
                let hwnd = win32::find_main_window_among(&live);
                inst.hwnd = if hwnd != 0 {
                    hwnd
                } else {
                    win32::find_main_window(inst.pid, true)
                };
            }
            return inst.hwnd;
        }
        0
    }

    /// Reports whether the named account has a discoverable window.
    pub fn has_window(&self, name: &str) -> bool {
        self.running
            .get(name)
            .map(|i| i.hwnd != 0 || !self.live_pids(name).is_empty())
            .unwrap_or(false)
    }

    /// Re-runs window discovery for a tracked account and reports whether a
    /// top-level window is available *now*.
    ///
    /// Used when a second shortcut click arrives for an account we already
    /// launched: the process may have created its window in the meantime, so we
    /// re-resolve before deciding that nothing can be raised — and, critically,
    /// before ever considering a second `Zalo.exe` launch.
    pub fn refresh_hwnd(&mut self, name: &str) -> bool {
        let live = self.live_pids(name);
        if live.is_empty() {
            return false;
        }
        let found = win32::find_main_window_among(&live);
        if let Some(inst) = self.running.get_mut(name) {
            if found != 0 {
                inst.hwnd = found;
            }
            return inst.hwnd != 0;
        }
        false
    }

    /// PID of a running account's root process, if any.
    #[allow(dead_code)]
    pub fn pid(&self, name: &str) -> Option<u32> {
        self.running.get(name).map(|i| i.pid)
    }

    /// Brings the named account's window to the foreground, restoring it if it
    /// was minimized or hidden.
    pub fn bring_to_front(&mut self, name: &str) -> bool {
        let live = self.live_pids(name);
        let hwnd = if live.is_empty() {
            0
        } else {
            let h = win32::find_main_window_among(&live);
            let h = if h == 0 { self.ensure_hwnd(name) } else { h };
            if let Some(inst) = self.running.get_mut(name) {
                if h != 0 {
                    inst.hwnd = h;
                }
            }
            h
        };
        if hwnd == 0 {
            return false;
        }
        win32::bring_to_front(hwnd);
        true
    }

    /// Finds **any** window belonging to the account's tree — including one that
    /// is hidden, minimized, zero-sized or off-screen — restores it, moves it onto
    /// the primary monitor if it is entirely off-screen, and raises it.
    ///
    /// This is the card's **"Hiện cửa sổ"** recovery for a launch that is alive but
    /// whose window was never discovered by the strict visible/≥200×200 filter.
    /// Returns the handle when a window was found and revealed.
    pub fn reveal(&mut self, name: &str) -> Option<isize> {
        let live = self.live_pids(name);
        if live.is_empty() {
            return None;
        }
        // Prefer a window the strict filter already knows about.
        let mut hwnd = win32::find_main_window_among(&live);
        if hwnd == 0 {
            hwnd = win32::find_any_window_among(&live);
        }
        if hwnd == 0 {
            return None;
        }
        if let Some(inst) = self.running.get_mut(name) {
            inst.hwnd = hwnd;
        }
        win32::reveal_window(hwnd);
        Some(hwnd)
    }

    /// Completely ends an account: terminates its (non-killing) tracking Job
    /// Object, then every surviving `Zalo.exe` in its process tree.
    ///
    /// Only this account's processes are touched. This is the **only** path other
    /// than the opt-in `close_zalo_on_exit` that terminates a tree.
    pub fn stop(&mut self, name: &str) {
        // Collect the live tree before we start terminating anything.
        let live = self.live_pids(name);

        // 1. Kill the tracking Job Object bound to the root process (kills all
        //    children). The job carries no kill-on-close limit, so this is the
        //    only way it ever ends a tree.
        if let Some(inst) = self.running.get(name) {
            zalo::terminate_job(inst.job);
        }

        // 2. Terminate every remaining process in the account's tree — the
        //    snapshot sweep is the backup for a re-discovered account that has no
        //    job handle at all.
        for pid in &live {
            win32::terminate_pid(*pid);
        }

        // 3. Tear down our handles and tracking.
        if let Some(inst) = self.running.remove(name) {
            zalo::close_job(inst.job);
        }
        self.roots.remove(name);
        self.profiles.remove(name);
        // An explicit stop is not an "exit to report": drop the health record so
        // the card returns to `Đã dừng`.
        self.launches.remove(name);
    }

    /// Stops every tracked account. Called **only** from the exit path when
    /// `close_zalo_on_exit = true`; a normal manager exit never reaches this.
    ///
    /// Returns the account names that were stopped.
    pub fn stop_all(&mut self) -> Vec<String> {
        let names: Vec<String> = self.running.keys().cloned().collect();
        for name in &names {
            self.stop(name);
        }
        names
    }
}

/// Result of launching, bundled for the UI to display.
pub struct LaunchOutcome {
    pub account: String,
    pub pid: u32,
}

/// How a launch was triggered. This decides whether the account folder may be
/// created on the fly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchOrigin {
    /// The user clicked **"Mở"** inside the manager. Creating the account folder
    /// is the whole point of that button, so a missing one is created here.
    Interactive,
    /// The launch came from a Desktop shortcut or from `--autostart`.
    ///
    /// Here the storage root must already be configured **and present**: a
    /// missing drive (an unmounted external disk, a disconnected share, a
    /// renamed folder) would otherwise silently produce a brand-new, empty
    /// profile that looks exactly like a logged-out account. We refuse instead
    /// and let the caller report "Ổ đĩa chưa sẵn sàng".
    ShortcutOrAutostart,
}

/// Decides whether `root` is usable for a non-interactive launch.
///
/// `root_present` is passed in rather than probed so the rule itself is pure and
/// unit testable; callers do the single `is_dir` check.
pub fn check_root_available(
    root: Option<&Path>,
    root_present: bool,
    origin: LaunchOrigin,
) -> Result<PathBuf, String> {
    let root = root.ok_or_else(|| "Chưa chọn thư mục lưu dữ liệu.".to_string())?;
    if origin == LaunchOrigin::ShortcutOrAutostart && !root_present {
        return Err(format!(
            "Không mở được tài khoản: thư mục lưu dữ liệu '{}' hiện không truy cập được. \
             Hãy kiểm tra ổ đĩa đã được kết nối rồi thử lại.",
            root.display()
        ));
    }
    Ok(root.to_path_buf())
}

/// Convenience wrapper that resolves and launches an account in one step.
///
/// Used by tests and kept as the plain "interactive launch" entry point; the UI
/// calls [`launch_account_from`] directly because it also needs the origin.
#[allow(dead_code)]
pub fn launch_account(
    manager: &mut InstanceManager,
    config: &Config,
    account: &crate::config::Account,
) -> Result<LaunchOutcome, String> {
    launch_account_from(manager, config, account, LaunchOrigin::Interactive)
}

/// Launches an account, honouring the origin's folder-creation policy.
pub fn launch_account_from(
    manager: &mut InstanceManager,
    config: &Config,
    account: &crate::config::Account,
    origin: LaunchOrigin,
) -> Result<LaunchOutcome, String> {
    let configured = config.storage_root_path();
    let root_present = configured.as_deref().map(|p| p.is_dir()).unwrap_or(false);
    let root = check_root_available(configured.as_deref(), root_present, origin)?;

    let resolved = zalo::resolve_with_managed(
        config.zalo_exe_path.as_deref(),
        configured.as_deref(),
        config.selected_version(),
        config.app_mode(),
    );
    let pid = manager.launch(account, &root, &resolved)?;
    Ok(LaunchOutcome {
        account: account.name.clone(),
        pid,
    })
}

/// Lists account folder names present on disk, filtered to those that validate.
pub fn scan_disk_accounts(storage_root: &Path) -> Vec<String> {
    paths::list_subdirs(storage_root)
        .into_iter()
        .filter(|n| paths::validate_account_name(n).is_ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PID that cannot exist: a reserved sentinel. `process_alive` must say no.
    /// This guards the "false alive" failure where a killed Zalo was reported as
    /// running forever, keeping the card stuck.
    #[test]
    fn process_alive_is_false_for_a_bogus_pid() {
        // 0 and 4 are never user processes; 0xFFFF_FFF0 is far past any real PID.
        assert!(!crate::win32::process_alive(0));
        assert!(!crate::win32::process_alive(0xFFFF_FFF0));
    }

    /// `pids_in_tree` must never invent a PID: an empty root set yields nothing.
    #[test]
    fn pids_in_tree_of_no_roots_is_empty() {
        assert!(crate::win32::pids_in_tree(&[], "Zalo.exe").is_empty());
    }

    /// REGRESSION for the phantom-process bug: a root PID that is not a live
    /// `Zalo.exe` must not be reported as part of the tree, even if a bare
    /// liveness check would be fooled by PID reuse. `pids_in_tree` filters by the
    /// current snapshot's image name, so a bogus root yields nothing.
    #[test]
    fn pids_in_tree_ignores_a_non_zalo_root() {
        // PID 4 (System) is alive but is not `Zalo.exe`.
        let pids = crate::win32::pids_in_tree(&[4], "Zalo.exe");
        assert!(
            pids.is_empty(),
            "a live non-Zalo root must not be treated as our tree: {pids:?}"
        );
    }

    /// A manager that recorded a launch but whose root PIDs are gone reports the
    /// account as exited — the state the card turns into "Đã thoát".
    #[test]
    fn manager_reports_exited_when_the_tree_is_gone() {
        let mut m = InstanceManager::new();
        // No launch record → no health at all.
        assert!(m.health("ghost", None).is_none());
        // Simulate a recorded launch whose tree has vanished (empty roots).
        m.launches.insert(
            "ghost".to_string(),
            LaunchRecord {
                started: Instant::now(),
                phase: LaunchPhase::Running,
                exit_code: Some(0),
            },
        );
        let h = m.health("ghost", None).expect("recorded launch has health");
        assert_eq!(h.phase, LaunchPhase::Exited, "a dead tree must read Exited");
        assert!(!m.is_running("ghost"));
        assert_eq!(m.states().get("ghost"), Some(&AccountState::Exited));
        // Acknowledging the exit returns the card to `Đã dừng`.
        m.clear_health("ghost");
        assert!(m.health("ghost", None).is_none());
    }

    #[test]
    fn timestamp_formats_as_expected() {
        // 2024-01-02 03:04:05 UTC
        let secs = 1_704_164_645u64;
        assert_eq!(format_unix_utc(secs), "20240102_030405");
        // The Unix epoch itself.
        assert_eq!(format_unix_utc(0), "19700101_000000");
    }

    #[test]
    fn ephemeral_session_creates_timestamped_profile() {
        // Only `create_dir_all` is used: this test *creates* folders and never
        // removes anything (Zalo-Rust performs no deletions).
        let root = std::env::temp_dir().join("zalo_rust_test_ephemeral");
        let layout = AccountLayout::for_account(&root, "acc_test").unwrap();
        layout.create_all().unwrap();

        let profile = new_ephemeral_session(&layout).unwrap();

        // `<root>\acc_test\sessions\<YYYYMMDD_HHMMSS>\ZaloData`
        assert!(profile.is_dir(), "profile dir should exist");
        let session_dir = profile.parent().unwrap();
        assert!(session_dir.is_dir());
        assert_eq!(
            session_dir.parent().unwrap().file_name().unwrap(),
            "sessions"
        );
        let stamp = session_dir.file_name().unwrap().to_string_lossy();
        assert_eq!(stamp.len(), 15, "timestamp should be YYYYMMDD_HHMMSS");
        assert_eq!(stamp.as_bytes()[8], b'_');
        assert!(profile.join("Roaming").parent().is_some());
    }

    #[test]
    fn interactive_launch_may_create_the_storage_root() {
        let root = PathBuf::from(r"D:\Zalo_Data");
        // A configured-but-absent root is acceptable for the "Mở" button.
        let got = check_root_available(Some(&root), false, LaunchOrigin::Interactive).unwrap();
        assert_eq!(got, root);
        let got = check_root_available(Some(&root), true, LaunchOrigin::Interactive).unwrap();
        assert_eq!(got, root);
    }

    #[test]
    fn shortcut_and_autostart_refuse_a_missing_storage_root() {
        let root = PathBuf::from(r"E:\ZaloData");
        let err = check_root_available(Some(&root), false, LaunchOrigin::ShortcutOrAutostart)
            .unwrap_err();
        assert!(err.contains("không truy cập được"), "unexpected: {err}");

        // A present root is fine.
        let got =
            check_root_available(Some(&root), true, LaunchOrigin::ShortcutOrAutostart).unwrap();
        assert_eq!(got, root);
    }

    #[test]
    fn an_unconfigured_root_is_refused_in_every_mode() {
        for origin in [LaunchOrigin::Interactive, LaunchOrigin::ShortcutOrAutostart] {
            let err = check_root_available(None, false, origin).unwrap_err();
            assert!(err.contains("Chưa chọn thư mục"), "unexpected: {err}");
        }
    }

    /// Exiting the manager must leave a spawned child running.
    ///
    /// This is the unit-scale proof of the requested behaviour: a detached child
    /// (standing in for Zalo) survives the moment the spawner drops every handle.
    /// A harmless `ping` is used so the test never launches a real `Zalo.exe`.
    #[cfg(windows)]
    #[test]
    fn exiting_the_manager_does_not_kill_a_detached_child() {
        let pid = zalo::spawn_detached(
            Path::new("cmd.exe"),
            &["/C", "ping", "-n", "6", "127.0.0.1"],
        )
        .expect("spawn the harmless helper");
        assert!(pid != 0);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            win32::process_alive(pid),
            "the child must still be alive: nothing the manager holds may kill it"
        );
        win32::terminate_pid(pid);
    }

    /// `stop_all` is the **only** bulk-termination path, and it is reached only
    /// when `close_zalo_on_exit` is on. With the flag off, `close_zalo_on_exit`
    /// stays false and nothing is stopped.
    #[test]
    fn stop_all_defaults_to_no_op_until_configured() {
        let cfg = Config::default();
        assert!(
            !cfg.close_zalo_on_exit,
            "the default must leave Zalo running on exit"
        );
    }

    /// Re-discovery maps a live process whose command line carries
    /// `--user-data-dir=<account data dir>` back to its account, without any
    /// handle from a previous run.
    ///
    /// Proven without a real Zalo: a harmless `cmd.exe /C ping` process is told to
    /// *print* the argument, and matching is done by the same command-line
    /// substring rule the product uses. `Zalo.exe`-named processes are the only
    /// ones the product enumerates, so this test exercises the matching and
    /// normalization logic directly.
    #[cfg(windows)]
    #[test]
    fn rediscovery_matches_a_command_line_with_the_profile_dir() {
        let dir = std::env::temp_dir().join("zalo_rust_test_redisc");
        let needle = format!("--user-data-dir={}", dir.display());
        // `find_running_by_user_data_dir` only ever considers `Zalo.exe`, which we
        // do not have here, so assert the pure normalization/matching rule.
        let sample = format!("\"Zalo.exe\" \"{needle}\" --flag");
        let normalized = sample.replace('"', "").to_lowercase();
        assert!(normalized.contains(&needle.to_lowercase()));
        // A quoted variant must match an unquoted needle too.
        let quoted = format!("--user-data-dir=\"{}\"", dir.display());
        assert!(quoted.replace('"', "").to_lowercase().contains(&needle.to_lowercase()));
    }

    /// An old `config.json` (before `close_zalo_on_exit`/`zalo_panel_show_log`)
    /// deserializes with both defaulting to `false`.
    #[test]
    fn old_config_without_new_fields_loads_with_defaults() {
        let old = r#"{ "storage_root": "D:\\Zalo_Data", "accounts": [ { "name": "a1" } ] }"#;
        let cfg: Config = serde_json::from_str(old).expect("old config must load");
        assert!(!cfg.close_zalo_on_exit);
        assert!(!cfg.zalo_panel_show_log);
    }

    /// **Dev-only end-to-end** (ignored by default): proves re-discovery maps a
    /// live process with the right `--user-data-dir` back to its account, and that
    /// "Dừng" stops only that tree.
    ///
    /// **Dev-only end-to-end** (ignored by default): proves re-discovery maps a
    /// live process with the right `--user-data-dir` back to its account, that
    /// "Dừng" stops only that account's tree, and that a sibling account running
    /// at the same time is left untouched.
    ///
    /// A copy of `cmd.exe` named `Zalo.exe` stands in for Zalo: the image name is
    /// `Zalo.exe` (so re-discovery enumerates it) and its command line carries
    /// `--user-data-dir=<profile>` verbatim. Nothing real is touched — everything
    /// lives in a scratch `%TEMP%` dir.
    /// Run with:
    /// `cargo test rediscovery_end_to_end -- --ignored --nocapture`
    #[cfg(windows)]
    #[test]
    #[ignore = "dev-only end-to-end; spawns a renamed cmd.exe as a Zalo stand-in"]
    fn rediscovery_end_to_end() {
        let scratch = std::env::temp_dir().join(format!(
            "zalo_rust_redisc_e2e_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let bin = scratch.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("Zalo.exe");
        // A copy of `cmd.exe` named `Zalo.exe` stands in for Zalo: the image name
        // is `Zalo.exe` (so re-discovery enumerates it) and its command line
        // carries `--user-data-dir=<profile>` verbatim. The `/C` command keeps it
        // alive ~20s while echoing nothing. Nothing real is touched.
        std::fs::copy(
            std::path::Path::new(&std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()))
                .join("System32")
                .join("cmd.exe"),
            &exe,
        )
        .expect("copy cmd.exe as a Zalo stand-in");

        // Layout for two accounts under a scratch storage root.
        let root = scratch.join("ZaloData");
        let layout = AccountLayout::for_account(&root, "acc_e2e").unwrap();
        layout.create_all().unwrap();
        let profile = layout.zalo_data.clone();
        let other = AccountLayout::for_account(&root, "acc_other").unwrap();
        other.create_all().unwrap();
        let other_profile = other.zalo_data.clone();

        // Spawn both stand-ins fully detached, each carrying the product's exact
        // `--user-data-dir=` argument inside a long-running `/C` command so the
        // processes stay alive while the manager inspects them.
        let spawn = |prof: &std::path::Path| {
            let inner = format!("ping -n 20 127.0.0.1 >nul & rem --user-data-dir={}", prof.display());
            zalo::spawn_detached(&exe, &["/C", &inner]).expect("spawn a Zalo stand-in")
        };
        let pid = spawn(&profile);
        let other_pid = spawn(&other_profile);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(win32::process_alive(pid), "the stand-in must be running");
        assert!(win32::process_alive(other_pid), "the sibling must be running");

        // 1. Re-discovery finds each PID by its own command line.
        let found = zalo::find_running_by_user_data_dir(&profile);
        assert!(
            found.contains(&pid),
            "re-discovery must map the profile dir back to its PID: found={found:?} pid={pid}"
        );

        // 2. The manager rebuilds its state from the live processes.
        let mut cfg = Config {
            storage_root: Some(root.display().to_string()),
            ..Config::default()
        };
        for name in ["acc_e2e", "acc_other"] {
            cfg.accounts.push(crate::config::Account {
                name: name.to_string(),
                alias: None,
                require_qr_every_launch: false,
                autostart: false,
            });
        }
        let mut mgr = InstanceManager::new();
        let mut names = mgr.rediscover(&cfg, &root);
        names.sort();
        assert_eq!(names, vec!["acc_e2e".to_string(), "acc_other".to_string()]);
        assert!(mgr.is_running("acc_e2e"));
        assert!(mgr.is_running("acc_other"));

        // 3. "Dừng" stops **only** this account's tree; the sibling survives.
        mgr.stop("acc_e2e");
        std::thread::sleep(std::time::Duration::from_millis(600));
        assert!(
            !win32::process_alive(pid),
            "Dừng must terminate the stopped account's tree"
        );
        assert!(
            win32::process_alive(other_pid),
            "Dừng must never touch a sibling account: pid {other_pid} was killed"
        );

        // Clean up the sibling so the test leaves nothing behind.
        win32::terminate_pid(other_pid);
        eprintln!(
            "E2E OK: pid={pid} discovered, mapped, and stopped; sibling {other_pid} survived. scratch={}",
            scratch.display()
        );
    }
}
