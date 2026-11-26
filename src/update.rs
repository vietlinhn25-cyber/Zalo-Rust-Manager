//! The Zalo update pipeline: version check, download, install, smoke test.
//!
//! Everything slow (network, download, hashing, signature verification, the
//! installer, the smoke test) runs on **one worker thread**; the UI thread only
//! sends commands and drains [`UpdateEvent`]s once per frame. No network call,
//! download or installer ever runs inside `update()` or per frame.
//!
//! ## Download source (verified in Step 0)
//!
//! A single `HEAD https://zalo.me/download/zalo-pc?client_type=windows&os_version=10.0&arch=x64`
//! answers `302` with `Location: https://res-download-pc.zadn.vn/win/ZaloSetup-x64-<version>.exe`.
//! The version is parsed from that file name — **no ~240 MB download is needed to
//! learn the latest version**.
//!
//! ## No C/C++
//!
//! HTTP uses **WinHTTP** through the `windows` crate (system proxy detection and
//! the Windows certificate store, TLS validation always ON). If WinHTTP cannot
//! be initialised the pipeline reports a clear error and offers the guided
//! "use an existing ZaloSetup file" path.

use std::path::PathBuf;

use crate::app_install;

/// The official entry URL for the x64 Windows installer. The version is not in
/// this URL; it appears in the redirect target.
pub const DOWNLOAD_ENTRY_URL: &str =
    "https://zalo.me/download/zalo-pc?client_type=windows&os_version=10.0&arch=x64";

/// Exact hosts we accept. `zalo.me` is the entry point that answers the `302`.
///
/// The download CDN is deliberately matched by **suffix** (see
/// [`ALLOWED_SUFFIXES`]) rather than by exact node name: VNG rotates the edge
/// node in the redirect target (observed `cm-4`, then `tt-59`, …). Pinning a
/// full node name would break on the next rotation and force users onto the
/// "use an existing file" path.
pub const ALLOWED_HOSTS: [&str; 1] = ["zalo.me"];

/// Official domain suffixes. A host is allowed if it equals one of these or is a
/// sub-domain of it. `zadn.vn` is VNG's CDN domain; `zalo.me` is the product
/// domain. Sub-domains are matched with a label boundary, so `evildomain.vn`
/// and `zadn.vn.evil.com` are both rejected.
pub const ALLOWED_SUFFIXES: [&str; 2] = ["zalo.me", "zadn.vn"];

/// The only publisher we accept on the installer's Authenticode signature.
///
/// Verified from the real, valid installer in Step 0. `CertGetNameStringW` with
/// `CERT_NAME_SIMPLE_DISPLAY_TYPE` returns the bare common name
/// (`VNG GROUP JSC`), while a full RDN string is
/// `CN=VNG GROUP JSC, O=VNG GROUP JSC, S=Ho Chi Minh City, C=VN`. Both forms are
/// accepted by [`crate::signature::subject_matches_expected`].
/// Only the CN is pinned (certificates rotate; serial/thumbprint are not stable).
pub const EXPECTED_SIGNER_CN: &str = "VNG GROUP JSC";

/// The required shape of the resolved installer file name.
pub const INSTALLER_NAME_PREFIX: &str = "ZaloSetup-x64-";

/// How long a successful version check is trusted before the network is asked
/// again. One hour keeps a launch responsive while still noticing a new release
/// the same day, and it is what lets an offline launch proceed on the cache.
pub const LATEST_CACHE_SECS: u64 = 60 * 60;

/// Checks that a host is an official Zalo/VNG host.
///
/// An allow-list is used (never a deny-list): the host must either be listed
/// exactly or sit under one of the official domain suffixes on a label
/// boundary. This keeps accepting new CDN nodes VNG may introduce without ever
/// accepting a look-alike domain.
pub fn host_allowed(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    if ALLOWED_HOSTS.iter().any(|a| h == *a) {
        return true;
    }
    ALLOWED_SUFFIXES.iter().any(|suffix| {
        // `h == suffix` or `h` ends with `.suffix`.
        h == *suffix
            || (h.len() > suffix.len() + 1
                && h.ends_with(suffix)
                && h.as_bytes()[h.len() - suffix.len() - 1] == b'.')
    })
}

/// Extracts the host from an `https://host/path` URL (no scheme-only parsing).
pub fn url_host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Strip an optional :port.
    let host = host.split(':').next().unwrap_or("");
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

/// Parses the x64 version out of a resolved installer URL or file name.
///
/// Accepts `.../ZaloSetup-x64-26.11.20.exe` → `26.11.20`. Returns `None` for the
/// legacy x86 file `ZaloSetup-26.11.12.exe`, so an x86 build can never be
/// accepted by mistake.
pub fn parse_x64_version(url_or_name: &str) -> Option<String> {
    let name = url_or_name.rsplit(['/', '\\']).next().unwrap_or(url_or_name);
    let rest = name.strip_prefix(INSTALLER_NAME_PREFIX)?;
    let version = rest.strip_suffix(".exe")?;
    if app_install::validate_version(version).is_ok() {
        Some(version.to_string())
    } else {
        None
    }
}

