//! Zalo-Rust — Zalo Multi-Account Manager for Windows.
//!
//! A 100% safe, zero-destruction desktop application that runs multiple
//! fully-isolated Zalo PC instances side by side.
//!
//! ## Window model
//!
//! Zalo-Rust is a standard Windows desktop window (920 x 640, centred, native
//! caption and resize frame). It is **never** moved or resized by the app — the
//! user is free to move, minimize, maximize or Snap it like any other window.
//!
//! Every `Zalo.exe` window stays a *normal, independent top-level Windows
//! window*: the app never reparents them (`SetParent`), never strips their
//! caption/resize frame, and never touches the Zalo-Rust window rect. Each
//! account's process tree is bound to a Win32 Job Object so **"Dừng"** ends
//! every renderer/GPU process at once.
//!
//! ## Simplicity
//!
//! The app is deliberately minimal: it launches, lists and stops isolated Zalo
//! instances. There is no PIN/lock system, no config signing and no ACL
//! modification — `config.json` is a clean, plain JSON file.
//!
//! SAFETY GUARANTEES (enforced throughout the codebase):
//!   * No file or folder is ever deleted (`remove_file`/`remove_dir*` are unused).
//!   * No junctions, symlinks, or reparse points are created.
//!   * No "delete profile" action exists in the UI.
//!   * No hard-coded storage root: the user picks any folder on any drive.
//!   * Every account name is whitelist-validated before touching the filesystem.
//!   * Pure JSON configuration, zero C/C++ dependencies.

// Hide the console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accounts;
mod app_install;
mod autostart;
mod autostart_plan;
mod avatar;
mod cli;
mod config;
mod installer;
mod ipc;
mod launch_guard;
mod launch_health;
mod launch_log;
mod net_winhttp;
mod outdated_watch;
mod paths;
mod portable;
mod shortcut;
mod signature;
mod smoke;
mod ui;
mod ui_theme;
mod update;
mod wdir;
mod widgets;
mod zalo_registry;
mod zalo_version;
#[cfg(windows)]
mod win32;
#[cfg(not(windows))]
mod win32_stub;
#[cfg(not(windows))]
use win32_stub as win32;
mod zalo;

use ui::{Startup, ZaloApp};

