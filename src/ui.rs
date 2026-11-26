//! The eframe/egui application: a clean, standard Windows desktop dashboard.
//!
//! ## Layout
//!
//! * **Top toolbar** — the storage folder (with a picker), `+ Thêm tài khoản`,
//!   `Cấu hình Zalo.exe` and `Quét lại`.
//! * **Dashboard** — every account is rendered as a spacious card in a
//!   responsive grid (big circular avatar, live status badge, `Mở` / `Dừng`
//!   action buttons). Raw folder paths are never shown.
//! * **Modals** — `+ Thêm tài khoản` and `Cấu hình Zalo.exe` are centred popups
//!   inside the fixed canvas.
//!
//! ## Behaviour
//!
//! * `Mở` launches `Zalo.exe` with an isolated `--user-data-dir` (plus isolated
//!   `USERPROFILE` / `APPDATA` / `LOCALAPPDATA`), or a fresh timestamped
//!   `sessions\<YYYYMMDD_HHMMSS>\` folder when QR-every-launch mode is enabled,
//!   which always lands on the QUÉT MÃ QR screen.
//! * `Mở` on an account that is already running simply raises its window once.
//! * `Dừng` cleanly terminates the whole `Zalo.exe` process tree for that one
//!   account (Win32 Job Object plus a process-tree sweep), never other accounts.
//!
//! SAFETY: this file exposes no filesystem deletion of any kind. Accounts are
//! never removed programmatically.

use eframe::egui;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

/// The application's own build version, from `Cargo.toml`.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The UTC build timestamp, embedded by `build.rs`.
///
/// Shown in the window title so a user can tell at a glance whether a Frozen
/// reboot silently restored an older build.
pub const BUILD_STAMP: &str = env!("ZALO_RUST_BUILD_STAMP");

use crate::accounts::{self, AccountState, InstanceManager, LaunchOrigin};
use crate::app_install;
use crate::autostart;
use crate::autostart_plan::{self, AutoStep};
use crate::avatar::AvatarCache;
use crate::cli::Cli;
use crate::config::{Account, Config, ZaloAppMode};
use crate::ipc::{self, Request};
use crate::launch_guard::{self, PreflightDecision};
use crate::launch_log::DedupeLog;
use crate::paths::{self, AccountLayout};
use crate::portable;
use crate::shortcut;
use crate::ui_theme;
use crate::update::{self, Phase, UpdateEvent};
use crate::widgets::{self, CardAction};
use crate::zalo::{self, ExeSource};
use crate::zalo_version;

/// A slot the pipe-server thread uses to locate the egui context.
///
/// It exists because the server has to start *before* eframe creates the
/// context (a shortcut may arrive while the first instance is still booting),
/// yet the context is only available inside `ZaloApp::new`.
pub type WakeSlot = Arc<Mutex<Option<egui::Context>>>;

/// Asks the UI thread for a repaint, if it is already up.
pub fn wake(slot: &WakeSlot) {
    if let Ok(guard) = slot.lock() {
        if let Some(ctx) = guard.as_ref() {
            ctx.request_repaint();
        }
    }
}

/// Everything `main` hands to the application: the parsed command line and the
/// channels used by the helper threads.
pub struct Startup {
    pub cli: Cli,
    pub ipc_rx: Receiver<Request>,
    pub plan_tx: Sender<AutoStep>,
    pub plan_rx: Receiver<AutoStep>,
    pub wake_slot: WakeSlot,
}

/// Which modal dialog is currently open, and its transient input state.
#[derive(Debug, Clone, PartialEq)]
enum Dialog {
    None,
    AddAccount {
        input: String,
        require_qr: bool,
        error: String,
    },
    Settings {
        error: String,
        info: String,
    },
    /// The managed-Zalo panel: installed versions, update flow, config location.
    ZaloPanel {
        /// Lines collected from the worker (newest last), de-duplicated so a
        /// repeated event is one entry with a counter rather than a wall of text.
        log: DedupeLog,
        /// The latest official version reported by a check.
        latest: Option<String>,
        /// The current phase of the update flow.
        phase: Phase,
        /// The one-line detail under the phase.
        detail: String,
        /// Download bytes done / total.
        done: u64,
        total: u64,
        /// A fatal error message from the flow, if any.
        error: String,
        /// `true` while the collapsible log is expanded.
        log_open: bool,
        /// The version the user is about to install (for the confirm prompt).
        pending_install: Option<String>,
    },
}

/// Transient status line shown at the bottom of the window.
#[derive(Debug, Clone)]struct Toast {
    text: String,
    is_error: bool,
    frames_left: u32,
}

impl Toast {
    fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            frames_left: 260,
        }
    }
    fn err(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            frames_left: 320,
        }
    }
}

/// The mutable contents of the managed-Zalo panel, mirroring
/// [`Dialog::ZaloPanel`] so it can be edited without borrow conflicts.
#[derive(Debug, Clone, Default)]
struct PanelState {
    log: DedupeLog,
    latest: Option<String>,
    phase: Phase,
    detail: String,
    done: u64,
    total: u64,
    error: String,
    log_open: bool,
    pending_install: Option<String>,
}

/// The whole application state.
pub struct ZaloApp {
    config: Config,
    manager: InstanceManager,
    resolved_zalo: zalo::ResolvedZalo,
    active: Option<String>,
    dialog: Dialog,
    toast: Option<Toast>,
    /// Names shown in the dashboard.
    visible_accounts: Vec<String>,
    /// In-memory avatar texture cache.
    avatars: AvatarCache,

    /// The single-instance mutex guard. Held for the whole process lifetime;
    /// dropping it would let a second manager start.
    _single_instance: crate::win32::SingleInstance,

    /// Requests forwarded by other Zalo-Rust instances (shortcut clicks).
    ipc_rx: Receiver<Request>,
    /// Launches requested by the autostart worker thread.
    plan_rx: Receiver<AutoStep>,
    /// Filled in so the pipe thread can wake this UI immediately.
    wake_slot: WakeSlot,

    /// `true` while an `--autostart` plan is running.
    autostart_running: bool,
    /// `true` when the window should be minimized as soon as the plan is done
    /// (only set by `--autostart --minimized`).
    minimize_when_done: bool,
    /// `true` once the window has actually been minimized for this run.
    minimized_for_autostart: bool,

    /// Names already launched during *this* process' `--launch`/`--autostart`
    /// handling. Used only to stop a duplicate pipe delivery from spawning a
    /// second `Zalo.exe`; the manager's own running set stays authoritative.
    seen_launches: std::collections::HashSet<String>,

    /// `true` when Windows (Task Manager) has disabled our `Run` entry.
    autostart_disabled_by_windows: bool,
    /// A note to show once (for example "created from a development build").
    pending_note: Option<String>,

    /// The background update worker (network, download, install, smoke test).
    update_worker: update::UpdateWorker,
    /// Installed managed versions under `_App`, refreshed on demand.
    installed_versions: Vec<app_install::InstalledVersion>,
    /// A warning about the executable / config living on the system drive.
    drive_warning: Option<String>,
    /// `true` once the startup version check has been started for this run.
    version_check_started: bool,

    /// Where every launch attempt is recorded (next to config/exe). `None` when
    /// no writable location could be found; launches then proceed unlogged.
    launch_log_path: Option<std::path::PathBuf>,
    /// The latest launch health per account, refreshed every frame so the card
    /// can show a real reason instead of an indefinite "Đang khởi động".
    health: std::collections::HashMap<String, crate::launch_health::LaunchHealth>,

    /// The launch that is waiting for a pre-flight update to finish.
    ///
    /// Set when a click on **"Mở"** resolves to [`PreflightDecision::UpdateThenLaunch`];
    /// cleared (and the account launched) once the worker reports
    /// [`UpdateEvent::EnsureLatestDone`]. Held here rather than re-run, so the
    /// user gets exactly the account they asked for.
    pending_launch: Option<PendingLaunch>,
    /// `true` while the pre-flight is auto-updating before a launch. Drives the
    /// modal overlay and makes a second launch click wait its turn.
    preflight_busy: bool,
    /// The last failure that should offer a **Thử lại** button, with the account
    /// it belongs to. Cleared when the user retries or dismisses.
    retry_launch: Option<RetryLaunch>,

    /// The reactive outdated-screen watcher's reply channel, when one is armed.
    outdated_watch_rx: Option<Receiver<(String, LaunchOrigin, crate::outdated_watch::WatchOutcome)>>,
    /// `true` once the current watch has already triggered its single retry, so
    /// the prompt appearing again fails loudly instead of looping.
    outdated_watch_retried: bool,

    /// `true` once the one-time portable-mode offer has been accepted or
    /// dismissed for this session (so it never nags).
    portable_offer_dismissed: bool,
}

/// A launch held back until an automatic update finishes.
#[derive(Debug, Clone)]
struct PendingLaunch {
    /// The account to open once the update succeeds.
    account: String,
    /// How the launch was triggered, so the origin policy still applies.
    origin: LaunchOrigin,
}

/// A blocked launch, remembering enough to offer a one-click retry.
#[derive(Debug, Clone)]
struct RetryLaunch {
    account: String,
    origin: LaunchOrigin,
    /// The Vietnamese reason shown to the user.
    reason: String,
}