/// Validates a user-supplied `ZaloSetup-x64-<version>.exe` file name.
pub fn validate_installer_file_name(name: &str) -> Result<String, String> {
    match parse_x64_version(name) {
        Some(v) => Ok(v),
        None => Err(format!(
            "Tệp '{name}' không phải bản ZaloSetup-x64-<phiên bản>.exe hợp lệ. \
             Bản x86 (ZaloSetup-<phiên bản>.exe) không được chấp nhận."
        )),
    }
}

/// What the pipeline is doing right now, for the progress UI.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    CheckingVersion,
    Downloading,
    VerifyingSignature,
    Installing,
    SmokeTesting,
    Done,
    Failed,
}

impl Phase {
    pub fn label(&self) -> &'static str {
        match self {
            Phase::Idle => "Sẵn sàng",
            Phase::CheckingVersion => "Đang kiểm tra phiên bản...",
            Phase::Downloading => "Đang tải ZaloSetup...",
            Phase::VerifyingSignature => "Đang kiểm tra chữ ký...",
            Phase::Installing => "Đang cài đặt vào ổ đĩa lưu trữ...",
            Phase::SmokeTesting => "Đang kiểm tra khởi chạy...",
            Phase::Done => "Hoàn tất",
            Phase::Failed => "Lỗi",
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Phase::CheckingVersion
                | Phase::Downloading
                | Phase::VerifyingSignature
                | Phase::Installing
                | Phase::SmokeTesting
        )
    }
}

/// Events sent from the worker thread to the UI thread.
#[derive(Debug, Clone)]
pub enum UpdateEvent {
    /// The version check found the latest official version.
    LatestVersion { version: String },
    /// The version check failed (offline, blocked, bad answer).
    CheckFailed { reason: String },
    /// Download progress in bytes.
    Progress { done: u64, total: u64 },
    /// A phase transition, with a human-readable detail line.
    Phase { phase: Phase, detail: String },
    /// A line for the collapsible log.
    Log(String),
    /// The whole flow finished; `version` is the now-selected managed version.
    Finished { version: String },
    /// The "make sure we are on the newest version" flow finished.
    ///
    /// `updated` is `true` when an install actually ran (so the caller knows a
    /// relaunch is needed), `false` when the existing version was already fine.
    EnsureLatestDone {
        version: String,
        updated: bool,
    },
    /// The flow failed with a clear reason.
    Failed(String),
    /// A cancelled flow. The app stays consistent; nothing was deleted.
    Cancelled,
}

/// Commands the UI sends to the worker.
///
/// The **storage root travels with the command** rather than being re-read from
/// the config file on the worker thread: the UI already holds the authoritative
/// in-memory `Config`, and re-reading could pick up a half-written file or a
/// different path after the user moved the folder.
#[derive(Debug, Clone)]
pub enum UpdateCommand {
    CheckVersion,
    /// Install the given version into `storage_root`.
    Install {
        storage_root: PathBuf,
        version: String,
    },
    /// Guided mode: install from a user-picked installer file.
    InstallFromFile {
        storage_root: PathBuf,
        path: PathBuf,
        version: String,
    },
    /// Pre-flight: make sure an up-to-date managed version exists, installing
    /// `latest` when `current` is absent or older.
    ///
    /// This is what an automatic pre-flight launch sends. It is idempotent: if
    /// `latest` is already installed the worker reports
    /// [`UpdateEvent::EnsureLatestDone`] with `updated = false` without touching
    /// the network or the disk.
    EnsureLatest {
        storage_root: PathBuf,
        /// The version the caller currently has (`None` when nothing is usable).
        current: Option<String>,
        latest: String,
    },
    Cancel,
}

/// The pure progress/cancel state machine, kept free of I/O so it is unit
/// testable. It answers "should I keep going?" and tracks the byte counter.
#[derive(Debug, Clone, Default)]
pub struct ProgressState {
    pub total: u64,
    pub done: u64,
    pub cancelled: bool,
}

impl ProgressState {
    pub fn new(total: u64) -> Self {
        Self {
            total,
            done: 0,
            cancelled: false,
        }
    }