fn main() -> eframe::Result<()> {
    // ---- 1. Command line, parsed before anything else exists ----------------
    //
    // A bad flag, a missing value or an account name that fails the whitelist
    // must never crash and must never create a folder, so parsing happens first
    // and a failure exits immediately with a visible message.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match cli::parse(&args) {
        Ok(cli) => cli,
        Err(message) => {
            report_fatal("Zalo-Rust — tham số không hợp lệ", &message);
            return Ok(());
        }
    };

    // ---- 2. Single instance ------------------------------------------------
    //
    // The guard is acquired here and moved into the application state, so it
    // lives exactly as long as the process. While it is held, a second
    // Zalo-Rust can never start.
    //
    // The dev-only update probe runs *before* this guard, because it is a
    // headless one-shot that must work even while a normal manager is open.
    if let Some(probe_dir) = std::env::var_os("ZALO_RUST_UPDATE_PROBE") {
        // The install probe below claims both variables; only run the pure
        // version check when no install root was given.
        if std::env::var_os("ZALO_RUST_UPDATE_INSTALL").is_none() {
            let probe_dir = std::path::PathBuf::from(probe_dir);
            let _ = std::fs::create_dir_all(&probe_dir);
            let line = match net_winhttp::head_location(update::DOWNLOAD_ENTRY_URL) {
                Ok(head) => match head.version() {
                    Some(v) => format!("latest={v}\n"),
                    None => format!(
                        "reason=no-version (status {} location {:?})\n",
                        head.status, head.location
                    ),
                },
                Err(e) => format!("reason={e}\n"),
            };
            let _ = std::fs::write(probe_dir.join("check.txt"), line);
            return Ok(());
        }
    }

    // ---- 2a. Dev-only pre-flight probe -------------------------------------    //
    // `ZALO_RUST_PREFLIGHT_PROBE=<dir>` reports, for the *real* on-disk config,
    // exactly what the launch pre-flight would decide. It is the headless way to
    // verify the "D:\Zalo 24.10.1 is refused in favour of the managed copy" case
    // without a GUI. Writes only into the given folder.
    if let Some(probe_dir) = std::env::var_os("ZALO_RUST_PREFLIGHT_PROBE") {
        let probe_dir = std::path::PathBuf::from(probe_dir);
        let _ = std::fs::create_dir_all(&probe_dir);
        let cfg = config::Config::load();
        let root = cfg.storage_root_path();
        let resolved = zalo::resolve_with_managed(
            cfg.zalo_exe_path.as_deref(),
            root.as_deref(),
            cfg.selected_version(),
            cfg.app_mode(),
        );
        let latest = cfg.cached_latest().map(|s| s.to_string());
        let mut report = String::new();
        report.push_str(&format!("stored_custom_path={:?}\n", cfg.zalo_exe_path));
        report.push_str(&format!("app_mode={}\n", cfg.app_mode().as_str()));
        report.push_str(&format!(
            "auto_update_on_outdated={}\n",
            cfg.auto_update_on_outdated
        ));
        report.push_str(&format!("resolved_source={:?}\n", resolved.source));
        report.push_str(&format!(
            "resolved_path={:?}\n",
            resolved.path.as_ref().map(|p| p.display().to_string())
        ));
        report.push_str(&format!(
            "probed_version={:?}\n",
            resolved
                .path
                .as_deref()
                .map(crate::zalo_version::probe)
                .and_then(|p| p.version)
        ));
        report.push_str(&format!("cached_latest={latest:?}\n"));
        let _ = std::fs::write(probe_dir.join("preflight.txt"), report);
        return Ok(());
    }

    // ---- 2b. Dev-only registry probe ---------------------------------------
    //
    // `ZALO_RUST_REGISTRY_PROBE=<dir>` reports, read-only, what the Uninstall-key
    // repair would decide for this machine's real key and the real managed
    // version folder. It never writes to the registry.
    if let Some(probe_dir) = std::env::var_os("ZALO_RUST_REGISTRY_PROBE") {
        let probe_dir = std::path::PathBuf::from(probe_dir);
        let _ = std::fs::create_dir_all(&probe_dir);
        let cfg = config::Config::load();
        let root = cfg.storage_root_path();
        let mut report = String::new();
        let dump = zalo_registry::dump_zalo_keys();
        report.push_str(&format!("zalo_keys_found={}\n", dump.len()));
        for (path, dn, vals) in &dump {
            report.push_str(&format!("key={path}\n  DisplayName={dn:?}\n"));
            for (n, v) in vals {
                report.push_str(&format!("  {n}={v:?}\n"));
            }
        }
        match root {
            Some(root) => {
                let installed = app_install::scan_installed(&root);
                // Prefer the selected version, else the newest installed one.
                let version = cfg
                    .selected_version()
                    .map(|s| s.to_string())
                    .or_else(|| installed.last().map(|v| v.version.clone()))
                    .unwrap_or_default();
                report.push_str(&format!("storage_root={:?}\n", root.display().to_string()));
                report.push_str(&format!("installed={:?}\n", installed
                    .iter()
                    .map(|v| v.version.clone())
                    .collect::<Vec<_>>()));
                report.push_str(&format!("probing_version={version:?}\n"));
                if version.is_empty() {
                    report.push_str("outcome=Skipped (không có bản nào được cài)\n");
                } else {
                    match app_install::version_dir(&root, &version) {
                        Ok(dir) => {
                            let outcome =
                                zalo_registry::inspect_after_promote(&root, &version, &dir);
                            report
                                .push_str(&format!("final_dir={:?}\n", dir.display().to_string()));
                            report.push_str(&format!("outcome={outcome:?}\n"));
                        }
                        Err(e) => report.push_str(&format!("outcome=Skipped ({e})\n")),
                    }
                }
            }
            None => report.push_str("outcome=Skipped (chưa chọn thư mục lưu trữ)\n"),
        }
        let _ = std::fs::write(probe_dir.join("registry.txt"), report);
        return Ok(());
    }

    // ---- 2f. Dev-only UIA probe --------------------------------------------
    //
    // `ZALO_RUST_UIA_PROBE=<dir>` launches the managed Zalo into a scratch
    // profile, waits, then dumps every UI Automation name it can read from the
    // window together with the watcher's verdict. This is how the *detection
    // method* behind the reactive safety net is verified against a real window
    // (not just a unit test). It stops only the process tree it started.
    if let Some(probe_dir) = std::env::var_os("ZALO_RUST_UIA_PROBE") {
        let probe_dir = std::path::PathBuf::from(probe_dir);
        let _ = std::fs::create_dir_all(&probe_dir);
        let cfg = config::Config::load();
        let mut report = String::new();
        match cfg.storage_root_path() {
            Some(root) => {
                let version = cfg
                    .selected_version()
                    .map(|s| s.to_string())
                    .or_else(|| {
                        app_install::scan_installed(&root)
                            .last()
                            .map(|v| v.version.clone())
                    })
                    .unwrap_or_default();
                if version.is_empty() {
                    report.push_str("reason=no-installed-version\n");
                } else if let Ok(dir) = app_install::version_dir(&root, &version) {
                    if let Some(exe) = app_install::managed_exe(&dir) {
                        report.push_str(&format!("exe={:?}\n", exe.display().to_string()));
                        let extra = std::env::var("ZALO_RUST_UIA_EXTRA_ARGS").unwrap_or_default();
                        // `ZALO_RUST_UIA_ACCOUNT=<name>` uses that account's real
                        // layout and profile, so the native log is the real one.
                        // Otherwise a throwaway sandbox under `_App\_uia_probe`.
                        let layout = match std::env::var("ZALO_RUST_UIA_ACCOUNT") {
                            Ok(acct) if !acct.trim().is_empty() => {
                                paths::AccountLayout::for_account(&root, acct.trim()).ok()
                            }
                            _ => None,
                        }
                        .unwrap_or_else(|| {
                            let sandbox = root.join("_App").join("_uia_probe");
                            let profile = sandbox.join("profile");
                            std::fs::create_dir_all(&profile).ok();
                            std::fs::create_dir_all(sandbox.join("AppData").join("Local")).ok();
                            std::fs::create_dir_all(sandbox.join("AppData").join("Roaming")).ok();
                            zalo::smoke_layout(&sandbox, &profile)
                        });
                        let profile = layout.zalo_data.clone();
                        layout.create_all().ok();
                        // `ZALO_RUST_UIA_STUB=1` launches the OUTER stub instead of
                        // the nested real binary, so the two can be compared.
                        let launch_exe = if std::env::var_os("ZALO_RUST_UIA_STUB").is_some() {
                            dir.join("Zalo.exe")
                        } else {
                            exe.clone()
                        };
                        report.push_str(&format!("launch_exe={:?}\n", launch_exe.display().to_string()));
                        report.push_str(&format!("profile={:?}\n", profile.display().to_string()));
                        match zalo::launch_with_extra_args(
                            &launch_exe,
                            &layout,
                            &profile,
                            extra.split_whitespace(),
                        ) {
                            Ok(instance) => {
                                // Wait up to 20 s for the window, then dump the
                                // UIA names the watcher would match against.
                                let deadline =
                                    std::time::Instant::now() + std::time::Duration::from_secs(20);
                                let mut pids: Vec<u32> = Vec::new();
                                let mut hwnd: isize = 0;
                                while std::time::Instant::now() < deadline {
                                    pids = win32::pids_in_tree(&[instance.pid], "Zalo.exe");
                                    let h = win32::find_main_window_among(&pids);
                                    let h = if h != 0 {
                                        h
                                    } else {
                                        win32::find_main_window(instance.pid, true)
                                    };
                                    if h != 0 {
                                        hwnd = h;
                                        break;
                                    }
                                    std::thread::sleep(std::time::Duration::from_millis(250));
                                }
                                report.push_str(&format!("pids={pids:?}\n"));
                                report.push_str(&format!("hwnd={hwnd}\n"));
                                report.push_str("--- top-level windows (class :: title) ---\n");
                                for pid in &pids {
                                    for w in win32::top_level_windows(*pid) {
                                        report.push_str(&format!(
                                            "  pid={pid} hwnd={} class={:?} title={:?}\n",
                                            w.hwnd, w.class, w.title
                                        ));
                                    }
                                }
                                // Read the native logs the watcher relies on.
                                let roaming = layout.roaming.clone();
                                report.push_str(&format!(
                                    "roaming={:?}\n",
                                    roaming.display().to_string()
                                ));
                                for name in ["log.log", "startup.log"] {
                                    let log = roaming.join("ZaloData").join(name);
                                    if let Ok(text) = std::fs::read_to_string(&log) {
                                        report.push_str(&format!("log[{name}]={text:?}\n"));
                                    } else {
                                        report.push_str(&format!("log[{name}]=(missing)\n"));
                                    }
                                }
                                report.push_str(&format!(
                                    "log_signal={:?}\n",
                                    outdated_watch::scan_profile_log(&roaming)
                                ));
                                if hwnd != 0 {
                                    report.push_str(&format!(
                                        "title={:?}\n",
                                        win32::window_title(hwnd)
                                    ));
                                    let names =
                                        outdated_watch::collect_window_texts(hwnd, &pids);
                                    report
                                        .push_str(&format!("uia_name_count={}\n", names.len()));
                                    for n in names.iter().take(60) {
                                        report.push_str(&format!("  name={n:?}\n"));
                                    }
                                    report.push_str(&format!(
                                        "verdict={:?}\n",
                                        outdated_watch::looks_outdated(&names)
                                    ));
                                } else {
                                    report.push_str("reason=no-window\n");
                                }
                                // Stop only what this probe started.
                                zalo::terminate_job(instance.job);
                                for pid in &pids {
                                    win32::terminate_pid(*pid);
                                }
                                zalo::close_job(instance.job);
                            }
                            Err(e) => report.push_str(&format!("reason=spawn-failed {e}\n")),
                        }
                    } else {
                        report.push_str("reason=no-managed-exe\n");
                    }
                } else {
                    report.push_str("reason=bad-version-dir\n");
                }
            }
            None => report.push_str("reason=no-storage-root\n"),
        }
        let _ = std::fs::write(probe_dir.join("uia.txt"), report);
        return Ok(());
    }

    // ---- 2d. Dev-only registry-fix probe -----------------------------------    //
    // `ZALO_RUST_REGISTRY_FIX=<dir>` applies the one sanctioned registry repair
    // (the `Zalo <version>` Uninstall key) to this machine and reports the
    // before/after. It exists so the repair can be verified for real.
    if let Some(probe_dir) = std::env::var_os("ZALO_RUST_REGISTRY_FIX") {
        let probe_dir = std::path::PathBuf::from(probe_dir);
        let _ = std::fs::create_dir_all(&probe_dir);
        let cfg = config::Config::load();
        let mut report = String::new();
        match cfg.storage_root_path() {
            Some(root) => {
                let version = cfg
                    .selected_version()
                    .map(|s| s.to_string())
                    .or_else(|| app_install::scan_installed(&root).last().map(|v| v.version.clone()))
                    .unwrap_or_default();
                report.push_str(&format!("before={:?}\n", zalo_registry::dump_zalo_keys()));
                if version.is_empty() {
                    report.push_str("outcome=Skipped (không có bản nào được cài)\n");
                } else {
                    match app_install::version_dir(&root, &version) {
                        Ok(dir) => {
                            let outcome = zalo_registry::repair_after_promote(&root, &version, &dir);
                            report.push_str(&format!("outcome={outcome:?}\n"));
                        }
                        Err(e) => report.push_str(&format!("outcome=Skipped ({e})\n")),
                    }
                }
                report.push_str(&format!("after={:?}\n", zalo_registry::dump_zalo_keys()));
            }
            None => report.push_str("outcome=Skipped (chưa chọn thư mục lưu trữ)\n"),
        }
        let _ = std::fs::write(probe_dir.join("registry_fix.txt"), report);
        return Ok(());
    }

    // ---- 2e. Dev-only install probe ----------------------------------------
    //
    // `ZALO_RUST_UPDATE_INSTALL=<storage_root>` (plus `ZALO_RUST_UPDATE_PROBE`
    // as the log folder) drives the *entire* real pipeline headlessly: version
    // check, download, signature check, silent install, smoke test, promote.
    // It exists so the 240 MB install path can be verified without a GUI, and
    // writes only inside the given storage root and log folder.
    if let Some(root) = std::env::var_os("ZALO_RUST_UPDATE_INSTALL") {
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc::channel;
        use std::sync::Arc;

        let root = std::path::PathBuf::from(root);
        let log_dir = std::env::var_os("ZALO_RUST_UPDATE_PROBE")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| root.join("_probe_log"));

        let (evt_tx, evt_rx) = channel::<update::UpdateEvent>();
        let cancel = Arc::new(AtomicBool::new(false));

        // Find the latest version first, then install it.
        let version = match net_winhttp::head_location(update::DOWNLOAD_ENTRY_URL)
            .ok()
            .and_then(|h| h.version())
        {
            Some(v) => v,
            None => {
                let _ = std::fs::write(log_dir.join("install.txt"), "reason=no-version\n");
                return Ok(());
            }
        };

        // `ZALO_RUST_UPDATE_ENSURE=1` drives `do_ensure_latest` (the exact path
        // the pre-flight uses) instead of the raw installer, so the "second run
        // is a no-op" behaviour can be verified without a GUI.
        if std::env::var_os("ZALO_RUST_UPDATE_ENSURE").is_some() {
            let current = app_install::scan_installed(&root)
                .last()
                .map(|v| v.version.clone());
            update::run_ensure_latest_blocking(
                &evt_tx,
                &cancel,
                &root,
                current.as_deref(),
                &version,
            );
        } else {
            update::run_install_blocking(&evt_tx, &cancel, &root, None, &version);
        }

        let mut out = String::new();
        while let Ok(ev) = evt_rx.try_recv() {
            out.push_str(&format!("{ev:?}\n"));
        }
        let _ = std::fs::create_dir_all(&log_dir);
        let _ = std::fs::write(log_dir.join("install.txt"), out);
        return Ok(());
    }

    let single_instance = win32::SingleInstance::acquire();

    let Some(single_instance) = single_instance else {
        // Another manager is already running. A shortcut click (or a second
        // `--launch`) must reach *that* instance instead of silently doing
        // nothing, so the request is forwarded over a per-user named pipe.
        let _ = on_second_instance(&cli);
        return Ok(());
    };

    // (probe moved above the single-instance guard)

    // ---- 3. Channels between the UI thread and the helper threads ----------
    let (ipc_tx, ipc_rx) = std::sync::mpsc::channel::<ipc::Request>();
    let (plan_tx, plan_rx) = std::sync::mpsc::channel::<autostart_plan::AutoStep>();

    // The pipe server needs a way to wake the UI thread. The egui context only
    // exists once eframe has started, so the two share a slot that `ZaloApp`
    // fills in as soon as it is constructed.
    let wake_slot: ui::WakeSlot = std::sync::Arc::new(std::sync::Mutex::new(None));
    let wake_for_ipc = wake_slot.clone();
    if let Err(e) = ipc::spawn_server(ipc_tx, move || ui::wake(&wake_for_ipc)) {
        // Not fatal: the manager still runs, only shortcut forwarding is lost.
        eprintln!("Zalo-Rust: không khởi động được kênh nhận yêu cầu: {e}");
    }
    let _ = plan_tx;

    // ---- 4. Window ---------------------------------------------------------
    //
    // The window is created NORMAL even in autostart mode: egui does not call
    // `update` for a minimized window, and the autostart plan must keep making
    // progress. The UI minimizes itself once every account has been opened (see
    // `ZaloApp`), which is also what keeps the launch sequence observable.
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_title(format!(
            "Zalo-Rust {} (build {}) — Quản lý nhiều tài khoản Zalo",
            ui::APP_VERSION,
            ui::BUILD_STAMP
        ))
        .with_inner_size([920.0, 640.0])
        .with_min_inner_size([720.0, 480.0])
        .with_decorations(true)
        .with_resizable(true)
        .with_maximized(false)
        .with_icon(load_app_icon());

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    // A development build started from a shortcut owns a console window; hide
    // it once, before the UI appears.
    if cli.minimized {
        win32::hide_console_window();
    }

    let startup = Startup {
        cli,
        ipc_rx,
        plan_tx,
        plan_rx,
        wake_slot,
    };
    let guard = single_instance;

    eframe::run_native(
        "Zalo-Rust",
        options,
        Box::new(move |cc| Ok(Box::new(ZaloApp::new(cc, startup, guard)) as Box<dyn eframe::App>)),
    )
}