/// The exact exe, arguments and environment redirections of a launch.
///
/// Built before the spawn so a launch failure still has full evidence to log.
#[derive(Debug, Clone, Default)]
struct LaunchDescription {
    exe: String,
    args: Vec<String>,
    env: Vec<(&'static str, String)>,
}

impl ZaloApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        startup: Startup,
        single_instance: crate::win32::SingleInstance,
    ) -> Self {
        ui_theme::install_fonts(&cc.egui_ctx);
        ui_theme::apply_style(&cc.egui_ctx);

        let mut config = Config::load();
        if config.schema_version == 0 {
            config.schema_version = 1;
        }
        // Resolve against the managed `_App` copies as well as the custom path.
        let root_for_resolve = config.storage_root_path();
        let resolved_zalo = zalo::resolve_with_managed(
            config.zalo_exe_path.as_deref(),
            root_for_resolve.as_deref(),
            config.selected_version(),
            config.app_mode(),
        );

        // Publish the context so the pipe thread can request repaints.
        if let Ok(mut slot) = startup.wake_slot.lock() {
            *slot = Some(cc.egui_ctx.clone());
        }

        let Startup {
            cli,
            ipc_rx,
            plan_tx,
            plan_rx,
            wake_slot,
        } = startup;

        let mut app = Self {
            config,
            manager: InstanceManager::new(),
            resolved_zalo,
            active: None,
            dialog: Dialog::None,
            toast: None,
            visible_accounts: Vec::new(),
            avatars: AvatarCache::new(),
            _single_instance: single_instance,
            ipc_rx,
            plan_rx,
            wake_slot,
            autostart_running: false,
            minimize_when_done: cli.minimized,
            minimized_for_autostart: false,
            seen_launches: std::collections::HashSet::new(),
            autostart_disabled_by_windows: false,
            pending_note: None,
            update_worker: update::UpdateWorker::spawn(),
            installed_versions: Vec::new(),
            drive_warning: None,
            version_check_started: false,
            launch_log_path: crate::launch_log::log_path(Config::config_path().as_deref()),
            health: std::collections::HashMap::new(),
            pending_launch: None,
            preflight_busy: false,
            retry_launch: None,
            outdated_watch_rx: None,
            outdated_watch_retried: false,
            portable_offer_dismissed: false,
        };

        app.refresh_accounts();
        app.active = app.visible_accounts.first().cloned();
        if app.config.storage_root.is_none() {
            app.toast = Some(Toast::ok("Chọn thư mục lưu dữ liệu để bắt đầu."));
        }

        // Managed Zalo: scan the installed versions and resolve against them,
        // then work out whether the exe or the config sits on the system drive.
        app.refresh_zalo_state();

        // Re-discover Zalo processes that were left running by a previous
        // manager session (the manager no longer kills them on exit). This runs
        // *before* `apply_startup`, so a `--launch`/`--autostart` for an account
        // that is already running raises its window instead of spawning a
        // duplicate `Zalo.exe`.
        app.rediscover_running();

        // The registry entry is synced on startup so a moved or upgraded
        // installation never leaves a stale path behind. This is a one-time
        // call, never per frame. A failure is not fatal: `sync_autostart_registry`
        // records the Task Manager warning state it can read, and the user sees
        // any real problem the next time they toggle a checkbox.
        let _ = app.sync_autostart_registry(true);

        // Apply the command line.
        app.apply_startup(cli, plan_tx);
        app
    }

    /// Applies `--launch` and `--autostart` exactly once, at startup.
    fn apply_startup(&mut self, cli: Cli, plan_tx: Sender<AutoStep>) {
        if let Some(name) = cli.launch.clone() {
            // The name was validated during parsing; re-validating here keeps
            // the "validate everywhere" rule intact for CLI-sourced values.
            if paths::validate_account_name(&name).is_err() {
                self.set_status(false, "Tên tài khoản từ shortcut không hợp lệ.");
            } else if self.config.find(&name).is_none() {
                self.set_status(
                    false,
                    format!("Không tìm thấy tài khoản '{name}' trong Zalo-Rust."),
                );
            } else {
                self.open_account_from(&name, LaunchOrigin::ShortcutOrAutostart);
            }
        }

        if cli.autostart {
            let accounts: Vec<String> = self
                .config
                .autostart_accounts()
                .into_iter()
                .map(|a| a.name)
                .collect();

            if accounts.is_empty() {
                self.set_status(false, "Chưa tài khoản nào được bật tự mở cùng Windows.");
            } else {
                self.autostart_running = true;
                self.set_status(
                    true,
                    format!(
                        "Tự mở {} tài khoản sau khi đăng nhập Windows...",
                        accounts.len()
                    ),
                );
                let wake_slot = self.wake_slot.clone();
                autostart_plan::spawn(
                    accounts,
                    plan_tx,
                    move || wake(&wake_slot),
                    || {
                        // Asked on every step so a drive that finishes mounting
                        // inside the retry window is picked up automatically.
                        Config::load()
                            .storage_root_path()
                            .map(|p| p.is_dir())
                            .unwrap_or(false)
                    },
                );
            }
        }
    }

    /// Reconciles in-memory accounts with the config and the on-disk folders.
    fn refresh_accounts(&mut self) {
        if let Some(root) = self.config.storage_root_path() {
            for name in accounts::scan_disk_accounts(&root) {
                if !self.config.has_account(&name) {
                    self.config.accounts.push(Account {
                        name,
                        alias: None,
                        require_qr_every_launch: false,
                        autostart: false,
                    });
                }
            }
        }

        self.visible_accounts = self
            .config
            .accounts
            .iter()
            .map(|a| a.name.clone())
            .collect();
        self.visible_accounts
            .sort_by_key(|a| a.to_ascii_lowercase());

        let _ = self.config.save();

        if let Some(active) = &self.active {
            if !self.visible_accounts.contains(active) {
                self.active = self.visible_accounts.first().cloned();
            }
        }
    }

    fn persist(&mut self) {
        if let Err(e) = self.config.save() {
            self.toast = Some(Toast::err(format!("Không lưu được cấu hình: {e}")));
        }
    }

    /// Rebuilds running state from Zalo processes left over from a previous run.
    ///
    /// Safe and read-only: nothing is spawned and nothing is terminated. If an
    /// account's Zalo is already running, its card shows *Đang chạy* without a
    /// relaunch.
    fn rediscover_running(&mut self) {
        let Some(root) = self.config.storage_root_path() else {
            return;
        };
        let found = self.manager.rediscover(&self.config, &root);
        if !found.is_empty() {
            self.set_status(
                true,
                format!(
                    "Đã nhận diện {} tài khoản Zalo đang chạy sẵn.",
                    found.len()
                ),
            );
        }
        if !self.manager.partial_rediscovery().is_empty() {
            let missing = self.manager.partial_rediscovery().join(", ");
            self.set_status(
                false,
                format!(
                    "Chỉ nhận diện một phần: không đọc được tham số của Zalo đang chạy ({missing})."
                ),
            );
        }
    }

    /// The exit path: terminate managed Zalo trees **only** when the user opted
    /// in with `close_zalo_on_exit`.
    ///
    /// The default (`false`) exits cleanly and leaves Zalo running — the manager
    /// is a launcher/monitor, not an owner of the user's chats.
    fn close_zalo_children_if_configured(&mut self) {
        if self.config.close_zalo_on_exit {
            // The user opted in: end every tracked Zalo tree before the manager
            // goes away. With the default (`false`) this is never reached.
            let _ = self.manager.stop_all();
        }
    }

    /// Re-resolves Zalo.exe, honouring managed `_App` copies and the mode.
    fn re_resolve_zalo(&mut self) {
        let root = self.config.storage_root_path();
        self.resolved_zalo = zalo::resolve_with_managed(
            self.config.zalo_exe_path.as_deref(),
            root.as_deref(),
            self.config.selected_version(),
            self.config.app_mode(),
        );
    }

    /// Refreshes every managed-Zalo-derived piece of UI state: the installed
    /// versions, the resolved executable, and the system-drive warning.
    ///
    /// Cheap and read-only; called on startup and after any install/pick.
    fn refresh_zalo_state(&mut self) {
        self.installed_versions = self
            .config
            .storage_root_path()
            .map(|r| app_install::scan_installed(&r))
            .unwrap_or_default();
        self.re_resolve_zalo();

        let exe = std::env::current_exe().ok();
        let cfg = Config::config_path();
        self.drive_warning =
            portable::system_drive_warning(exe.as_deref(), cfg.as_deref());
    }

    /// Sends a command to the update worker and opens the Zalo panel so the
    /// progress is visible immediately.
    fn start_update_command(&mut self, cmd: update::UpdateCommand) {
        self.update_worker.send(cmd);
    }

    /// The root storage folder, or a user-facing error string.
    fn require_storage_root(&mut self) -> Option<std::path::PathBuf> {
        match self.config.storage_root_path() {
            Some(p) if p.is_dir() => Some(p),
            Some(_) => {
                self.set_status(false, "Thư mục lưu dữ liệu không tồn tại. Hãy chọn lại.");
                None
            }
            None => {
                self.set_status(false, "Hãy chọn thư mục lưu dữ liệu trước.");
                None
            }
        }
    }

    fn set_status(&mut self, ok: bool, msg: impl Into<String>) {
        self.toast = Some(if ok { Toast::ok(msg) } else { Toast::err(msg) });
    }

    /// Opens the account: launches `Zalo.exe` if it is not running, otherwise
    /// performs a one-shot raise of its window (interactive origin).
    fn open_account(&mut self, name: &str) {
        self.open_account_from(name, LaunchOrigin::Interactive);
    }

    /// Opens the account, honouring the origin's folder-creation policy.
    ///
    /// * The account must exist in the config.
    /// * Already running → raise its window once; never spawn a second process.
    /// * Otherwise → run the version pre-flight, then launch through the shared
    ///   `accounts::launch_account_from` path, so shortcut and autostart launches
    ///   obey the "the storage root must already exist" rule.
    fn open_account_from(&mut self, name: &str, origin: LaunchOrigin) {
        // Validate the account exists before doing anything (the actual launch
        // re-resolves it, so the clone is only a guard here).
        if self.config.find(name).is_none() {
            self.set_status(false, "Không tìm thấy tài khoản.");
            return;
        }

        // Already running → raise its window (one-shot activation).
        //
        // A second shortcut click can arrive while the first launch is still
        // creating its window, so the handle is re-resolved once before we
        // conclude that nothing can be raised. We only ever *raise*; we never
        // spawn a duplicate `Zalo.exe`.
        if self.manager.is_running(name) {
            self.active = Some(name.to_string());
            if self.manager.bring_to_front(name) || self.manager.refresh_hwnd(name) {
                if origin == LaunchOrigin::Interactive {
                    self.set_status(true, format!("Đã đưa cửa sổ '{name}' lên trước."));
                }
                return;
            }
            if origin == LaunchOrigin::Interactive {
                self.set_status(
                    false,
                    "Cửa sổ chưa sẵn sàng. Vui lòng thử lại sau giây lát.",
                );
            }
            return;
        }

        // A pre-flight update is already running: this click queues behind it,
        // pointing the single post-update launch at this account.
        if self.preflight_busy {
            self.pending_launch = Some(PendingLaunch {
                account: name.to_string(),
                origin,
            });
            if origin == LaunchOrigin::Interactive {
                self.set_status(
                    true,
                    "Đang cập nhật Zalo; tài khoản sẽ tự mở ngay khi xong.",
                );
            }
            return;
        }

        // The version pre-flight: decide whether the resolved installation may be
        // launched as-is, must be updated first, or is blocked.
        match self.preflight_decision() {
            PreflightDecision::Launch { version, .. } => {
                self.launch_now(name, origin, Some(version));
            }
            PreflightDecision::LaunchWithToast {
                version,
                toast,
                ..
            } => {
                self.pending_note = Some(toast);
                self.launch_now(name, origin, Some(version));
            }
            PreflightDecision::UpdateThenLaunch {
                current,
                latest,
                reason,
            } => {
                // The user can turn automatic pre-flight updates off in the
                // config; then a launch that would run an outdated build is
                // blocked with a clear pointer to the manual "Cập nhật Zalo"
                // button instead of updating silently.
                if !self.config.auto_update_on_outdated {
                    self.block_launch(
                        name,
                        origin,
                        format!(
                            "Bản Zalo hiện tại đã cũ ({}) và chế độ tự cập nhật đang tắt. \
                             Hãy bấm “Cập nhật Zalo” ở bảng Zalo trên cùng, rồi mở lại.",
                            reason.label()
                        ),
                    );
                    return;
                }
                let Some(root) = self.config.storage_root_path() else {
                    // `decide` only returns this when a root is configured, but
                    // never trust it blindly: a missing root is a clear block.
                    self.block_launch(
                        name,
                        origin,
                        "Chưa chọn thư mục lưu trữ nên không thể cập nhật. Hãy chọn thư mục \
                         lưu dữ liệu, rồi thử lại."
                            .to_string(),
                    );
                    return;
                };
                self.pending_launch = Some(PendingLaunch {
                    account: name.to_string(),
                    origin,
                });
                self.preflight_busy = true;
                self.retry_launch = None;
                self.push_panel_log(format!(
                    "Tự cập nhật trước khi mở '{name}' ({} → {latest}).",
                    current.as_deref().unwrap_or("(chưa có)")
                ));
                self.push_panel_log(format!("Lý do: {}", reason.label()));
                self.start_update_command(update::UpdateCommand::EnsureLatest {
                    storage_root: root,
                    current,
                    latest,
                });
                if origin == LaunchOrigin::Interactive {
                    self.set_status(
                        true,
                        "Đang cập nhật Zalo lên bản mới nhất trước khi mở...",
                    );
                }
            }
            PreflightDecision::Blocked { reason } => {
                self.block_launch(name, origin, reason);
            }
        }
    }

    /// Computes the pre-flight decision from the current config and on-disk state.
    ///
    /// Read-only. It never touches the network: it uses the resolved executable
    /// and the latest version already known to the panel (cached or freshly
    /// checked by the background check).
    fn preflight_decision(&self) -> PreflightDecision {
        let latest = self
            .panel_state()
            .and_then(|d| d.latest)
            .or_else(|| self.config.cached_latest().map(|s| s.to_string()));

        let candidate = source_candidate(&self.resolved_zalo);

        let chosen_version = candidate.version().map(|s| s.to_string());
        // `freshness_of` already does exactly this for a known version; it is
        // kept separate because the candidate version may be unknown and the
        // exact on-disk probe is only done for custom/auto candidates above.
        let freshness = launch_guard::freshness_of(chosen_version.as_deref(), latest.as_deref());

        // The stored custom path's own version, for the bypass toast.
        let custom_path_stored = self
            .config
            .zalo_exe_path
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let custom_version = self
            .config
            .zalo_exe_path
            .as_deref()
            .and_then(zalo::custom_exe_path)
            .map(|p| zalo_version::probe(&p))
            .and_then(|p| p.version);

        let managed_available = self
            .config
            .storage_root_path()
            .map(|r| !app_install::scan_installed(&r).is_empty())
            .unwrap_or(false);

        let can_update = self
            .config
            .storage_root_path()
            .map(|r| r.is_dir())
            .unwrap_or(false);

        // Computed before `latest` is moved into the struct below.
        let custom_is_outdated =
            launch_guard::custom_is_outdated(custom_version.as_deref(), latest.as_deref());

        launch_guard::decide(&launch_guard::PreflightInputs {
            candidate,
            freshness,
            latest,
            custom_path_stored,
            custom_is_outdated,
            managed_available,
            can_update,
        })
    }

    /// Launches the account now, using the shared launch path.
    fn launch_now(&mut self, name: &str, origin: LaunchOrigin, version: Option<String>) {
        let account = match self.config.find(name) {
            Some(a) => a.clone(),
            None => {
                self.set_status(false, "Không tìm thấy tài khoản.");
                return;
            }
        };
        // Record exactly what we are about to run, before we run it, so the log
        // has the exe/args/env even if the process never reports anything.
        let planned = self.describe_launch(&account.name);
        match accounts::launch_account_from(&mut self.manager, &self.config, &account, origin) {
            Ok(out) => {
                self.seen_launches.insert(out.account.clone());
                self.active = Some(out.account.clone());
                self.write_launch_log(&planned, Some(out.pid));
                if origin == LaunchOrigin::Interactive {
                    let v = version.unwrap_or_default();
                    let suffix = if v.is_empty() {
                        String::new()
                    } else {
                        format!(" · Zalo {v}")
                    };
                    self.set_status(
                        true,
                        format!("Đã khởi chạy '{}' (PID {}){suffix}.", out.account, out.pid),
                    );
                }
                // The reactive safety net: watch the fresh window for Zalo's own
                // "Yêu cầu cập nhật" prompt and recover once if it appears.
                self.spawn_outdated_watch(name.to_string(), origin);
            }
            Err(e) => {
                self.write_launch_log(&planned, None);
                self.set_status(false, e.clone());
                self.retry_launch = Some(RetryLaunch {
                    account: name.to_string(),
                    origin,
                    reason: e,
                });
            }
        }
    }

    /// Builds a human-readable description of the launch we are about to make:
    /// the resolved exe, the exact arguments and the environment redirections.
    ///
    /// Pure with respect to the manager (it re-resolves and reads the layout), so
    /// it can be called both before a spawn and for the "Chi tiết" panel.
    fn describe_launch(&self, account: &str) -> LaunchDescription {
        let root = self.config.storage_root_path();
        let resolved = zalo::resolve_with_managed(
            self.config.zalo_exe_path.as_deref(),
            root.as_deref(),
            self.config.selected_version(),
            self.config.app_mode(),
        );
        let exe = resolved
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(chưa tìm thấy Zalo.exe)".to_string());
        let mut args: Vec<String> = Vec::new();
        let mut env: Vec<(&'static str, String)> = Vec::new();
        if let Some(root) = root {
            if let Ok(layout) = AccountLayout::for_account(&root, account) {
                let profile = layout.zalo_data.clone();
                args.push(format!("--user-data-dir={}", profile.display()));
                env.push(("USERPROFILE", layout.root.display().to_string()));
                env.push(("APPDATA", layout.roaming.display().to_string()));
                env.push(("LOCALAPPDATA", layout.local.display().to_string()));
            }
        }
        LaunchDescription { exe, args, env }
    }

    /// Appends one launch (and, when the spawn failed, its outcome) to the log.
    fn write_launch_log(&mut self, desc: &LaunchDescription, pid: Option<u32>) {
        let Some(path) = self.launch_log_path.clone() else {
            return;
        };
        let account = self.active.clone().unwrap_or_default();
        let block = crate::launch_log::format_launch(
            &account,
            &desc.exe,
            &desc.args,
            &desc.env,
            pid,
        );
        let _ = crate::launch_log::append(&path, &block);
    }

    /// Appends one outcome line (exit / no-window) to the log for an account.
    fn write_outcome_log(&mut self, account: &str, reason: &str, log_tail: &[String]) {
        let Some(path) = self.launch_log_path.clone() else {
            return;
        };
        let block = crate::launch_log::format_outcome(account, reason, log_tail);
        let _ = crate::launch_log::append(&path, &block);
    }

    /// Path of the launched Zalo's own Chromium `debug.log`, if the folder can be
    /// determined.
    ///
    /// Zalo's inner `Zalo.exe` writes `debug.log` next to itself, so this looks in
    /// the folder of the exe that would actually be launched: a user-chosen
    /// `zalo_exe_path` when set, otherwise the best managed install.
    fn managed_debug_log(&self) -> Option<std::path::PathBuf> {
        // A custom exe wins when the mode selects it: the launch uses it, so its
        // `debug.log` is the one that explains the failure.
        if self.config.app_mode() == ZaloAppMode::Custom {
            if let Some(exe) = self
                .config
                .zalo_exe_path
                .as_deref()
                .and_then(zalo::custom_exe_path)
            {
                return exe.parent().map(|d| d.join("debug.log"));
            }
        }
        let root = self.config.storage_root_path()?;
        let (_, exe) = app_install::apply_best_managed(&root, self.config.selected_version())?;
        exe.parent().map(|d| d.join("debug.log"))
    }

    /// The most recent reason lines for the active account.
    ///
    /// Zalo's own `debug.log` is the only trustworthy reason source: it carries
    /// Chromium/Electron's own messages (including the concrete ICU-init failure of
    /// Step 0). The manager's own launch log is deliberately *not* consulted here —
    /// it is the file the outcome is written into, so reading it back would echo our
    /// own text into the reason. When Zalo left no log, no reason is claimed.
    fn recent_reason_lines(&self) -> Vec<String> {
        // Zalo's own `debug.log` is the only trustworthy *reason* source: it holds
        // Chromium/Electron's own messages. Prefer the most explanatory line it has.
        if let Some(p) = self.managed_debug_log() {
            if let Ok(text) = std::fs::read_to_string(&p) {
                if let Some(err) = crate::launch_health::chromium_error_line(&text) {
                    return vec![err];
                }
                let tail = crate::launch_health::tail_lines(&text, 8);
                if !tail.is_empty() {
                    return tail;
                }
            }
        }
        // Never fall back to our *own* launch log here: it is the file the outcome
        // is written into, so reading it back would echo our own text (and the
        // `appended:` lines) into the reason. An absent Zalo log means "no reason",
        // which the caller renders honestly.
        Vec::new()
    }

    /// Refreshes [`Self::health`] for every tracked account (once per frame).
    ///
    /// Also records a one-time outcome line when an account has just exited, so
    /// the failure is durably in the log with its reason.
    fn refresh_health(&mut self) {
        let names: Vec<String> = self
            .visible_accounts
            .iter()
            .cloned()
            .chain(self.manager.names())
            .collect();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        for name in names {
            if !seen.insert(name.clone()) {
                continue;
            }
            if self.config.find(&name).is_none() {
                continue;
            }
            let log_tail = self.recent_reason_lines();
            let zalo_log = self.managed_debug_log();
            if let Some(h) = self.manager.health(&name, zalo_log.as_deref()) {
                let was = self.health.get(&name).map(|h| h.phase);
                let now = h.phase;
                // Log **only on a transition** (never on a periodic refresh), so
                // the panel log stays signal, not noise. `AliveNoWindow` and
                // `Exited` are terminal enough to be worth a durable record.
                if was != Some(now) {
                    let pids = self.manager.tracked_pids(&name);
                    let line = crate::launch_log::format_transition(
                        &name,
                        was.map(|p| p.label()).unwrap_or("—"),
                        now.label(),
                        &pids,
                        &h.reason(),
                    );
                    self.push_panel_log(line);
                }
                if was != Some(now)
                    && matches!(
                        now,
                        crate::launch_health::LaunchPhase::Exited
                            | crate::launch_health::LaunchPhase::AliveNoWindow
                    )
                {
                    let reason = h.reason();
                    self.write_outcome_log(&name, &reason, &log_tail);
                }
                self.health.insert(name.clone(), h);
            } else {
                self.health.remove(&name);
            }
        }
        // Drop health for accounts no longer visible.
        self.health
            .retain(|k, _| self.visible_accounts.contains(k));
    }

    /// Blocks a launch with a clear reason and a retry affordance.
    fn block_launch(&mut self, name: &str, origin: LaunchOrigin, reason: String) {
        self.set_status(false, reason.clone());
        self.retry_launch = Some(RetryLaunch {
            account: name.to_string(),
            origin,
            reason,
        });
    }

    /// Retries the launch remembered in [`Self::retry_launch`].
    fn retry_last_launch(&mut self) {
        if let Some(r) = self.retry_launch.take() {
            self.open_account_from(&r.account, r.origin);
        }
    }

    /// Starts the reactive outdated-screen watcher for a just-launched account.
    ///
    /// Runs entirely on a worker thread. The watcher is read-only; if it finds
    /// the prompt it reports back so [`Self::recover_from_outdated`] can stop
    /// only that tracked instance, update, and relaunch once.
    fn spawn_outdated_watch(&mut self, account: String, origin: LaunchOrigin) {
        let pids = self.manager.tracked_pids(&account);
        if pids.is_empty() {
            return;
        }
        // The account's `%APPDATA%` is where Zalo's native logs live; the
        // watcher reads `<roaming>\ZaloData\{log.log,startup.log}` as its
        // primary signal.
        let roaming = self
            .config
            .storage_root_path()
            .and_then(|root| paths::AccountLayout::for_account(&root, &account).ok())
            .map(|l| l.roaming);
        let Some(roaming) = roaming else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("zalo-outdated-watch".to_string())
            .spawn(move || {
                let outcome = crate::outdated_watch::watch(&pids, &roaming);
                let _ = tx.send((account, origin, outcome));
            })
            .ok();
        self.outdated_watch_rx = Some(rx);
        self.outdated_watch_retried = false;
    }

    /// Polls the reactive watcher, if any, once per frame.
    fn poll_outdated_watch(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.outdated_watch_rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok((account, origin, outcome)) => {
                self.outdated_watch_rx = None;
                if let crate::outdated_watch::WatchOutcome::Outdated { matched } = outcome {
                    self.recover_from_outdated(&account, origin, &matched);
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(400));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.outdated_watch_rx = None;
            }
        }
    }

    /// Reacts to Zalo's own *"Yêu cầu cập nhật ứng dụng"* prompt.
    ///
    /// Stops **only** the tracked instance of `account`, then runs the managed
    /// update and relaunches the same account **once**. A second prompt after
    /// that single retry is a hard failure with a clear reason — the watcher
    /// never loops, never clicks *"Tải bản mới"*, and never lets Zalo's own
    /// updater run.
    fn recover_from_outdated(&mut self, account: &str, origin: LaunchOrigin, matched: &str) {
        if self.outdated_watch_retried {
            let reason = format!(
                "Zalo vẫn yêu cầu cập nhật sau khi đã tự cập nhật (\"{matched}\"). \
                 Hãy bấm “Cập nhật Zalo” trong bảng Zalo ở đầu cửa sổ, rồi thử lại."
            );
            self.block_launch(account, origin, reason);
            return;
        }
        self.outdated_watch_retried = true;

        let latest = self
            .panel_state()
            .and_then(|d| d.latest)
            .or_else(|| self.config.cached_latest().map(|s| s.to_string()));
        let Some(latest) = latest else {
            self.block_launch(
                account,
                origin,
                format!(
                    "Zalo báo cần cập nhật (\"{matched}\") nhưng chưa xác định được bản mới nhất. \
                     Hãy kiểm tra kết nối mạng rồi thử lại."
                ),
            );
            return;
        };
        let Some(root) = self.config.storage_root_path() else {
            self.block_launch(
                account,
                origin,
                "Zalo báo cần cập nhật nhưng chưa chọn thư mục lưu trữ.".to_string(),
            );
            return;
        };

        // Stop only this tracked tree. `stop` sweeps the recorded PIDs and their
        // descendants, never another account's processes.
        self.manager.stop(account);
        self.push_panel_log(format!(
            "Zalo báo “{matched}” cho '{account}'. Đang tự cập nhật lên {latest} rồi mở lại."
        ));
        if origin == LaunchOrigin::Interactive {
            self.set_status(
                true,
                format!("Zalo yêu cầu cập nhật. Đang tự cập nhật lên {latest}, sẽ mở lại..."),
            );
        }
        self.pending_launch = Some(PendingLaunch {
            account: account.to_string(),
            origin,
        });
        self.preflight_busy = true;
        let current = self
            .resolved_zalo
            .source
            .version()
            .map(|s| s.to_string());
        self.start_update_command(update::UpdateCommand::EnsureLatest {
            storage_root: root,
            current,
            latest,
        });
    }

    /// `true` when a `--launch` for this account has already been handled by
    /// this process, so a duplicate pipe delivery must not spawn a second Zalo.
    fn already_launched_here(&self, name: &str) -> bool {
        self.seen_launches.contains(name)
    }

    /// Completely ends the account's process tree.
    fn stop_account(&mut self, name: &str) {
        self.manager.stop(name);
        self.set_status(true, format!("Đã dừng hoàn toàn tài khoản '{name}'."));
    }

    fn open_root_folder(&mut self) {
        if let Some(root) = self.config.storage_root_path() {
            open_in_explorer(&root);
        }
    }

    /// Resolves the avatar image path for an account (auto-detected from the
    /// account's isolated Zalo profile).
    fn resolve_avatar_path(&self, name: &str) -> Option<std::path::PathBuf> {
        let root = self.config.storage_root_path()?;
        let layout = AccountLayout::for_account(&root, name).ok()?;
        zalo::find_cached_avatar(&layout)
    }

    /// Returns the egui texture for an account's avatar, decoding and caching it.
    fn avatar_texture(&mut self, ctx: &egui::Context, name: &str) -> Option<egui::TextureId> {
        let path = self.resolve_avatar_path(name)?;
        self.avatars.get(ctx, &path)
    }

    fn pick_storage_root(&mut self) {
        if let Some(dir) = rfd::FileDialog::new()
            .set_title("Chọn thư mục lưu dữ liệu cho Zalo-Rust")
            .pick_folder()
        {
            match paths::validate_storage_root(&dir) {
                Ok(()) => {
                    self.config.storage_root = Some(dir.display().to_string());
                    self.persist();
                    self.refresh_accounts();
                    self.set_status(true, format!("Đã chọn thư mục lưu: {}", dir.display()));
                }
                Err(e) => self.set_status(false, e),
            }
        }
    }

    fn pick_zalo_exe(&mut self) {
        if let Some(file) = rfd::FileDialog::new()
            .set_title("Chọn Zalo.exe")
            .add_filter("Zalo executable", &["exe"])
            .pick_file()
        {
            let name_ok = file
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("Zalo.exe"))
                .unwrap_or(false);
            if !name_ok {
                self.set_status(false, "Tệp đã chọn không phải là Zalo.exe.");
                return;
            }
            self.config.zalo_exe_path = Some(file.display().to_string());
            self.persist();
            self.re_resolve_zalo();
            self.set_status(true, format!("Đã đặt Zalo.exe: {}", file.display()));
        }
    }

    fn reset_zalo_auto(&mut self) {
        self.config.zalo_exe_path = None;
        self.persist();
        self.re_resolve_zalo();
        if self.resolved_zalo.is_found() {
            self.set_status(
                true,
                format!("Đã tự động dò: {}", self.resolved_zalo.display_path()),
            );
        } else {
            self.set_status(false, "Không tự dò được Zalo.exe mặc định.");
        }
    }

    /// Handles one card action for the named account.
    fn handle_card_action(&mut self, name: &str, action: CardAction) {
        match action {
            CardAction::Open => self.open_account(name),
            CardAction::Stop => self.stop_account(name),
            CardAction::Reveal => self.reveal_account(name),
            CardAction::ClearExit => {
                self.manager.clear_health(name);
                self.health.remove(name);
                self.set_status(true, format!("Đã xoá thông báo thoát của '{name}'."));
            }
            CardAction::CreateShortcut => self.create_shortcut(name),
            CardAction::ToggleAutostart(enabled) => self.set_account_autostart(name, enabled),
        }
    }

    /// Finds and reveals an account's window, moving it onto the primary monitor
    /// if it is hidden or off-screen.
    fn reveal_account(&mut self, name: &str) {
        match self.manager.reveal(name) {
            Some(_) => {
                if let Some(h) = self.health.get_mut(name) {
                    // A revealed window means the strict filter will find it next
                    // frame; surface that immediately.
                    h.phase = crate::launch_health::LaunchPhase::Running;
                }
                self.set_status(true, format!("Đã hiện cửa sổ của '{name}'."));
            }
            None => self.set_status(
                false,
                format!(
                    "Không tìm thấy cửa sổ nào của '{name}'. Zalo có thể đã treo — hãy bấm “Dừng” rồi mở lại."
                ),
            ),
        }
    }

    /// Creates (or refreshes) the Desktop shortcut for one account.
    ///
    /// The `.lnk` is written and then read back, so a silent failure — a COM
    /// error, a redirected Desktop, a locked file — always surfaces as an error
    /// toast instead of a shortcut that quietly does nothing.
    fn create_shortcut(&mut self, name: &str) {
        let alias = self
            .config
            .find(name)
            .map(|a| a.alias.clone())
            .unwrap_or(None);

        match shortcut::create_desktop_shortcut(name, alias.as_deref()) {
            Ok(created) => {
                let mut msg = format!("Đã tạo shortcut: {}", created.path.display());
                if created.is_dev_build {
                    // A shortcut pointing into `target\debug` breaks as soon as
                    // the folder is cleaned, so the user is told explicitly.
                    msg.push_str(
                        " (CẢNH BÁO: shortcut trỏ vào bản build phát triển trong thư mục \
                         'target'; hãy dùng bản đã cài đặt nếu muốn dùng lâu dài.)",
                    );
                }
                self.set_status(true, msg);
            }
            Err(e) => self.set_status(false, format!("Không tạo được shortcut: {e}")),
        }
    }

    /// Recreates every account's Desktop shortcut and the `HKCU\...\Run` value
    /// from the current (portable) config, on demand.
    ///
    /// This is the "Deep Freeze wiped my shortcuts" recovery button: everything
    /// under `C:` — Desktop shortcuts and the Run value — is lost on every Frozen
    /// reboot, but the portable config on the storage drive is not. One click
    /// rebuilds what the freshly reverted `C:` is missing.
    ///
    /// It never deletes: existing shortcuts are simply rewritten in place.
    fn recreate_shortcuts_and_autostart(&mut self) {
        let names: Vec<String> = self
            .config
            .accounts
            .iter()
            .map(|a| a.name.clone())
            .collect();
        let mut made = 0usize;
        let mut failed: Vec<String> = Vec::new();
        for name in &names {
            let alias = self.config.find(name).and_then(|a| a.alias.clone());
            match shortcut::create_desktop_shortcut(name, alias.as_deref()) {
                Ok(_) => made += 1,
                Err(e) => failed.push(format!("{name}: {e}")),
            }
        }

        // Re-apply the autostart Run value for the flagged accounts.
        let sync = self.sync_autostart_registry(false);

        if failed.is_empty() && sync.is_ok() {
            self.set_status(
                true,
                format!("Đã tạo lại {made} shortcut trên Desktop và mục khởi động cùng Windows."),
            );
        } else {
            let mut msg = format!("Đã tạo lại {made} shortcut.");
            if let Err(e) = sync {
                msg.push_str(&format!(" Lỗi mục khởi động: {e}."));
            }
            if !failed.is_empty() {
                msg.push_str(&format!(" Lỗi: {}.", failed.join("; ")));
            }
            self.set_status(false, msg);
        }
    }

    /// The one-time offer to switch to portable mode, shown when the executable
    /// already lives on a non-system drive and portable mode is not active.
    ///
    /// Returns `true` while the offer should be displayed; the caller renders it
    /// and calls [`Self::accept_portable_offer`] or
    /// [`Self::dismiss_portable_offer`].
    fn should_show_portable_offer(&self) -> bool {
        if self.portable_offer_dismissed {
            return false;
        }
        let exe = std::env::current_exe().ok();
        portable::should_offer_portable(exe.as_deref())
    }

    /// Accepts the portable offer: copies the config beside the executable.
    fn accept_portable_offer(&mut self) {
        self.enable_portable_mode();
        self.portable_offer_dismissed = true;
    }

    /// Dismisses the portable offer for this session (nothing is written).
    fn dismiss_portable_offer(&mut self) {
        self.portable_offer_dismissed = true;
    }

    /// Applies a new autostart value for one account.
    ///
    /// Order matters: the config is persisted **first**, and only then is the
    /// registry updated. If the registry refuses, the checkbox is reverted so
    /// the UI never claims something that is not true.
    fn set_account_autostart(&mut self, name: &str, enabled: bool) {
        let previous = match self.config.find(name) {
            Some(a) => a.autostart,
            None => {
                self.set_status(false, "Không tìm thấy tài khoản.");
                return;
            }
        };
        if previous == enabled {
            return;
        }

        if let Some(account) = self.config.account_mut(name) {
            account.autostart = enabled;
        }

        // 1. Persist the config.
        let save_result = self.config.save();

        // 2. Recompute and apply the single Run value.
        let sync_result = self.sync_autostart_registry(false);

        if save_result.is_err() || sync_result.is_err() {
            // Revert both the in-memory flag and the registry so the checkbox
            // always reflects reality.
            if let Some(account) = self.config.account_mut(name) {
                account.autostart = previous;
            }
            let _ = self.config.save();
            let _ = self.sync_autostart_registry(false);

            let reason = save_result
                .err()
                .map(|e| format!("không lưu được cấu hình: {e}"))
                .or_else(|| sync_result.err())
                .unwrap_or_else(|| "không rõ nguyên nhân".to_string());
            self.set_status(
                false,
                format!("Không đặt được tự mở cùng Windows ({reason})."),
            );
            return;
        }

        let count = self.config.autostart_accounts().len();
        if enabled {
            if count == 0 {
                self.set_status(true, "Đã tắt tự mở cùng Windows cho tài khoản này.");
            } else {
                self.set_status(
                    true,
                    format!("Đã bật tự mở cùng Windows cho '{name}' ({count} tài khoản)."),
                );
            }
        } else if count == 0 {
            self.set_status(
                true,
                "Đã tắt tự mở cùng Windows. Zalo-Rust sẽ không tự chạy khi đăng nhập.",
            );
        } else {
            self.set_status(
                true,
                format!("Đã tắt tự mở cho '{name}' (còn {count} tài khoản)."),
            );
        }

        // If Windows disabled our entry, say so — the feature is on from the
        // app's point of view but will not actually run at sign-in.
        if count > 0 && self.autostart_disabled_by_windows {
            self.set_status(
                false,
                "Lưu ý: mục khởi động của Zalo-Rust đã bị tắt trong Task Manager > Khởi động. \
                 Hãy bật lại trong Task Manager để tính năng hoạt động.",
            );
        }
    }

    /// Syncs the single `HKCU\...\Run\ZaloRust` value with the config.
    ///
    /// * At least one account flagged → write (or rewrite) the value, so a moved
    ///   or upgraded executable never leaves a stale path behind.
    /// * No account flagged → remove **only our own value**. This is the single
    ///   documented exception to the project's no-deletion rule.
    ///
    /// Never called from a per-frame path.
    fn sync_autostart_registry(&mut self, on_startup: bool) -> Result<(), String> {
        let flagged = self.config.autostart_accounts().len();

        let result = if flagged == 0 {
            autostart::register(None)
        } else {
            let exe = std::env::current_exe()
                .map_err(|e| format!("không xác định được đường dẫn Zalo-Rust: {e}"))?;
            autostart::register(Some(&autostart::build_run_command(&exe)))
        };

        // Refresh the "disabled in Task Manager" warning state.
        self.autostart_disabled_by_windows = autostart::is_disabled_by_windows().unwrap_or(false);

        if on_startup && flagged > 0 && self.autostart_disabled_by_windows {
            self.pending_note = Some(
                "Tự mở cùng Windows đã bị tắt trong Task Manager > Khởi động. \
                 Zalo-Rust sẽ không tự chạy khi đăng nhập cho tới khi bạn bật lại."
                    .to_string(),
            );
        }

        result
    }

    /// Consumes the forwarded requests from other instances (shortcut clicks).
    ///
    /// Called once per `update`; the channel is drained without blocking, so
    /// this costs nothing when nothing is pending.
    fn poll_forwarded_requests(&mut self) {
        for request in ipc::drain(&self.ipc_rx) {
            match request {
                Request::Launch(name) => {
                    // A repeated click for an account this process just launched
                    // is a *focus* request, never a second Zalo.
                    if self.already_launched_here(&name) && self.manager.is_running(&name) {
                        self.open_account_from(&name, LaunchOrigin::ShortcutOrAutostart);
                        continue;
                    }
                    self.open_account_from(&name, LaunchOrigin::ShortcutOrAutostart);
                }
                Request::Activate => {
                    if let Some(active) = self.active.clone() {
                        if self.manager.is_running(&active) {
                            self.manager.bring_to_front(&active);
                        }
                    }
                    // The window itself is raised by the requesting instance,
                    // which holds the foreground right. Nothing to do here.
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Managed Zalo (the `_App` folder)
    // -----------------------------------------------------------------------

    /// Drains the update worker's events into the panel, once per frame.
    ///
    /// Non-blocking: it only reads what has already arrived. When the flow is
    /// busy, a short repaint is requested so progress stays live.
    fn poll_update_worker(&mut self, ctx: &egui::Context) {
        let events = self.update_worker.drain();
        if events.is_empty() {
            return;
        }
        for event in events {
            match event {
                UpdateEvent::LatestVersion { version } => {
                    self.apply_latest_version(version);
                }
                UpdateEvent::CheckFailed { reason } => {
                    // A failed check updates the panel if it is open, and is
                    // otherwise only a log line; it never blocks or crashes.
                    self.set_status(true, format!("Chưa kiểm tra được bản mới: {reason}"));
                    self.push_panel_log(format!("Kiểm tra thất bại: {reason}"));
                    self.panel_set(|d| {
                        d.phase = Phase::Idle;
                        d.error = reason.clone();
                    });
                }
                UpdateEvent::Progress { done, total } => {
                    self.panel_set(|d| {
                        if total > 0 {
                            d.total = total;
                        }
                        // Drive the pure progress state machine: it clamps the
                        // fraction and tracks the byte counter for the bar.
                        let mut ps = update::ProgressState::new(d.total);
                        ps.done = d.done;
                        if !ps.add(done) {
                            return;
                        }
                        d.done = ps.done;
                        d.phase = Phase::Downloading;
                    });
                }
                UpdateEvent::Phase { phase, detail } => {
                    self.panel_set(|d| {
                        d.phase = phase.clone();
                        d.detail = detail.clone();
                    });
                    if phase == Phase::Downloading {
                        self.panel_set(|d| {
                            d.done = 0;
                        });
                    }
                }
                UpdateEvent::Log(line) => self.push_panel_log(line),
                UpdateEvent::Finished { version } => {
                    // Sanity line: the last download should have ended exactly
                    // on its expected size. Logged, never blocking.
                    if let Some(d) = self.panel_state() {
                        let ps = update::ProgressState {
                            total: d.total,
                            done: d.done,
                            cancelled: false,
                        };
                        if d.total > 0 && !ps.size_matches() {
                            self.push_panel_log(format!(
                                "Lưu ý: kích thước tải về ({}) khác dự kiến ({}).",
                                app_install::human_size(ps.done),
                                app_install::human_size(ps.total)
                            ));
                        }
                    }
                    self.on_update_finished(version);
                }
                UpdateEvent::EnsureLatestDone { version, updated } => {
                    self.preflight_busy = false;
                    let line = if updated {
                        format!("Đã tự cập nhật lên Zalo {version}.")
                    } else {
                        format!("Đã ở bản mới nhất Zalo {version}; không cần cập nhật.")
                    };
                    self.push_panel_log(line);
                    // The selection is switched only now, after a successful
                    // install, so a failed update never leaves a broken choice.
                    if updated {
                        self.config.zalo_version = Some(version.clone());
                        self.config.set_app_mode(crate::config::ZaloAppMode::Auto);
                        self.persist();
                    }
                    self.refresh_zalo_state();
                    self.panel_set(|d| {
                        if updated {
                            d.phase = Phase::Done;
                        }
                        d.detail = format!("Sẵn sàng dùng Zalo {version}.");
                        d.error = String::new();
                    });
                    // Release the launch that was waiting on this update.
                    if let Some(pending) = self.pending_launch.take() {
                        self.open_account_from(&pending.account, pending.origin);
                    }
                }
                UpdateEvent::Failed(msg) => {
                    self.panel_set(|d| {
                        d.phase = Phase::Failed;
                        d.error = msg.clone();
                    });
                    self.push_panel_log(format!("Lỗi: {msg}"));
                    self.set_status(false, msg.clone());
                    // A pre-flight update failed: the held launch is blocked with
                    // a retry button, never left pending forever.
                    self.preflight_busy = false;
                    if let Some(pending) = self.pending_launch.take() {
                        self.retry_launch = Some(RetryLaunch {
                            account: pending.account,
                            origin: pending.origin,
                            reason: msg,
                        });
                    }
                }
                UpdateEvent::Cancelled => {
                    self.panel_set(|d| {
                        d.phase = Phase::Idle;
                        d.error = String::new();
                        d.done = 0;
                    });
                    self.push_panel_log("Đã hủy.".to_string());
                    self.set_status(true, "Đã hủy thao tác cập nhật.");
                    // A cancelled pre-flight leaves the launch unanswered; drop it
                    // rather than launch an unknown state silently.
                    self.preflight_busy = false;
                    self.pending_launch = None;
                }
            }
        }
        let busy = self
            .panel_state()
            .map(|d| d.phase.is_busy())
            .unwrap_or(false);
        if busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    /// Applies a freshly discovered latest version and persists the check time.
    fn apply_latest_version(&mut self, version: String) {
        self.panel_set(|d| {
            d.latest = Some(version.clone());
            d.phase = Phase::Idle;
            d.detail = format!("Bản mới nhất: {version}");
        });
        self.push_panel_log(format!("Phiên bản mới nhất: {version}"));
        self.config.last_update_check = Some(update::now_stamp());
        // Cache the value with a timestamp so an offline launch can still use it.
        self.config
            .remember_latest(&version, update::now_unix_secs());
        self.persist();

        let installed = self
            .installed_versions
            .iter()
            .map(|v| v.version.clone())
            .collect::<Vec<_>>();
        if installed.iter().any(|v| v == &version) {
            self.set_status(true, format!("Zalo {version} đã được cài trên ổ đĩa lưu trữ."));
        } else {
            self.set_status(true, format!("Có bản Zalo mới: {version}."));
        }
    }

    /// Called when the worker reports the whole flow finished successfully.
    fn on_update_finished(&mut self, version: String) {
        // Only now is the selection switched, and only after everything passed.
        self.config.zalo_version = Some(version.clone());
        self.config.set_app_mode(crate::config::ZaloAppMode::Auto);
        self.persist();
        self.refresh_zalo_state();

        self.panel_set(|d| {
            d.phase = Phase::Done;
            d.detail = format!("Đã chọn Zalo {version}.");
            d.error = String::new();
        });
        self.push_panel_log(format!("Đã chọn Zalo {version}."));
        self.set_status(
            true,
            format!("Đã cài và chọn Zalo {version} trên ổ đĩa lưu trữ."),
        );
    }

    /// Appends a line to the panel log.
    ///
    /// The log de-duplicates consecutive identical entries (showing a counter)
    /// and is bounded, so a repeated status can never grow the dialog without
    /// limit. Callers are expected to log **only** transitions and errors — a
    /// periodic poll must log nothing at all.
    fn push_panel_log(&mut self, line: String) {
        self.panel_set(move |d| {
            d.log.push(line);
        });
    }

    /// Mutates the panel dialog state, creating it if it is not open.
    ///
    /// Keeps the panel visible while the worker is running, so a background
    /// event can always be shown even if the user closed the window.
    fn panel_set(&mut self, edit: impl FnOnce(&mut PanelState)) {
        let mut state = match &self.dialog {
            Dialog::ZaloPanel {
                log,
                latest,
                phase,
                detail,
                done,
                total,
                error,
                log_open,
                pending_install,
            } => PanelState {
                log: log.clone(),
                latest: latest.clone(),
                phase: phase.clone(),
                detail: detail.clone(),
                done: *done,
                total: *total,
                error: error.clone(),
                log_open: *log_open,
                pending_install: pending_install.clone(),
            },
            _ => PanelState::default(),
        };
        edit(&mut state);
        self.dialog = Dialog::ZaloPanel {
            log: state.log,
            latest: state.latest,
            phase: state.phase,
            detail: state.detail,
            done: state.done,
            total: state.total,
            error: state.error,
            log_open: state.log_open,
            pending_install: state.pending_install,
        };
    }

    /// Reads the panel state without mutating it.
    fn panel_state(&self) -> Option<PanelState> {
        match &self.dialog {
            Dialog::ZaloPanel {
                log,
                latest,
                phase,
                detail,
                done,
                total,
                error,
                log_open,
                pending_install,
            } => Some(PanelState {
                log: log.clone(),
                latest: latest.clone(),
                phase: phase.clone(),
                detail: detail.clone(),
                done: *done,
                total: *total,
                error: error.clone(),
                log_open: *log_open,
                pending_install: pending_install.clone(),
            }),
            _ => None,
        }
    }

    /// Opens the managed-Zalo panel.
    ///
    /// The detailed-log toggle is seeded from `config.zalo_panel_show_log`, so the
    /// dialog stays compact by default and remembers the user's choice.
    fn open_zalo_panel(&mut self) {
        self.refresh_zalo_state();
        let log_open = self.config.zalo_panel_show_log;
        self.dialog = Dialog::ZaloPanel {
            log: DedupeLog::default(),
            latest: None,
            phase: Phase::Idle,
            detail: String::new(),
            done: 0,
            total: 0,
            error: String::new(),
            log_open,
            pending_install: None,
        };
    }

    /// Persists the detailed-log toggle in `config.json` and mirrors it onto the
    /// open panel, so the choice survives a restart.
    fn set_panel_log_visible(&mut self, visible: bool) {
        self.config.zalo_panel_show_log = visible;
        let _ = self.config.save();
        if let Dialog::ZaloPanel { log_open, .. } = &mut self.dialog {
            *log_open = visible;
        }
    }

    /// Starts the background version check, unless it already ran this session.
    ///
    /// Called at most once per process, only when `update_check_enabled` is on
    /// and a check has not run in the last few hours.
    fn maybe_start_version_check(&mut self) {
        if self.version_check_started || !self.config.update_check_enabled {
            return;
        }
        self.version_check_started = true;

        // Seed the panel from the cache so a launch before the check answers
        // still knows the latest version (and stays usable offline). The cached
        // value is reused for `update::LATEST_CACHE_SECS`; after that the
        // network is asked again.
        let now = update::now_unix_secs();
        if self.config.latest_cache_is_fresh(now) {
            if let Some(cached) = self.config.cached_latest().map(|s| s.to_string()) {
                self.panel_set(|d| {
                    if d.latest.is_none() {
                        d.latest = Some(cached.clone());
                        d.detail = format!("Bản mới nhất (đã lưu): {cached}");
                    }
                });
            }
        }

        self.start_update_command(update::UpdateCommand::CheckVersion);
    }

    /// Runs the version check now (manual button).
    fn check_now(&mut self) {
        self.push_panel_log("Đang kiểm tra phiên bản mới...".to_string());
        self.panel_set(|d| {
            d.phase = Phase::CheckingVersion;
            d.detail = "Đang hỏi máy chủ Zalo...".to_string();
            d.error = String::new();
        });
        self.start_update_command(update::UpdateCommand::CheckVersion);
    }

    /// Installs a specific version, after a confirmation the UI has shown.
    fn install_version(&mut self, version: &str) {
        let Some(root) = self.require_storage_root() else {
            return;
        };
        if let Err(e) = app_install::validate_version(version) {
            self.set_status(false, e);
            return;
        }
        self.panel_set(|d| {
            d.phase = Phase::Downloading;
            d.detail = format!("Đang chuẩn bị cài Zalo {version}...");
            d.error = String::new();
            d.done = 0;
            d.total = 0;
        });
        self.start_update_command(update::UpdateCommand::Install {
            storage_root: root,
            version: version.to_string(),
        });
    }

    /// Guided install from a user-picked `ZaloSetup-x64-*.exe` file.
    fn install_from_picked_file(&mut self) {
        let Some(root) = self.require_storage_root() else {
            return;
        };
        let Some(file) = rfd::FileDialog::new()
            .set_title("Chọn tệp ZaloSetup-x64-*.exe có sẵn")
            .add_filter("Zalo installer", &["exe"])
            .pick_file()
        else {
            return;
        };

        // Derive the version from the file name and validate the name shape.
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let version = update::validate_installer_file_name(&name);
        let version = match version {
            Ok(v) => v,
            Err(e) => {
                self.set_status(false, e);
                return;
            }
        };

        self.panel_set(|d| {
            d.phase = Phase::VerifyingSignature;
            d.detail = format!("Đang kiểm tra tệp có sẵn (Zalo {version})...");
            d.error = String::new();
            d.done = 0;
            d.total = 0;
        });
        self.start_update_command(update::UpdateCommand::InstallFromFile {
            storage_root: root,
            path: file,
            version,
        });
    }

    /// Cancels a running update flow.
    fn cancel_update(&mut self) {
        // The panel tracks progress as a pure state machine; cancelling it makes
        // the recorded state consistent with the worker stopping.
        if let Some(d) = self.panel_state() {
            let mut ps = update::ProgressState {
                total: d.total,
                done: d.done,
                cancelled: false,
            };
            ps.cancel();
        }
        self.start_update_command(update::UpdateCommand::Cancel);
    }

    /// Switches the selected managed version (rollback / forward).
    fn select_managed_version(&mut self, version: &str) {
        if let Err(e) = app_install::validate_version(version) {
            self.set_status(false, e);
            return;
        }
        // Never change the version while accounts are running: their Zalo.exe
        // files must not move underneath them.
        let running = self
            .visible_accounts
            .iter()
            .any(|n| self.manager.is_running(n));
        if running {
            self.set_status(
                false,
                "Hãy dừng tất cả tài khoản Zalo trước khi đổi phiên bản.",
            );
            return;
        }
        self.config.zalo_version = Some(version.to_string());
        self.config.set_app_mode(crate::config::ZaloAppMode::Auto);
        self.persist();
        self.refresh_zalo_state();
        self.set_status(true, format!("Đã chọn Zalo {version}."));
    }

    /// Copies the config next to the executable (portable mode) and warns that
    /// the executable must also be moved to the persistent drive by hand.
    fn enable_portable_mode(&mut self) {
        let Some(src) = Config::config_path() else {
            self.set_status(false, "Không xác định được tệp cấu hình.");
            return;
        };
        match portable::enable_portable(&src) {
            Ok(dest) => {
                self.set_status(
                    true,
                    format!(
                        "Đã sao chép cấu hình sang {} và bật chế độ portable.",
                        dest.display()
                    ),
                );
                self.pending_note = Some(
                    "Cấu hình đã được chuyển sang cạnh ứng dụng. Hãy chắc chắn ứng dụng \
                     (zalo-manager.exe) cũng nằm trên ổ đĩa lưu trữ, nếu không thì Deep Freeze \
                     vẫn xóa nó khi khởi động lại."
                        .to_string(),
                );
                self.refresh_zalo_state();
            }
            Err(e) => self.set_status(false, e),
        }
    }

    /// Opens the `_App` folder so old versions can be inspected or removed by
    /// hand (the app itself never deletes them).
    fn open_app_folder(&mut self) {
        let Some(root) = self.config.storage_root_path() else {
            self.set_status(false, "Hãy chọn thư mục lưu dữ liệu trước.");
            return;
        };
        let app = app_install::app_root(&root);
        if !app.is_dir() && app_install::ensure_app_dirs(&root).is_err() {
            self.set_status(false, "Chưa có thư mục _App để mở.");
            return;
        }
        open_in_explorer(&app);
    }

    /// Consumes the autostart worker's steps.
    fn poll_autostart_plan(&mut self, ctx: &egui::Context) {        let steps: Vec<AutoStep> = {
            let mut out = Vec::new();
            while let Ok(step) = self.plan_rx.try_recv() {
                out.push(step);
            }
            out
        };

        for step in steps {
            match step {
                AutoStep::Launch(name) => {
                    // Autostart never steals focus: no `bring_to_front` here.
                    self.open_account_from(&name, LaunchOrigin::ShortcutOrAutostart);
                }
                AutoStep::Done { launched, failures } => {
                    self.autostart_running = false;
                    if failures == 0 {
                        self.set_status(
                            true,
                            format!("Đã tự mở {launched} tài khoản. Có thể thu nhỏ cửa sổ này."),
                        );
                    } else {
                        self.set_status(
                            false,
                            format!(
                                "Đã tự mở {launched} tài khoản, {failures} tài khoản không mở được."
                            ),
                        );
                    }
                    self.maybe_minimize_after_autostart(ctx, failures);
                }
                AutoStep::GaveUp { reason } => {
                    self.autostart_running = false;
                    self.set_status(false, reason);
                    // Keep the window visible so the user actually sees the
                    // problem instead of a silently empty desktop.
                }
            }
        }

        if self.autostart_running {
            // Keep frames coming while the plan is running so the status is
            // live even if Windows throttles the window.
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    /// Minimizes the window once the autostart plan is complete.
    ///
    /// Deliberately *not* done by starting minimized: this is the moment when we
    /// know every account has been launched (or has failed), and egui did keep
    /// running `update` until then. If anything failed, the window stays up so
    /// the error is visible.
    fn maybe_minimize_after_autostart(&mut self, ctx: &egui::Context, failures: usize) {
        if !self.minimize_when_done
            || self.minimized_for_autostart
            || self.autostart_running
            || failures > 0
        {
            return;
        }
        self.minimized_for_autostart = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    }
}

impl eframe::App for ZaloApp {
    /// The eframe exit hook.
    ///
    /// This is the **only** place the manager may terminate Zalo trees as part of
    /// closing, and it does so **only** when `close_zalo_on_exit` is on. With the
    /// default (`false`) the manager exits and Zalo keeps running: it is fully
    /// detached, so nothing here — and nothing in the OS — takes it down.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.close_zalo_children_if_configured();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Forwarded requests from other instances (a shortcut click or a second
        // `--launch`). Drained without blocking, so it is free when idle.
        self.poll_forwarded_requests();

        // Steps from the autostart worker thread, if a plan is running.
        self.poll_autostart_plan(ctx);

        // Events from the update worker (network, install, smoke test).
        self.poll_update_worker(ctx);

        // The reactive safety net: Zalo's own "Yêu cầu cập nhật" prompt on a
        // window we just launched.
        self.poll_outdated_watch(ctx);

        // Kick off the once-per-session background version check (never for
        // `--autostart` runs: those should not touch the network).
        if !self.autostart_running {
            self.maybe_start_version_check();
        }

        // Surface the system-drive / Deep Freeze warning once, as a toast.
        if let Some(warning) = self.drive_warning.clone() {
            self.drive_warning = None;
            self.toast = Some(Toast::err(warning));
        }

        // Refresh live status: an account is only "Đã dừng" when no process is
        // alive, so the badge can never lie while a window is still running.
        //
        // The *reason* and the durable outcome line are written below by
        // `refresh_health`, which sees the fresh `Exited` phase. Writing here would
        // use the previous frame's phase and mislabel the exit as "Cửa sổ đã mở".
        let exited = self.manager.poll();
        for name in &exited {
            self.set_status(false, format!("Tài khoản '{name}' đã thoát."));
        }

        // Advance the launch-health state machine for every account so a launch
        // that stays alive without a window becomes "Chưa thấy cửa sổ" instead of
        // an indefinite "Đang khởi động".
        self.refresh_health();

        // Keep frames coming while anything is tracked, so an *external* exit
        // (the user closing Zalo, or a crash) is noticed and the card moves to
        // "Đã thoát" with its code — without this the UI goes idle and a killed
        // Zalo would keep showing a stale "Đang chạy" until the next mouse move.
        // Two rates: fast while a launch is still resolving, slow once it is up.
        let tracked = self.manager.names();
        if !tracked.is_empty() {
            let still_resolving = tracked.iter().any(|n| {
                !self.manager.has_window(n)
                    || matches!(
                        self.health.get(n).map(|h| h.phase),
                        Some(crate::launch_health::LaunchPhase::Starting)
                            | Some(crate::launch_health::LaunchPhase::AliveNoWindow)
                    )
            });
            let delay = if still_resolving { 150 } else { 1000 };
            ctx.request_repaint_after(std::time::Duration::from_millis(delay));
        }

        // Show a one-time note (development-build shortcut, disabled autostart).
        if let Some(note) = self.pending_note.take() {
            self.toast = Some(Toast::err(note));
        }

        // Bound the avatar cache to the images currently referenced.
        {
            let referenced: Vec<std::path::PathBuf> = self
                .visible_accounts
                .iter()
                .filter_map(|n| self.resolve_avatar_path(n))
                .collect();
            self.avatars.retain_paths(&referenced);
        }

        // Tick the toast.
        if let Some(t) = &mut self.toast {
            if t.frames_left > 0 {
                t.frames_left -= 1;
            } else {
                self.toast = None;
            }
        }

        egui::TopBottomPanel::top("toolbar")
            .frame(
                egui::Frame::none()
                    .fill(ui_theme::ZALO_BLUE)
                    .inner_margin(egui::Margin::symmetric(16.0, 12.0)),
            )
            .show(ctx, |ui| {
                self.render_toolbar(ui);
            });

        // The compact, always-visible Zalo status strip (item 6). It sits
        // directly under the toolbar so it is visible without scrolling, and
        // stays to one or two short rows so twelve accounts still fit.
        egui::TopBottomPanel::top("zalo_strip")
            .frame(
                egui::Frame::none()
                    .fill(egui::Color32::from_rgb(238, 242, 249))
                    .inner_margin(egui::Margin::symmetric(14.0, 6.0)),
            )
            .show(ctx, |ui| {
                self.render_zalo_strip(ui);
            });

        egui::TopBottomPanel::bottom("statusbar")
            .exact_height(26.0)
            .frame(
                egui::Frame::none()
                    .fill(egui::Color32::from_rgb(244, 246, 250))
                    .inner_margin(egui::Margin::symmetric(14.0, 4.0)),
            )
            .show(ctx, |ui| {
                self.render_status(ui);
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(egui::Color32::from_rgb(247, 249, 252))
                    .inner_margin(egui::Margin::same(20.0)),
            )
            .show(ctx, |ui| {
                self.render_dashboard(ui);
            });

        self.render_dialogs(ctx);
    }
}

impl ZaloApp {
    /// The top toolbar: storage folder, primary actions.
    fn render_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(10.0, 8.0);

            // Vertically centre the title and the buttons on one line.
            let row_h = ui.spacing().interact_size.y.max(20.0);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), row_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.label(
                        egui::RichText::new("Zalo-Rust")
                            .size(17.0)
                            .strong()
                            .color(egui::Color32::WHITE),
                    );
                    ui.label(
                        egui::RichText::new(format!("v{} · {}", APP_VERSION, BUILD_STAMP))
                            .size(10.5)
                            .color(egui::Color32::from_rgb(200, 218, 245)),
                    );
                    ui.add_space(6.0);

                    if ui.button("Chọn thư mục lưu").clicked() {
                        self.pick_storage_root();
                    }
                    if ui.button("+ Thêm tài khoản").clicked() {
                        self.dialog = Dialog::AddAccount {
                            input: String::new(),
                            require_qr: false,
                            error: String::new(),
                        };
                    }
                    if ui.button("Cấu hình Zalo.exe").clicked() {
                        self.dialog = Dialog::Settings {
                            error: String::new(),
                            info: self.resolved_zalo.display_path(),
                        };
                    }
                    if ui.button("Zalo").clicked() {
                        self.open_zalo_panel();
                    }
                    if ui.button("Quét lại").clicked() {
                        self.refresh_accounts();
                        self.set_status(true, "Đã quét lại danh sách tài khoản.");
                    }
                    if ui
                        .button("Tạo lại shortcut & khởi động")
                        .on_hover_text(
                            "Tạo lại shortcut trên Desktop và mục khởi động cùng Windows từ cấu \
                             hình hiện tại. Dùng sau mỗi lần Deep Freeze khôi phục ổ C:.",
                        )
                        .clicked()
                    {
                        self.recreate_shortcuts_and_autostart();
                    }
                },
            );
        });
    }

    /// The compact, **always visible** Zalo status strip shown just under the
    /// toolbar (item 6 of the spec).
    ///
    /// It is deliberately two short rows at most, so twelve account cards still
    /// fit at 920x640: the active version and source on the left, the latest
    /// version and the primary actions on the right, and a one-line progress bar
    /// only while a flow is busy. Everything is read from already-computed state;
    /// nothing here touches the network or the disk.
    fn render_zalo_strip(&mut self, ui: &mut egui::Ui) {
        let selected = self
            .config
            .selected_version()
            .map(|s| s.to_string())
            .or_else(|| {
                // `None` means "highest installed", which the resolver already
                // reflects in `resolved_zalo.source`.
                self.resolved_zalo
                    .source
                    .version()
                    .map(|s| s.to_string())
            });
        let source = self.resolved_zalo.source.clone();
        let (phase, latest, done, total, detail) = self
            .panel_state()
            .map(|d| (d.phase, d.latest, d.done, d.total, d.detail))
            .unwrap_or_else(|| (Phase::Idle, None, 0, 0, String::new()));
        let busy = phase.is_busy();

        let mut want_check = false;
        let mut want_update = false;
        let mut want_open_app = false;
        let mut want_panel = false;

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);

            // Row 1 — the active version + where it comes from.
            let active_txt = match (&selected, &source) {
                (Some(v), _) => format!("Zalo đang dùng: {v}"),
                (None, _) => "Zalo đang dùng: (chưa có)".to_string(),
            };
            ui.label(
                egui::RichText::new(active_txt)
                    .size(12.0)
                    .strong()
                    .color(ui_theme::TEXT_DARK),
            );
            let src_label = format!("nguồn: {}", source_candidate(&self.resolved_zalo).source_label());
            ui.label(
                egui::RichText::new(src_label)
                    .size(11.0)
                    .color(ui_theme::TEXT_MUTED),
            );
            ui.separator();
            let latest_txt = match &latest {
                Some(v) => format!("Mới nhất: {v}"),
                None => "Mới nhất: (chưa kiểm tra)".to_string(),
            };
            ui.label(
                egui::RichText::new(latest_txt)
                    .size(11.5)
                    .color(ui_theme::TEXT_DARK),
            );
            if busy {
                ui.spinner();
            }
            ui.label(
                egui::RichText::new(phase.label())
                    .size(11.0)
                    .color(if phase == Phase::Failed {
                        egui::Color32::from_rgb(190, 40, 40)
                    } else {
                        ui_theme::TEXT_MUTED
                    }),
            );

            // Row 2 — actions, right after the text (wraps on narrow windows).
            ui.separator();
            if ui
                .add_enabled(!busy, egui::Button::new("Kiểm tra"))
                .clicked()
            {
                want_check = true;
            }
            let latest_known = latest.clone();
            let already = latest_known
                .as_ref()
                .map(|v| self.installed_versions.iter().any(|iv| &iv.version == v))
                .unwrap_or(false);
            if ui
                .add_enabled(
                    !busy && latest_known.is_some() && !already,
                    egui::Button::new("Cập nhật Zalo"),
                )
                .clicked()
            {
                want_update = true;
            }
            if ui.button("Mở thư mục _App").clicked() {
                want_open_app = true;
            }
            if ui.button("Chi tiết").clicked() {
                want_panel = true;
            }
        });

        // A one-line progress bar, only while downloading, so the strip stays
        // compact and the twelve account cards are never pushed off screen.
        if phase == Phase::Downloading && total > 0 {
            let ps = update::ProgressState {
                total,
                done,
                cancelled: false,
            };
            ui.add(
                egui::ProgressBar::new(ps.fraction().unwrap_or(0.0))
                    .desired_height(10.0)
                    .text(update::progress_text(done, total)),
            );
        } else if !detail.is_empty() && busy {
            ui.label(
                egui::RichText::new(detail)
                    .size(10.0)
                    .color(ui_theme::TEXT_MUTED),
            );
        }

        if want_check {
            self.check_now();
        }
        if want_update {
            if let Some(v) = latest {
                self.install_version(&v);
            }
        }
        if want_open_app {
            self.open_app_folder();
        }
        if want_panel {
            self.open_zalo_panel();
        }
    }

    /// The dashboard: a responsive grid of account cards, or an empty state.
    fn render_dashboard(&mut self, ui: &mut egui::Ui) {
        if self.visible_accounts.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(80.0);
                ui.label(
                    egui::RichText::new("Chưa có tài khoản Zalo nào")
                        .size(18.0)
                        .strong()
                        .color(ui_theme::TEXT_DARK),
                );
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(
                        "Chọn thư mục lưu dữ liệu, rồi bấm “+ Thêm tài khoản” để bắt đầu.",
                    )
                    .size(13.0)
                    .color(ui_theme::TEXT_MUTED),
                );
            });
            return;
        }

        let states = self.manager.states();
        let names = self.visible_accounts.clone();
        let ctx = ui.ctx().clone();

        // Uniform, responsive grid: the column count adapts to the available
        // width and every card shares the exact same width and minimum height.
        let avail = ui.available_width();
        let (columns, card_w) = widgets::grid_columns(avail);
        let gap = widgets::CARD_GAP;

        egui::ScrollArea::vertical()
            .id_source("dashboard_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Constrain the grid to the available width so it never
                // overflows horizontally.
                ui.set_width(avail);
                for chunk in names.chunks(columns) {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for name in chunk {
                            ui.allocate_ui_with_layout(
                                egui::vec2(card_w, widgets::CARD_MIN_HEIGHT),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    let running = self.manager.is_running(name);
                                    let state = if let Some(h) =
                                        self.health.get(name)
                                    {
                                        match h.phase {
                                            crate::launch_health::LaunchPhase::Starting => {
                                                AccountState::Starting
                                            }
                                            crate::launch_health::LaunchPhase::Running => {
                                                AccountState::Running
                                            }
                                            crate::launch_health::LaunchPhase::AliveNoWindow => {
                                                AccountState::AliveNoWindow
                                            }
                                            crate::launch_health::LaunchPhase::Exited => {
                                                AccountState::Exited
                                            }
                                        }
                                    } else if running {
                                        states.get(name).copied().unwrap_or(AccountState::Running)
                                    } else {
                                        AccountState::Stopped
                                    };
                                    let display = self
                                        .config
                                        .find(name)
                                        .map(|a| a.display().to_string())
                                        .unwrap_or_else(|| name.clone());
                                    let qr = self
                                        .config
                                        .find(name)
                                        .map(|a| a.require_qr_every_launch)
                                        .unwrap_or(false);
                                    let autostart = self
                                        .config
                                        .find(name)
                                        .map(|a| a.autostart)
                                        .unwrap_or(false);
                                    let warning = if autostart && self.autostart_disabled_by_windows
                                    {
                                        Some("Đã bị tắt trong Task Manager > Khởi động")
                                    } else {
                                        None
                                    };
                                    let avatar = self.avatar_texture(&ctx, name);

                                    if let Some(action) = widgets::account_card(
                                        ui,
                                        card_w,
                                        widgets::CardView {
                                            display: &display,
                                            state,
                                            running,
                                            require_qr: qr,
                                            autostart,
                                            shortcut_warning: warning,
                                            avatar,
                                        },
                                    ) {
                                        self.handle_card_action(name, action);
                                    }
                                },
                            );
                        }
                    });
                    ui.add_space(gap);
                }
            });
    }

    /// The bottom status bar: a running summary, the resolved source and the
    /// latest toast.
    fn render_status(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let running = self
                .visible_accounts
                .iter()
                .filter(|n| self.manager.is_running(n))
                .count();
            let total = self.visible_accounts.len();
            let running_word = AccountState::Running.label();
            ui.label(
                egui::RichText::new(format!("{total} tài khoản · {running} {running_word}"))
                    .size(11.0)
                    .color(ui_theme::TEXT_MUTED),
            );
            ui.separator();
            let src = match &self.resolved_zalo.source {
                ExeSource::Custom => "Zalo.exe: người dùng chỉ định".to_string(),
                ExeSource::AutoDetected => "Zalo.exe: tự động dò".to_string(),
                ExeSource::Managed { version } => format!("Zalo.exe: bản quản lý {version}"),
                ExeSource::NotFound => "Zalo.exe: chưa tìm thấy".to_string(),
            };
            ui.label(
                egui::RichText::new(src)
                    .size(11.0)
                    .color(ui_theme::TEXT_MUTED),
            );
            ui.separator();
            if let Some(toast) = &self.toast {
                let color = if toast.is_error {
                    egui::Color32::from_rgb(190, 40, 40)
                } else {
                    egui::Color32::from_rgb(20, 120, 60)
                };
                ui.label(egui::RichText::new(&toast.text).size(11.5).color(color));
            }
        });
        // A second line with the active account's exact launch health, so the real
        // reason (exe, PIDs, exit code, last log line) is always visible — never
        // hidden behind a stuck yellow badge.
        self.render_health_strip(ui);
    }

    /// One compact line describing the active account's launch, when it is not
    /// simply running normally.
    fn render_health_strip(&mut self, ui: &mut egui::Ui) {
        let Some(name) = self.active.clone() else {
            return;
        };
        let Some(h) = self.health.get(&name) else {
            return;
        };
        let phase = h.phase;
        // Nothing to add when the launch is live *and* has its window.
        if phase == crate::launch_health::LaunchPhase::Running {
            return;
        }
        let color = match phase {
            crate::launch_health::LaunchPhase::AliveNoWindow => {
                egui::Color32::from_rgb(0xE8, 0x7A, 0x1E)
            }
            crate::launch_health::LaunchPhase::Exited => egui::Color32::from_rgb(0xD6, 0x3A, 0x3A),
            _ => ui_theme::TEXT_MUTED,
        };
        let reason = h.reason();
        // A live-but-windowless launch is explicitly marked so the strip never
        // reads as a plain failure.
        let liveness = if h.is_live() { " (còn sống)" } else { "" };
        let pids = self.manager.tracked_pids(&name);
        let pids_txt = if pids.is_empty() {
            "(không còn tiến trình)".to_string()
        } else {
            pids.iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        ui.label(
            egui::RichText::new(format!("{name}: {reason}{liveness} · PID {pids_txt}"))
                .size(11.0)
                .color(color),
        );
    }

    fn render_dialogs(&mut self, ctx: &egui::Context) {
        let mut close = false;
        match self.dialog.clone() {
            Dialog::None => {}
            Dialog::AddAccount {
                input,
                require_qr,
                error,
            } => {
                let mut input = input;
                let mut require_qr = require_qr;
                let mut error = error;
                egui::Window::new("Thêm tài khoản")
                    .collapsible(false)
                    .resizable(false)
                    .default_width(420.0)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label("Tên tài khoản (chữ, số, '_' hoặc '-', tối đa 40 ký tự):");
                        ui.add(egui::TextEdit::singleline(&mut input).desired_width(380.0));
                        ui.add_space(8.0);
                        ui.checkbox(
                            &mut require_qr,
                            "Bật chế độ quét QR mỗi lần mở (Tự đăng xuất khi tắt Zalo)",
                        );
                        ui.label(
                            egui::RichText::new(
                                "Mỗi lần Mở sẽ tạo phiên mới và dừng ở màn hình QUÉT MÃ QR.",
                            )
                            .size(10.5)
                            .color(ui_theme::TEXT_MUTED),
                        );
                        if !error.is_empty() {
                            ui.add_space(4.0);
                            ui.colored_label(egui::Color32::RED, &error);
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Tạo").clicked() {
                                match paths::validate_account_name(&input) {
                                    Ok(()) => {
                                        if self.config.has_account(&input) {
                                            error = "Tên tài khoản đã tồn tại.".into();
                                        } else if self.config.storage_root_path().is_none() {
                                            error = "Hãy chọn thư mục lưu dữ liệu trước.".into();
                                        } else {
                                            let root = self.config.storage_root_path().unwrap();
                                            let acc = Account {
                                                name: input.clone(),
                                                alias: None,
                                                require_qr_every_launch: require_qr,
                                                autostart: false,
                                            };
                                            match accounts::create_account(&acc, &root) {
                                                Ok(_) => {
                                                    self.config.accounts.push(acc.clone());
                                                    self.persist();
                                                    self.refresh_accounts();
                                                    self.active = Some(input.clone());
                                                    self.set_status(
                                                        true,
                                                        format!("Đã tạo tài khoản '{}'.", input),
                                                    );
                                                    close = true;
                                                }
                                                Err(e) => error = e,
                                            }
                                        }
                                    }
                                    Err(e) => error = e,
                                }
                            }
                            if ui.button("Hủy").clicked() {
                                close = true;
                            }
                        });
                    });
                if !close {
                    self.dialog = Dialog::AddAccount {
                        input,
                        require_qr,
                        error,
                    };
                }
            }
            Dialog::Settings { error, info } => {
                let mut close_inner = false;
                egui::Window::new("Cấu hình Zalo.exe")
                    .collapsible(false)
                    .resizable(false)
                    .default_width(520.0)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label("Đường dẫn Zalo.exe hiện tại:");
                        ui.label(
                            egui::RichText::new(info.clone())
                                .monospace()
                                .size(11.0)
                                .color(ui_theme::TEXT_MUTED),
                        );

                        if let Some(active) = self.active.clone() {
                            if let Some(root) = self.config.storage_root_path() {
                                if let Ok(layout) =
                                    paths::AccountLayout::for_account(&root, &active)
                                {
                                    ui.add_space(8.0);
                                    ui.separator();
                                    ui.label(
                                        egui::RichText::new(
                                            "Cách ly dữ liệu cho tài khoản đang chọn:",
                                        )
                                        .size(11.0)
                                        .strong(),
                                    );
                                    for (k, v) in zalo::isolation_env_summary(&layout) {
                                        ui.label(
                                            egui::RichText::new(format!("{k} = {v}"))
                                                .monospace()
                                                .size(10.0)
                                                .color(ui_theme::TEXT_MUTED),
                                        );
                                    }
                                }
                            }
                        }

                        if !error.is_empty() {
                            ui.colored_label(egui::Color32::RED, &error);
                        }

                        // Process-lifecycle setting: whether closing the manager
                        // should also close Zalo. Default off — the manager is a
                        // launcher, not the owner of the user's chats.
                        ui.add_space(8.0);
                        ui.separator();
                        let mut close_on_exit = self.config.close_zalo_on_exit;
                        if ui
                            .checkbox(
                                &mut close_on_exit,
                                "Đóng Zalo khi thoát Manager",
                            )
                            .changed()
                        {
                            self.config.close_zalo_on_exit = close_on_exit;
                            self.persist();
                        }
                        ui.label(
                            egui::RichText::new(if self.config.close_zalo_on_exit {
                                "Khi thoát, Zalo-Rust sẽ dừng mọi Zalo đang chạy."
                            } else {
                                "Khi thoát, Zalo vẫn tiếp tục chạy nền (mặc định)."
                            })
                            .size(10.5)
                            .color(ui_theme::TEXT_MUTED),
                        );

                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Chọn tệp Zalo.exe").clicked() {
                                self.pick_zalo_exe();
                                close_inner = true;
                            }
                            if ui.button("Tự động dò mặc định").clicked() {
                                self.reset_zalo_auto();
                            }
                            if ui.button("Mở thư mục dữ liệu").clicked() {
                                self.open_root_folder();
                            }
                            if ui.button("Đóng").clicked() {
                                close_inner = true;
                            }
                        });
                    });
                if close_inner {
                    self.dialog = Dialog::None;
                } else {
                    self.dialog = Dialog::Settings {
                        error,
                        info: self.resolved_zalo.display_path(),
                    };
                }
            }
            Dialog::ZaloPanel {
                log,
                latest,
                phase,
                detail,
                done,
                total,
                error,
                log_open,
                pending_install,
            } => {
                let mut close_inner = false;
                let mut want_check = false;
                let mut want_install: Option<String> = None;
                let mut want_file = false;
                let mut want_cancel = false;
                let mut want_open_app = false;
                let mut want_portable = false;
                let mut want_select: Option<String> = None;
                let mut log_open = log_open;
                let mut pending_install = pending_install;
                let mut save_log_toggle: Option<bool> = None;

                // The compact, default view needs one line per account. The heavy
                // technical block (exe, args, env, PIDs, log tail) is only built
                // when "Hiện nhật ký chi tiết" is ticked — building those strings
                // every frame was wasted work and, worse, made the dialog huge.
                let compact_status: Vec<(String, String)> = if log_open {
                    Vec::new()
                } else {
                    self.manager
                        .states()
                        .into_iter()
                        .map(|(name, st)| {
                            let extra = self
                                .manager
                                .tracked_pids(&name)
                                .first()
                                .map(|p| format!(" · PID {p}"))
                                .unwrap_or_default();
                            (name, format!("{}{extra}", st.label()))
                        })
                        .collect()
                };

                // Precompute the active account's launch detail for the panel: the
                // exact exe, arguments, environment and PIDs, plus the current
                // health reason and the tail of the launch/debug log. Built here
                // so the window closure needs no `self` borrow, and only when the
                // detailed view is on.
                let launch_detail: Vec<String> = if !log_open {
                    Vec::new()
                } else {
                    let mut lines: Vec<String> = Vec::new();
                    if let Some(name) = self.active.clone() {
                        if let Some(h) = self.health.get(&name) {
                            lines.push(format!(
                                "Tình trạng '{}': {} — {}",
                                name,
                                h.phase.label(),
                                h.reason()
                            ));
                        }
                        let d = self.describe_launch(&name);
                        lines.push(format!("Zalo.exe: {}", d.exe));
                        for a in &d.args {
                            lines.push(format!("Tham số: {a}"));
                        }
                        for (k, v) in &d.env {
                            lines.push(format!("Biến môi trường: {k} = {v}"));
                        }
                        let pids = self.manager.tracked_pids(&name);
                        lines.push(if pids.is_empty() {
                            "Tiến trình: (không còn)".to_string()
                        } else {
                            format!(
                                "Tiến trình: {}",
                                pids.iter()
                                    .map(|p| p.to_string())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        });
                        if let Some(p) = &self.launch_log_path {
                            lines.push(format!("Nhật ký khởi chạy: {}", p.display()));
                        }
                        for line in log.tail(200) {
                            lines.push(format!("log: {line}"));
                        }
                    }
                    lines
                };

                egui::Window::new("Zalo — bản trên ổ đĩa lưu trữ")
                    .collapsible(false)
                    .resizable(false)
                    .default_width(620.0)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        // ---- config / exe location warning -------------------
                        let exe = std::env::current_exe().ok();
                        let cfg = Config::config_path();
                        if let Some(w) = portable::system_drive_warning(
                            exe.as_deref(),
                            cfg.as_deref(),
                        ) {
                            egui::Frame::none()
                                .fill(egui::Color32::from_rgb(255, 244, 229))
                                .inner_margin(egui::Margin::same(8.0))
                                .rounding(egui::Rounding::same(6.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(w)
                                            .size(11.0)
                                            .color(egui::Color32::from_rgb(150, 90, 20)),
                                    );
                                });
                            ui.add_space(6.0);
                        }

                        // ---- installed versions ------------------------------
                        // Compact by default: a single summary line. The full
                        // per-version list is shown only in the detailed view.
                        if !log_open {
                            let (summary, usable_n) = {
                                let total = self.installed_versions.len();
                                let usable = self
                                    .installed_versions
                                    .iter()
                                    .filter(|v| v.is_usable())
                                    .count();
                                let selected = self
                                    .config
                                    .selected_version()
                                    .map(|s| s.to_string())
                                    .unwrap_or_default();
                                let label = if total == 0 {
                                    "Zalo trên ổ đĩa: chưa cài bản nào".to_string()
                                } else if selected.is_empty() {
                                    format!("Zalo trên ổ đĩa: {usable}/{total} bản dùng được")
                                } else {
                                    format!(
                                        "Zalo trên ổ đĩa: {selected} ({usable}/{total} bản dùng được)"
                                    )
                                };
                                (label, usable)
                            };
                            let _ = usable_n;
                            ui.label(
                                egui::RichText::new(&summary)
                                    .size(11.5)
                                    .color(ui_theme::TEXT_DARK),
                            );

                            // Per-account one-line status, e.g. "LeNgocBaoHan: Đang chạy".
                            if !compact_status.is_empty() {
                                let mut rows = compact_status.clone();
                                rows.sort_by(|a, b| a.0.cmp(&b.0));
                                for (name, label) in &rows {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(format!("{name}:"))
                                                .size(11.0)
                                                .strong()
                                                .color(ui_theme::TEXT_DARK),
                                        );
                                        ui.label(
                                            egui::RichText::new(label)
                                                .size(11.0)
                                                .color(ui_theme::TEXT_MUTED),
                                        );
                                    });
                                }
                            }
                            // A partial re-discovery is reported honestly.
                            let partial = self.manager.partial_rediscovery().to_vec();
                            if !partial.is_empty() {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Lưu ý: không đọc được tham số của {} tiến trình Zalo \
                                         đang chạy ({}). Trạng thái có thể chưa đầy đủ.",
                                        partial.len(),
                                        partial.join(", ")
                                    ))
                                    .size(10.0)
                                    .color(egui::Color32::from_rgb(150, 90, 20)),
                                );
                            }
                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(4.0);
                        } else {
                            ui.label(
                                egui::RichText::new("Phiên bản Zalo đã cài trên ổ đĩa lưu trữ:")
                                    .size(12.0)
                                    .strong(),
                            );
                            if self.installed_versions.is_empty() {
                                ui.label(
                                    egui::RichText::new(
                                        "Chưa có bản Zalo nào trong thư mục _App. Hãy tải bản mới.",
                                    )
                                    .size(11.0)
                                    .color(ui_theme::TEXT_MUTED),
                                );
                            } else {
                                let selected = self
                                    .config
                                    .selected_version()
                                    .map(|s| s.to_string())
                                    .unwrap_or_default();
                                for v in self.installed_versions.clone() {
                                    ui.horizontal(|ui| {
                                        let is_selected = v.version == selected;
                                        let mark = if is_selected { "●" } else { "○" };
                                        let usable = v.is_usable();
                                        let suffix = if usable {
                                            String::new()
                                        } else {
                                            format!("  ⚠ {}", v.payload.reason())
                                        };
                                        let label = ui.label(
                                            egui::RichText::new(format!(
                                                "{mark} Zalo {}  ·  {}{suffix}",
                                                v.version,
                                                v.size_display()
                                            ))
                                            .size(11.5)
                                            .color(if !usable {
                                                egui::Color32::from_rgb(0xD6, 0x3A, 0x3A)
                                            } else if is_selected {
                                                ui_theme::TEXT_DARK
                                            } else {
                                                ui_theme::TEXT_MUTED
                                            }),
                                        );
                                        if !usable {
                                            let missing = v.payload.missing();
                                            if !missing.is_empty() {
                                                let _ = label.on_hover_text(format!(
                                                    "Thiếu các tệp runtime: {}",
                                                    missing.join(", ")
                                                ));
                                            }
                                        }
                                        if usable
                                            && !is_selected
                                            && ui.small_button("Dùng bản này").clicked()
                                        {
                                            want_select = Some(v.version.clone());
                                        }
                                    });
                                }
                            }

                            ui.add_space(6.0);
                            ui.separator();

                            // ---- active account launch detail -------------------
                            if !launch_detail.is_empty() {
                                ui.label(
                                    egui::RichText::new("Tình trạng khởi chạy tài khoản đang chọn:")
                                        .size(11.5)
                                        .strong(),
                                );
                                for line in &launch_detail {
                                    ui.label(
                                        egui::RichText::new(line)
                                            .monospace()
                                            .size(10.0)
                                            .color(ui_theme::TEXT_MUTED),
                                    );
                                }
                                ui.add_space(6.0);
                                ui.separator();
                            }
                        }

                        // ---- latest version line -----------------------------
                        let latest_txt = match &latest {
                            Some(v) => format!("Bản mới nhất: {v}"),
                            None => "Bản mới nhất: (chưa kiểm tra)".to_string(),
                        };
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(latest_txt)
                                    .size(12.0)
                                    .color(ui_theme::TEXT_DARK),
                            );
                        });

                        // ---- phase / progress -------------------------------
                        ui.add_space(4.0);
                        let busy = phase.is_busy();
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(phase.label())
                                    .size(11.5)
                                    .color(if phase == Phase::Failed {
                                        egui::Color32::from_rgb(190, 40, 40)
                                    } else {
                                        ui_theme::TEXT_DARK
                                    }),
                            );
                            if busy {
                                ui.spinner();
                            }
                        });
                        if !detail.is_empty() {
                            ui.label(
                                egui::RichText::new(detail.clone())
                                    .size(10.5)
                                    .color(ui_theme::TEXT_MUTED),
                            );
                        }
                        if phase == Phase::Downloading && total > 0 {
                            let ps = update::ProgressState {
                                total,
                                done,
                                cancelled: false,
                            };
                            let frac = ps.fraction().unwrap_or(0.0);
                            ui.add(
                                egui::ProgressBar::new(frac)
                                    .text(update::progress_text(done, total)),
                            );
                        }

                        if !error.is_empty() {
                            ui.add_space(4.0);
                            ui.colored_label(egui::Color32::RED, &error);
                        }

                        // ---- confirm prompt --------------------------------
                        if let Some(v) = pending_install.clone() {
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new(format!(
                                    "Cài Zalo {v} vào ổ đĩa lưu trữ? Bản cũ sẽ được giữ lại."
                                ))
                                .size(11.5),
                            );
                            ui.horizontal(|ui| {
                                if ui.button("Cài đặt ngay").clicked() {
                                    want_install = Some(v.clone());
                                    pending_install = None;
                                }
                                if ui.button("Hủy").clicked() {
                                    pending_install = None;
                                }
                            });
                        }

                        // ---- actions ---------------------------------------
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_enabled(!busy, egui::Button::new("Kiểm tra phiên bản mới"))
                                .clicked()
                            {
                                want_check = true;
                            }

                            // The main update button: enabled when a latest
                            // version is known and not already installed.
                            let latest_known = latest.clone();
                            let already = latest_known
                                .as_ref()
                                .map(|v| {
                                    self.installed_versions
                                        .iter()
                                        .any(|iv| &iv.version == v)
                                })
                                .unwrap_or(false);
                            let can_update = !busy && latest_known.is_some() && !already;
                            if ui
                                .add_enabled(
                                    can_update,
                                    egui::Button::new("Cập nhật Zalo"),
                                )
                                .clicked()
                            {
                                pending_install = latest_known.clone();
                            }

                            if ui
                                .add_enabled(
                                    !busy,
                                    egui::Button::new("Dùng file ZaloSetup có sẵn"),
                                )
                                .clicked()
                            {
                                want_file = true;
                            }

                            if busy && ui.button("Hủy").clicked() {
                                want_cancel = true;
                            }

                            if ui.button("Mở thư mục _App").clicked() {
                                want_open_app = true;
                            }
                        });

                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let portable_now = Config::is_portable();
                            if portable_now {
                                ui.label(
                                    egui::RichText::new(
                                        "Đang ở chế độ portable (cấu hình nằm cạnh ứng dụng).",
                                    )
                                    .size(10.5)
                                    .color(ui_theme::TEXT_MUTED),
                                );
                            } else if ui
                                .button("Chuyển cấu hình sang cạnh ứng dụng")
                                .clicked()
                            {
                                want_portable = true;
                            }

                            let cfg_txt = Config::config_path()
                                .map(|p| p.display().to_string())
                                .unwrap_or_else(|| "(không rõ)".to_string());
                            ui.label(
                                egui::RichText::new(format!("Cấu hình: {cfg_txt}"))
                                    .size(10.0)
                                    .color(ui_theme::TEXT_MUTED),
                            );
                        });

                        // ---- detailed log ----------------------------------
                        ui.add_space(6.0);
                        let mut want_copy = false;
                        let mut want_open_log = false;
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut log_open, "Hiện nhật ký chi tiết").changed() {
                                // Persist immediately so the choice survives a
                                // restart, exactly like every other setting.
                                save_log_toggle = Some(log_open);
                            }
                            if log_open {
                                if ui.small_button("Sao chép").clicked() {
                                    want_copy = true;
                                }
                                if ui.small_button("Mở file log").clicked() {
                                    want_open_log = true;
                                }
                            }
                        });
                        if want_copy {
                            let text = log.lines().join("\n");
                            ui.output_mut(|o| o.copied_text = text);
                        }
                        if want_open_log {
                            if let Some(p) = &self.launch_log_path {
                                open_in_explorer(p);
                            }
                        }
                        if log_open {
                            // A fixed-height area that sticks to the bottom, so the
                            // dialog can never grow past the window no matter how
                            // many lines arrive.
                            egui::ScrollArea::vertical()
                                .id_source("zalo_panel_log")
                                .max_height(200.0)
                                .min_scrolled_height(200.0)
                                .auto_shrink([false, false])
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    let tail = log.tail(200);
                                    if tail.is_empty() {
                                        ui.label(
                                            egui::RichText::new(
                                                "(chưa có nhật ký — chỉ ghi khi trạng thái đổi \
                                                 hoặc xảy ra lỗi)",
                                            )
                                            .size(10.0)
                                            .color(ui_theme::TEXT_MUTED),
                                        );
                                    }
                                    for line in &tail {
                                        ui.label(
                                            egui::RichText::new(line)
                                                .monospace()
                                                .size(10.0)
                                                .color(ui_theme::TEXT_MUTED),
                                        );
                                    }
                                });
                        }

                        ui.add_space(6.0);
                        if ui.button("Đóng").clicked() {
                            close_inner = true;
                        }
                    });

                if want_check {
                    self.check_now();
                }
                if let Some(v) = want_install {
                    self.install_version(&v);
                }
                if want_file {
                    self.install_from_picked_file();
                }
                if want_cancel {
                    self.cancel_update();
                }
                if want_open_app {
                    self.open_app_folder();
                }
                if want_portable {
                    self.enable_portable_mode();
                }
                if let Some(v) = want_select {
                    self.select_managed_version(&v);
                }

                // Apply the panel's own toggles. Every action above already
                // wrote the authoritative phase/error/log through `panel_set`,
                // so only these local flags are carried back.
                if let Some(v) = save_log_toggle {
                    self.set_panel_log_visible(v);
                }
                if close_inner {
                    self.dialog = Dialog::None;
                } else if let Dialog::ZaloPanel {
                    log_open: lo,
                    pending_install: pi,
                    ..
                } = &mut self.dialog
                {
                    *lo = log_open;
                    *pi = pending_install;
                } else {
                    self.open_zalo_panel();
                }
            }
        }

        if close {
            self.dialog = Dialog::None;
        }

        self.render_preflight_overlay(ctx);
    }

    /// The modal overlay shown while an automatic pre-flight update runs, and the
    /// retry prompt shown when a launch is blocked.
    ///
    /// The overlay is intentionally modal so the user cannot start a second
    /// launch mid-update; it can still be cancelled, which releases the held
    /// launch (see `poll_update_worker`).
    fn render_preflight_overlay(&mut self, ctx: &egui::Context) {
        if self.preflight_busy {
            let (phase, done, total, detail, latest) = self
                .panel_state()
                .map(|d| (d.phase, d.done, d.total, d.detail, d.latest))
                .unwrap_or((Phase::Downloading, 0, 0, String::new(), None));
            let version_txt = latest.unwrap_or_else(|| "(mới nhất)".to_string());
            let mut want_cancel = false;
            egui::Window::new("Đang cập nhật Zalo")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(360.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            egui::RichText::new(format!(
                                "Đang cập nhật Zalo lên {version_txt}..."
                            ))
                            .size(13.0)
                            .strong(),
                        );
                    });
                    if !detail.is_empty() {
                        ui.label(
                            egui::RichText::new(detail)
                                .size(11.0)
                                .color(ui_theme::TEXT_MUTED),
                        );
                    }
                    if phase == Phase::Downloading && total > 0 {
                        let ps = update::ProgressState {
                            total,
                            done,
                            cancelled: false,
                        };
                        ui.add(egui::ProgressBar::new(ps.fraction().unwrap_or(0.0)).show_percentage());
                        ui.label(
                            egui::RichText::new(update::progress_text(done, total))
                                .size(10.5)
                                .color(ui_theme::TEXT_MUTED),
                        );
                    }
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "Tài khoản sẽ tự mở ngay khi cập nhật xong. Vui lòng đợi.",
                        )
                        .size(10.5)
                        .color(ui_theme::TEXT_MUTED),
                    );
                    ui.add_space(4.0);
                    if ui.button("Hủy cập nhật").clicked() {
                        want_cancel = true;
                    }
                });
            if want_cancel {
                self.cancel_update();
            }
        }

        // The one-time portable-mode offer (spec item 5). Shown only when the
        // executable already lives on a non-system drive and portable mode is
        // not active; accepting copies the config beside the app, dismissing
        // writes nothing.
        if self.should_show_portable_offer() {
            let mut want_accept = false;
            let mut want_dismiss = false;
            egui::Window::new("Dùng chế độ di động?")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(430.0);
                    ui.label(
                        egui::RichText::new(
                            "Ứng dụng đang nằm trên ổ đĩa không phải ổ hệ thống nhưng chưa bật \
                             chế độ di động.",
                        )
                        .size(12.0)
                        .strong(),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "Nếu máy bật Deep Freeze (đóng băng ổ C:), cấu hình trên ổ C: sẽ BỊ MẤT \
                             sau mỗi lần khởi động. Bật chế độ di động sẽ lưu cấu hình NGAY CẠNH \
                             ứng dụng (trên ổ đĩa lưu trữ) để không bị mất. Cấu hình cũ được SAO \
                             CHÉP, không di chuyển.",
                        )
                        .size(11.0)
                        .color(ui_theme::TEXT_MUTED),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Dùng chế độ di động (khuyên dùng)").clicked() {
                            want_accept = true;
                        }
                        if ui.button("Để sau").clicked() {
                            want_dismiss = true;
                        }
                    });
                });
            if want_accept {
                self.accept_portable_offer();
            } else if want_dismiss {
                self.dismiss_portable_offer();
            }
        }

        if let Some(retry) = self.retry_launch.clone() {
            let mut want_retry = false;
            let mut want_dismiss = false;
            let mut want_open_existing = false;
            // "Open existing" is only offered when the version is NOT known to
            // be outdated (an offline cache miss, for instance).
            let offer_existing = !self.known_outdated();
            egui::Window::new("Không mở được Zalo")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(400.0);
                    ui.label(
                        egui::RichText::new(format!("Tài khoản: {}", retry.account))
                            .size(12.0)
                            .strong(),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(&retry.reason)
                            .size(11.5)
                            .color(egui::Color32::from_rgb(170, 60, 30)),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Thử lại").clicked() {
                            want_retry = true;
                        }
                        if offer_existing && ui.button("Mở bằng bản hiện có").clicked() {
                            want_open_existing = true;
                        }
                        if ui.button("Đóng").clicked() {
                            want_dismiss = true;
                        }
                    });
                });
            if want_retry {
                self.retry_last_launch();
            } else if want_open_existing {
                let (account, origin) = (retry.account.clone(), retry.origin);
                self.retry_launch = None;
                self.launch_now(&account, origin, None);
            } else if want_dismiss {
                self.retry_launch = None;
            }
        }
    }

    /// `true` when the currently resolved installation is known to be outdated
    /// against the latest version the panel knows.
    fn known_outdated(&self) -> bool {
        let latest = self
            .panel_state()
            .and_then(|d| d.latest)
            .or_else(|| self.config.cached_latest().map(|s| s.to_string()));
        let Some(latest) = latest else {
            return false;
        };
        let current = self
            .config
            .selected_version()
            .map(|s| s.to_string())
            .or_else(|| self.resolved_zalo.source.version().map(|s| s.to_string()))
            .or_else(|| {
                self.resolved_zalo
                    .path
                    .as_deref()
                    .map(zalo_version::probe)
                    .and_then(|p| p.version)
            });
        matches!(
            current,
            Some(c) if app_install::compare_versions(&c, &latest) == std::cmp::Ordering::Less
        )
    }
}

/// Maps a resolved executable to a [`launch_guard::Candidate`].
///
/// The version of a custom or auto-detected installation is probed from disk
/// (read-only); a managed copy carries its version in its source. Used both for
/// the pre-flight decision and for the "nguồn" label, so the two can never
/// disagree.
fn source_candidate(resolved: &zalo::ResolvedZalo) -> launch_guard::Candidate {
    match &resolved.source {
        ExeSource::Managed { version } => launch_guard::Candidate::Managed {
            version: version.clone(),
        },
        ExeSource::Custom => launch_guard::Candidate::Custom {
            version: resolved
                .path
                .as_deref()
                .map(|p| zalo_version::check(p, None).0)
                .and_then(|p| p.version),
        },
        ExeSource::AutoDetected => launch_guard::Candidate::AutoDetected {
            version: resolved
                .path
                .as_deref()
                .map(|p| zalo_version::check(p, None).0)
                .and_then(|p| p.version),
        },
        ExeSource::NotFound => launch_guard::Candidate::None,
    }
}

/// Opens a folder in File Explorer. Read-only navigation; performs no mutation.
fn open_in_explorer(path: &std::path::Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}