    /// Records more bytes; returns `false` once cancelled so the reader stops.
    pub fn add(&mut self, bytes: u64) -> bool {
        if self.cancelled {
            return false;
        }
        self.done = self.done.saturating_add(bytes);
        true
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    /// Fraction complete in `0.0..=1.0` (`None` when the total is unknown).
    pub fn fraction(&self) -> Option<f32> {
        if self.total == 0 {
            None
        } else {
            Some((self.done as f32 / self.total as f32).clamp(0.0, 1.0))
        }
    }

    /// `true` when the bytes received match the expected total exactly.
    pub fn size_matches(&self) -> bool {
        self.total > 0 && self.done == self.total
    }
}

/// Formats a byte count as `1,2 / 240,0 MB`.
pub fn progress_text(done: u64, total: u64) -> String {
    format!(
        "{} / {}",
        app_install::human_size(done),
        app_install::human_size(total)
    )
}

/// Space needed for a plan install: the installer size x 3 (download + staging +
/// the final versioned copy, with slack for the temporary expansions). The
/// factor is documented here and shown to the user, so the number is never a
/// mystery.
pub const SPACE_FACTOR: u64 = 3;

/// `true` when `free` bytes are enough for an installer of `installer_size`.
pub fn has_space_for(free: u64, installer_size: u64) -> bool {
    free >= installer_size.saturating_mul(SPACE_FACTOR)
}

/// The human-readable space requirement, e.g. `720,0 MB`.
pub fn required_space_display(installer_size: u64) -> String {
    app_install::human_size(installer_size.saturating_mul(SPACE_FACTOR))
}

/// Free space (in bytes) available on the volume that holds `path`.
///
/// Returns `None` when it cannot be determined (an unusual volume, an offline
/// network share). A `None` never blocks an install on its own; the caller
/// reports "không xác định được dung lượng" and lets the user decide.
#[cfg(windows)]
pub fn free_space(path: &std::path::Path) -> Option<u64> {
    crate::win32::free_space_bytes(path)
}

/// Non-Windows stub.
#[cfg(not(windows))]
pub fn free_space(_path: &std::path::Path) -> Option<u64> {
    None
}

// ---------------------------------------------------------------------------
// Worker thread
// ---------------------------------------------------------------------------

/// A handle to the update worker thread and its channels.
///
/// The worker is spawned once at startup and lives for the process lifetime. It
/// owns the blocking network/install work so the UI thread only ever does a
/// non-blocking `try_recv` once per frame.
pub struct UpdateWorker {
    /// Sends commands to the worker.
    pub cmd_tx: std::sync::mpsc::Sender<UpdateCommand>,
    /// Receives events from the worker (drained once per frame).
    pub evt_rx: std::sync::mpsc::Receiver<UpdateEvent>,
}

impl UpdateWorker {
    /// Starts the worker thread.
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<UpdateCommand>();
        let (evt_tx, evt_rx) = std::sync::mpsc::channel::<UpdateEvent>();
        std::thread::Builder::new()
            .name("zalo-update-worker".to_string())
            .spawn(move || worker_loop(cmd_rx, evt_tx))
            .ok();
        Self { cmd_tx, evt_rx }
    }

    /// Sends a command to the worker. Ignored if the worker has stopped.
    pub fn send(&self, cmd: UpdateCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// Drains all pending events without blocking.
    pub fn drain(&self) -> Vec<UpdateEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.evt_rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

/// The worker loop: waits for commands, runs the blocking work, emits events.
fn worker_loop(
    cmd_rx: std::sync::mpsc::Receiver<UpdateCommand>,
    evt_tx: std::sync::mpsc::Sender<UpdateEvent>,
) {
    // The cancel flag is shared with the download loop.
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            UpdateCommand::CheckVersion => {
                cancel.store(false, std::sync::atomic::Ordering::SeqCst);
                do_check_version(&evt_tx);
            }
            UpdateCommand::Install {
                storage_root,
                version,
            } => {
                cancel.store(false, std::sync::atomic::Ordering::SeqCst);
                do_install(&evt_tx, &cancel, &storage_root, None, &version);
            }
            UpdateCommand::InstallFromFile {
                storage_root,
                path,
                version,
            } => {
                cancel.store(false, std::sync::atomic::Ordering::SeqCst);
                do_install(&evt_tx, &cancel, &storage_root, Some(path), &version);
            }
            UpdateCommand::EnsureLatest {
                storage_root,
                current,
                latest,
            } => {
                cancel.store(false, std::sync::atomic::Ordering::SeqCst);
                do_ensure_latest(&evt_tx, &cancel, &storage_root, current.as_deref(), &latest);
            }
            UpdateCommand::Cancel => {
                cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = evt_tx.send(UpdateEvent::Log("Đã yêu cầu hủy.".to_string()));
            }
        }
    }
}

/// Performs the version check on the worker thread.
fn do_check_version(evt_tx: &std::sync::mpsc::Sender<UpdateEvent>) {
    let _ = evt_tx.send(UpdateEvent::Phase {
        phase: Phase::CheckingVersion,
        detail: "Đang hỏi máy chủ Zalo phiên bản mới nhất...".to_string(),
    });

    match crate::net_winhttp::head_location(DOWNLOAD_ENTRY_URL) {
        Ok(head) => {
            let _ = evt_tx.send(UpdateEvent::Log(format!(
                "HTTP {} · Location: {}",
                head.status,
                head.location.as_deref().unwrap_or("(không có)")
            )));
            match head.version() {
                Some(version) => {
                    let _ = evt_tx.send(UpdateEvent::LatestVersion { version });
                }
                None => {
                    let _ = evt_tx.send(UpdateEvent::CheckFailed {
                        reason: "Máy chủ không trả về tệp ZaloSetup-x64-<phiên bản>.exe. \
                                 Có thể VNG đã đổi cách tải; hãy dùng “Dùng file ZaloSetup có sẵn”."
                            .to_string(),
                    });
                }
            }
        }
        Err(e) => {
            let _ = evt_tx.send(UpdateEvent::CheckFailed {
                reason: e.to_string(),
            });
        }
    }
}