/// What a *second* Zalo-Rust process does: forward, then exit.
///
/// Returns `true` when the running manager was successfully asked to act.
fn on_second_instance(cli: &cli::Cli) -> bool {
    match &cli.launch {
        // `--launch <account>`: hand the account to the running manager. The
        // client retries for a few seconds because the first instance may still
        // be starting up and therefore not yet listening.
        Some(account) => {
            // Windows only lets the foreground-most process hand the foreground
            // right away, and that process is this one: the user just
            // double-clicked our shortcut. Ask the running manager to show
            // itself and transfer the right to it.
            win32::request_activation_for_own_process();
            match ipc::send_launch(account) {
                Ok(()) => true,
                Err(e) => {
                    report_fatal(
                        "Zalo-Rust — không mở được tài khoản",
                        &format!("{e}\n\nTài khoản: {account}"),
                    );
                    false
                }
            }
        }
        // No arguments: behave exactly as before (come to the front if we can).
        None => {
            if ipc::send_activate().is_ok() {
                true
            } else {
                report_fatal(
                    "Zalo-Rust",
                    "Zalo-Rust đang chạy nhưng chưa sẵn sàng nhận yêu cầu. \
                     Hãy thử lại sau vài giây.",
                );
                false
            }
        }
    }
}

/// Reports a startup failure the user can actually see.
///
/// The release binary has no console, so a message box is used. In a debug build
/// the message also goes to stderr, which keeps automated verification and
/// `cargo test` scenarios readable.
fn report_fatal(title: &str, message: &str) {
    eprintln!("{title}: {message}");
    win32::message_box(title, message, true);
}