/// `true` when `current` is at least `latest` **and** that version is actually
/// installed on disk, so [`do_ensure_latest`] can short-circuit to a no-op.
///
/// Pure with respect to `current`/`latest` comparison; `installed_latest` is the
/// caller's already-computed "is `latest` present and complete" flag. Kept
/// separate so the short-circuit rule is unit-tested without a filesystem.
fn is_already_current(current: Option<&str>, latest: &str, installed_latest: bool) -> bool {
    let at_least = current
        .map(|c| crate::app_install::compare_versions(c, latest) != std::cmp::Ordering::Less)
        .unwrap_or(false);
    at_least && installed_latest
}

/// Pre-flight worker: make sure `latest` is installed, then report.
///
/// * If `latest` is already installed → [`UpdateEvent::EnsureLatestDone`] with
///   `updated = false`. Nothing is downloaded or written.
/// * Otherwise → run the full [`do_install`] pipeline, then report
///   `EnsureLatestDone` on success or `Failed` on error.
///
/// Idempotent and safe to call before every launch.
fn do_ensure_latest(
    evt_tx: &std::sync::mpsc::Sender<UpdateEvent>,
    cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    root: &std::path::Path,
    current: Option<&str>,
    latest: &str,
) {
    if let Err(e) = app_install::validate_version(latest) {
        let _ = evt_tx.send(UpdateEvent::Failed(e));
        return;
    }

    // Already on the newest version **and that copy is complete** → nothing to
    // do. A folder that has the exe but is missing Electron runtime files is NOT
    // "already current": it produces no window, so we must reinstall over it.
    let installed_now = crate::app_install::version_dir(root, latest)
        .ok()
        .map(|d| crate::app_install::check_payload(&d).is_complete())
        .unwrap_or(false);
    let already = is_already_current(current, latest, installed_now);

    if already && installed_now {
        let _ = evt_tx.send(UpdateEvent::Log(format!(
            "Đã ở bản mới nhất {latest}; không cần cập nhật."
        )));
        let _ = evt_tx.send(UpdateEvent::EnsureLatestDone {
            version: latest.to_string(),
            updated: false,
        });
        return;
    }

    // If a broken copy of `latest` is in the way, move it aside (rename, never
    // delete) so the fresh install can land on the canonical folder name. The
    // broken files are preserved under `Zalo-<version>_broken_<stamp>`.
    if let Ok(dir) = crate::app_install::version_dir(root, latest) {
        if dir.exists() && !crate::app_install::check_payload(&dir).is_complete() {
            let stamp = crate::accounts::format_stamp(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            );
            match crate::app_install::rename_broken_version_aside(root, latest, &stamp) {
                Ok(aside) => {
                    let _ = evt_tx.send(UpdateEvent::Log(format!(
                        "Bản {latest} hiện có bị thiếu tệp; đã chuyển sang {} để cài lại.",
                        aside.display()
                    )));
                }
                Err(e) => {
                    let _ = evt_tx.send(UpdateEvent::Failed(format!(
                        "Không thể cài lại {latest}: {e}"
                    )));
                    return;
                }
            }
        }
    }

    let _ = evt_tx.send(UpdateEvent::Log(format!(
        "Cần bản {latest} (hiện có: {}). Bắt đầu tự cập nhật.",
        current.unwrap_or("(chưa có)")
    )));
    let ok = do_install(evt_tx, cancel, root, None, latest);

    // `do_install` sends `Finished` or `Failed`; translate a success into the
    // `EnsureLatestDone` signal the pre-flight awaits. On failure the caller has
    // already received `Failed`, so no success signal is emitted.
    if ok {
        let _ = evt_tx.send(UpdateEvent::EnsureLatestDone {
            version: latest.to_string(),
            updated: true,
        });
    }
}