/// Builds the window icon from the same procedural blue tile drawn for the
/// executable, so the taskbar and title bar match the installer icon.
fn load_app_icon() -> eframe::egui::IconData {
    const SIZE: u32 = 64;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    let cx = (SIZE as f32 - 1.0) / 2.0;
    let cy = (SIZE as f32 - 1.0) / 2.0;
    let radius = SIZE as f32 / 2.0 - 0.5;

    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = (x as f32 + 0.5 - cx) / radius;
            let fy = (y as f32 + 0.5 - cy) / radius;
            let d = fx.abs().powf(2.6) + fy.abs().powf(2.6);
            let cover = smoothstep(1.05, 0.90, d);

            let t = y as f32 / SIZE as f32;
            // The icon's red channel is a constant 0 across the whole tile;
            // keeping the expression explicit would only make clippy warn about
            // a subtraction of equal operands.
            let r = 0u8;
            let g = (104.0 + (132.0 - 104.0) * t) as u8;
            let b = (255.0) as u8;

            // White chat-bubble glyph.
            let body = superellipse(fx / 0.60, fy / 0.46, 3.0);
            let tail = {
                let tx = (fx + 0.30) / 0.30;
                let ty = (fy - 0.30) / 0.30;
                if ty >= 0.0 && tx >= 0.0 && (tx + ty) <= 1.2 {
                    1.0
                } else {
                    0.0
                }
            };
            let glyph = body.max(tail);

            let rr = (r as f32 + (255.0 - r as f32) * glyph) as u8;
            let gg = (g as f32 + (255.0 - g as f32) * glyph) as u8;
            let bb = (b as f32 + (255.0 - b as f32) * glyph) as u8;

            let idx = ((y * SIZE + x) * 4) as usize;
            rgba[idx] = rr;
            rgba[idx + 1] = gg;
            rgba[idx + 2] = bb;
            rgba[idx + 3] = (cover.clamp(0.0, 1.0) * 255.0) as u8;
        }
    }

    eframe::egui::IconData {
        rgba,
        width: SIZE,
        height: SIZE,
    }
}

fn superellipse(x: f32, y: f32, e: f32) -> f32 {
    let d = x.abs().powf(e) + y.abs().powf(e);
    smoothstep(1.02, 0.92, d)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