/// Runs the full install pipeline: download (unless a file was supplied),
/// verify, install, smoke test, and report.
///
/// ## Why staging is kept (a deliberate choice, not an oversight)
///
/// The spec suggested installing *directly* into the final `_App\Zalo-<version>`
/// folder if the smoke test and failure handling stayed safe. They do not: a
/// failure *after* the installer began would leave a **half-installed**
/// `Zalo-<version>` folder that the resolver would happily pick up on the next
/// launch — exactly the "no half-installed folder" failure the spec forbids.
///
/// Staging + rename makes promotion atomic: the version folder only ever appears
/// complete. The cost of staging was one stale registry key, and that gap is now
/// closed by [`crate::zalo_registry::repair_after_promote`], which runs on both
/// the `Renamed` and `AlreadyExisted` paths.
fn do_install(
    evt_tx: &std::sync::mpsc::Sender<UpdateEvent>,
    cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    root: &std::path::Path,
    from_file: Option<PathBuf>,
    version: &str,
) -> bool {
    // Validate the version before it becomes a path.
    if let Err(e) = app_install::validate_version(version) {
        let _ = evt_tx.send(UpdateEvent::Failed(e));
        return false;
    }

    // The storage root must be a real, usable folder. It arrived with the
    // command (see `UpdateCommand::Install`), never re-read from disk here.
    if !root.is_dir() {
        let _ = evt_tx.send(UpdateEvent::Failed(
            "Chưa chọn thư mục lưu dữ liệu (hoặc thư mục không tồn tại). Hãy chọn thư mục lưu \
             trước khi cập nhật."
                .to_string(),
        ));
        return false;
    }

    if let Err(e) = app_install::ensure_app_dirs(root) {
        let _ = evt_tx.send(UpdateEvent::Failed(format!(
            "Không tạo được thư mục _App: {e}"
        )));
        return false;
    }

    let stamp = now_stamp();
    let staging = match app_install::new_staging_dir(root, &stamp) {
        Ok(d) => d,
        Err(e) => {
            let _ = evt_tx.send(UpdateEvent::Failed(format!(
                "Không tạo được thư mục tạm: {e}"
            )));
            return false;
        }
    };
    let scratch = app_install::staging_tmp(&staging);

    // ---- 1. Obtain the installer -------------------------------------------
    let installer = match from_file {
        Some(path) => {
            let _ = evt_tx.send(UpdateEvent::Log(format!(
                "Dùng tệp có sẵn: {}",
                path.display()
            )));
            path
        }
        None => {
            let dest = match app_install::installer_path(root, version) {
                Ok(p) => p,
                Err(e) => {
                    let _ = evt_tx.send(UpdateEvent::Failed(e));
                    return false;
                }
            };
            if dest.is_file() {
                let _ = evt_tx.send(UpdateEvent::Log(format!(
                    "Đã có sẵn bộ cài: {}",
                    dest.display()
                )));
                dest
            } else {
                match download_installer(evt_tx, cancel, root, version) {
                    Ok(p) => p,
                    Err(msg) => {
                        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                            let _ = evt_tx.send(UpdateEvent::Cancelled);
                        } else {
                            let _ = evt_tx.send(UpdateEvent::Failed(msg));
                        }
                        // An abandoned staging folder is renamed aside, never deleted.
                        app_install::rename_staging_aside(
                            &staging,
                            &app_install::app_root(root).join(format!("_failed_{stamp}")),
                        );
                        return false;
                    }
                }
            }
        }
    };

    // ---- 2. Verify the signature -------------------------------------------
    let _ = evt_tx.send(UpdateEvent::Phase {
        phase: Phase::VerifyingSignature,
        detail: "Đang kiểm tra chữ ký số của bộ cài...".to_string(),
    });
    let sig = crate::signature::verify_file(&installer);
    let _ = evt_tx.send(UpdateEvent::Log(sig.reason_text()));
    if !sig.is_trusted() {
        let _ = evt_tx.send(UpdateEvent::Failed(sig.reason_text()));
        app_install::rename_staging_aside(
            &staging,
            &app_install::app_root(root).join(format!("_failed_{stamp}")),
        );
        return false;
    }
    if let Some(subject) = sig.subject() {
        let _ = evt_tx.send(UpdateEvent::Log(format!("Nhà phát hành: {subject}")));
    }

    // ---- 3. Disk space ------------------------------------------------------
    let installer_size = std::fs::metadata(&installer).map(|m| m.len()).unwrap_or(0);
    if let Some(free) = free_space(root) {
        if !has_space_for(free, installer_size) {
            let _ = evt_tx.send(UpdateEvent::Failed(format!(
                "Không đủ dung lượng trên ổ đĩa lưu trữ: cần khoảng {} (bộ cài × {}), còn trống {}.",
                required_space_display(installer_size),
                SPACE_FACTOR,
                app_install::human_size(free)
            )));
            app_install::rename_staging_aside(
                &staging,
                &app_install::app_root(root).join(format!("_failed_{stamp}")),
            );
            return false;
        }
    }

    // ---- 4. Run the installer into the staging folder ----------------------
    let _ = evt_tx.send(UpdateEvent::Phase {
        phase: Phase::Installing,
        detail: "Đang cài Zalo vào ổ đĩa lưu trữ...".to_string(),
    });
    let expected_inner = crate::installer::expected_inner_exe(version);
    match crate::installer::run_installer(&installer, &staging, &scratch, &expected_inner) {
        Ok(report) => {
            let _ = evt_tx.send(UpdateEvent::Log(format!(
                "Bộ cài kết thúc (mã {}). Vùng tạm {} dùng {}.",
                report.exit_code,
                report.scratch.display(),
                app_install::human_size(report.scratch_bytes)
            )));
            // Stop any Zalo the installer auto-launched (tracked PIDs only).
            for pid in report.leftover_pids {
                crate::win32::terminate_pid(pid);
            }
        }
        Err(e) => {
            let _ = evt_tx.send(UpdateEvent::Failed(e.to_string()));
            app_install::rename_staging_aside(
                &staging,
                &app_install::app_root(root).join(format!("_failed_{stamp}")),
            );
            return false;
        }
    }

    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        let _ = evt_tx.send(UpdateEvent::Cancelled);
        app_install::rename_staging_aside(
            &staging,
            &app_install::app_root(root).join(format!("_failed_{stamp}")),
        );
        return false;
    }

    // ---- 5. Smoke test ------------------------------------------------------
    let _ = evt_tx.send(UpdateEvent::Phase {
        phase: Phase::SmokeTesting,
        detail: "Đang thử khởi chạy Zalo mới...".to_string(),
    });
    let exe = staging.join(&expected_inner);
    let sandbox = staging.join("smoke");
    let profile = sandbox.join("profile");
    let smoke = crate::smoke::run(&crate::smoke::SmokePlan {
        exe: &exe,
        profile_dir: &profile,
        sandbox_root: &sandbox,
        timeout: crate::smoke::DEFAULT_TIMEOUT,
    });
    let _ = evt_tx.send(UpdateEvent::Log(smoke.reason_text()));
    if !smoke.is_ok() {
        let _ = evt_tx.send(UpdateEvent::Failed(format!(
            "Zalo mới không vượt qua kiểm tra khởi chạy: {}",
            smoke.reason_text()
        )));
        app_install::rename_staging_aside(
            &staging,
            &app_install::app_root(root).join(format!("_failed_{stamp}")),
        );
        return false;
    }

    // ---- 6. Promote staging → Zalo-<version> --------------------------------
    let promoted = match app_install::promote_staging(root, &staging, version, &stamp) {
        Ok(app_install::PromoteOutcome::Renamed { version, dir }) => {
            let _ = evt_tx.send(UpdateEvent::Phase {
                phase: Phase::Done,
                detail: format!("Đã cài Zalo {version} vào ổ đĩa lưu trữ."),
            });
            // Repair the Uninstall key VNG's installer created, so Revo shows a
            // path that exists (see `zalo_registry` for the exact limits).
            let outcome = crate::zalo_registry::repair_after_promote(root, &version, &dir);
            let _ = evt_tx.send(UpdateEvent::Log(repair_log_line(&outcome)));
            let _ = evt_tx.send(UpdateEvent::Finished { version });
            true
        }
        Ok(app_install::PromoteOutcome::AlreadyExisted {
            version,
            failed_dir,
            ..
        }) => {
            let _ = evt_tx.send(UpdateEvent::Log(format!(
                "Phiên bản {version} đã tồn tại; bản cài mới được giữ ở {}.",
                failed_dir.display()
            )));
            // The version already existed from an earlier run, so the Uninstall
            // key VNG's installer created may still point at a now-deleted
            // staging folder. Repair it here too — this is precisely the state
            // that left Revo showing a path that does not exist.
            if let Ok(dir) = app_install::version_dir(root, &version) {
                let outcome = crate::zalo_registry::repair_after_promote(root, &version, &dir);
                let _ = evt_tx.send(UpdateEvent::Log(repair_log_line(&outcome)));
            }
            let _ = evt_tx.send(UpdateEvent::Finished { version });
            true
        }
        Err(e) => {
            let _ = evt_tx.send(UpdateEvent::Failed(e));
            app_install::rename_staging_aside(
                &staging,
                &app_install::app_root(root).join(format!("_failed_{stamp}")),
            );
            false
        }
    };
    promoted
}

/// A short Vietnamese log line describing an Uninstall-key repair outcome.
fn repair_log_line(outcome: &crate::zalo_registry::RepairOutcome) -> String {
    use crate::zalo_registry::RepairOutcome as R;
    match outcome {
        R::Repaired { key_path, changes } => format!(
            "Đã sửa khóa Uninstall của Zalo ({key_path}): {} giá trị trỏ về thư mục cuối.",
            changes.len()
        ),
        R::AlreadyCorrect { key_path } => {
            format!("Khóa Uninstall của Zalo ({key_path}) đã trỏ đúng thư mục cuối.")
        }
        R::NotFound => "Không thấy khóa Uninstall của Zalo (bỏ qua).".to_string(),
        R::NotOurs { key_path, pointing_at } => format!(
            "Khóa Uninstall ({key_path}) trỏ ra ngoài _App ({pointing_at}); giữ nguyên."
        ),
        R::Skipped { reason } => format!("Bỏ qua sửa khóa Uninstall: {reason}."),
    }
}

/// Blocking entry point for the dev-only headless install probe.
///
/// This is exactly the same pipeline the worker thread runs; it is exposed so
/// the real 240 MB install can be exercised without a GUI. It is not called
/// from the UI.
pub fn run_install_blocking(
    evt_tx: &std::sync::mpsc::Sender<UpdateEvent>,
    cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    root: &std::path::Path,
    from_file: Option<PathBuf>,
    version: &str,
) {
    do_install(evt_tx, cancel, root, from_file, version);
}

/// Drives [`do_ensure_latest`] directly, bypassing the worker thread.
///
/// This is the exact code path the launch pre-flight uses, so a headless caller
/// (the development probe) can verify that a second run for an already-current
/// version is a true no-op: it emits `EnsureLatestDone { updated: false }` and
/// touches neither the network nor the disk.
pub fn run_ensure_latest_blocking(
    evt_tx: &std::sync::mpsc::Sender<UpdateEvent>,
    cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    root: &std::path::Path,
    current: Option<&str>,
    latest: &str,
) {
    do_ensure_latest(evt_tx, cancel, root, current, latest);
}

/// Downloads the installer to `_App\_downloads\ZaloSetup-<version>.exe`, streaming
/// to a `.part` file and renaming on completion. Returns the final path.
fn download_installer(
    evt_tx: &std::sync::mpsc::Sender<UpdateEvent>,
    cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    root: &std::path::Path,
    version: &str,
) -> Result<PathBuf, String> {
    let dest = app_install::installer_path(root, version)?;
    let part = app_install::installer_part_path(root, version)?;

    let _ = evt_tx.send(UpdateEvent::Phase {
        phase: Phase::Downloading,
        detail: format!("Đang tải ZaloSetup {version}..."),
    });

    // Learn the exact download URL from a HEAD (redirect disabled).
    let head =
        crate::net_winhttp::head_location(DOWNLOAD_ENTRY_URL).map_err(|e| e.to_string())?;
    let url = head
        .location
        .ok_or_else(|| "Máy chủ Zalo không trả về địa chỉ tải.".to_string())?;
    let _ = evt_tx.send(UpdateEvent::Log(format!("Tải từ: {url}")));

    // The file name must be the x64 build for exactly this version.
    let url_version = parse_x64_version(&url)
        .ok_or_else(|| "Địa chỉ tải không phải bản ZaloSetup-x64.".to_string())?;
    if url_version != version {
        return Err(format!(
            "Máy chủ trả về phiên bản {url_version}, không khớp {version}."
        ));
    }

    let cancel_flag = cancel.clone();
    let progress = move |delta: u64| -> bool {
        if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        let _ = evt_tx.send(UpdateEvent::Progress {
            done: delta, // delta this tick; the UI accumulates
            total: 0,
        });
        true
    };

    let written = crate::net_winhttp::download_to_file(&url, &part, &progress)
        .map_err(|e| e.to_string())?;
    let _ = evt_tx.send(UpdateEvent::Log(format!(
        "Đã tải {} vào {}",
        app_install::human_size(written),
        part.display()
    )));

    // Rename `.part` → `.exe` (same volume; keeps the `.part` folder clean).
    if std::fs::rename(&part, &dest).is_err() {
        // Fall back to a copy so we never require a delete.
        std::fs::copy(&part, &dest)
            .map_err(|e| format!("Không hoàn tất được tệp tải: {e}"))?;
    }
    Ok(dest)
}

/// A filesystem-safe timestamp for staging folders: `YYYYMMDD_HHMMSS` UTC.
pub fn now_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Reuse the account module's formatter so the format is identical.
    crate::accounts::format_stamp(secs)
}

/// Seconds since the Unix epoch, for the latest-version cache lifetime.
pub fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_allow_list_accepts_only_official_hosts() {
        assert!(host_allowed("zalo.me"));
        assert!(host_allowed("ZALO.ME"));
        assert!(host_allowed("res-download-pc.zadn.vn"));
        assert!(host_allowed("res-download-pc-te-vnso-cm-4.zadn.vn"));
        // A *rotated* CDN node must still pass: VNG moved the edge node from
        // `cm-4` to `tt-59` between checks, so a fixed node list would break.
        assert!(host_allowed("res-download-pc-te-vnso-tt-59.zadn.vn"));
        for bad in [
            "evil.com",
            "zalo.me.evil.com",
            "res-download-pc.zadn.vn.evil.com",
            "download.com",
            "notzadn.vn",
            "zadn.vn.evil.com",
            "evilzalo.me",
            "zalo.me.attacker.net",
        ] {
            assert!(!host_allowed(bad), "must reject {bad}");
        }
    }

    #[test]
    fn url_host_parses_https_only() {
        assert_eq!(
            url_host("https://zalo.me/download/zalo-pc?x=1"),
            Some("zalo.me")
        );
        assert_eq!(
            url_host("https://res-download-pc.zadn.vn/win/ZaloSetup-x64-26.11.20.exe"),
            Some("res-download-pc.zadn.vn")
        );
        assert_eq!(url_host("http://zalo.me"), None);
        assert_eq!(url_host("https://"), None);
    }

    #[test]
    fn x64_version_parses_and_rejects_legacy_x86() {
        assert_eq!(
            parse_x64_version("https://res-download-pc.zadn.vn/win/ZaloSetup-x64-26.11.20.exe")
                .as_deref(),
            Some("26.11.20")
        );
        assert_eq!(
            parse_x64_version("ZaloSetup-x64-26.11.20.exe").as_deref(),
            Some("26.11.20")
        );
        // The legacy x86 file must never be accepted.
        assert_eq!(parse_x64_version("ZaloSetup-26.11.12.exe"), None);
        assert_eq!(parse_x64_version("ZaloSetup-x64-.exe"), None);
        assert_eq!(parse_x64_version("ZaloSetup-x64-abc.exe"), None);
    }

    #[test]
    fn installer_file_name_validation() {
        assert_eq!(
            validate_installer_file_name("ZaloSetup-x64-26.11.20.exe").unwrap(),
            "26.11.20"
        );
        assert!(validate_installer_file_name("ZaloSetup-26.11.12.exe").is_err());
        assert!(validate_installer_file_name("setup.exe").is_err());
    }

    #[test]
    fn progress_state_tracks_cancel_and_completion() {
        let mut p = ProgressState::new(100);
        assert!(p.add(40));
        assert_eq!(p.fraction(), Some(0.4));
        assert!(!p.size_matches());
        assert!(p.add(60));
        assert!(p.size_matches());
        assert_eq!(p.fraction(), Some(1.0));

        // After cancel, `add` refuses and the reader stops.
        let mut q = ProgressState::new(100);
        q.cancel();
        assert!(!q.add(10));
        assert_eq!(q.done, 0);
        assert!(q.cancelled);

        // Unknown total → no fraction, but still not "complete".
        let r = ProgressState::new(0);
        assert_eq!(r.fraction(), None);
        assert!(!r.size_matches());
    }

    #[test]
    fn space_check_uses_the_documented_factor() {
        let one_gb = 1024 * 1024 * 1024u64;
        // 240 MB installer needs ~720 MB free.
        assert!(!has_space_for(700 * 1024 * 1024, 240 * 1024 * 1024));
        assert!(has_space_for(800 * 1024 * 1024, 240 * 1024 * 1024));
        assert!(has_space_for(one_gb, 240 * 1024 * 1024));
        assert_eq!(SPACE_FACTOR, 3);
    }

    #[test]
    fn ensure_latest_short_circuits_only_when_current_and_installed() {
        // Current == latest and physically installed → no-op.
        assert!(is_already_current(Some("26.11.20"), "26.11.20", true));
        // Current newer than latest and installed → still no-op (never downgrade).
        assert!(is_already_current(Some("26.11.30"), "26.11.20", true));
        // Older → must update.
        assert!(!is_already_current(Some("24.10.1"), "26.11.20", true));
        // Correct version string, but the folder is not actually installed → the
        // short-circuit must NOT fire, or a launch would proceed with nothing.
        assert!(!is_already_current(Some("26.11.20"), "26.11.20", false));
        // No managed version at all → update.
        assert!(!is_already_current(None, "26.11.20", true));
        assert!(!is_already_current(None, "26.11.20", false));
    }

    /// REGRESSION for the Step 0 root cause: the "is `latest` installed?" gate must
    /// look at the *whole* payload, not just the exe. A folder that has `Zalo.exe`
    /// but none of the Electron runtime files reports `false`, so the update
    /// pipeline reinstalls instead of short-circuiting into a launch that can never
    /// open a window.
    #[test]
    fn a_broken_payload_is_not_treated_as_already_current() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("zalo_rust_ensure_{stamp}"));
        std::fs::create_dir_all(&root).unwrap();

        // The broken layout: exe present, runtime files absent.
        let dir = crate::app_install::version_dir(&root, "26.11.20").unwrap();
        let inner = dir.join("Zalo-26.11.20");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(dir.join("Zalo.exe"), b"MZ").unwrap();
        std::fs::write(inner.join("Zalo.exe"), b"MZ-real").unwrap();

        let installed_now = crate::app_install::version_dir(&root, "26.11.20")
            .ok()
            .map(|d| crate::app_install::check_payload(&d).is_complete())
            .unwrap_or(false);
        assert!(
            !installed_now,
            "a loader-less copy must not count as installed"
        );
        assert!(!is_already_current(Some("26.11.20"), "26.11.20", installed_now));

        // The manager's launch resolution must also refuse it, so belt-and-braces
        // the two paths agree.
        assert!(crate::app_install::apply_best_managed(&root, None).is_none());
    }
}
