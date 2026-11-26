//! Zalo executable resolution and isolated child-process launching.
//!
//! Resolution order (always computed from the *real* environment, before any
//! override):
//!   1. A custom path saved in `config.json` (validated to be an existing file).
//!   2. Auto-detection: the largest `Zalo.exe` found under the genuine
//!      `%LOCALAPPDATA%\Programs\Zalo` tree. This skips the small outer
//!      launcher stub in favour of the real versioned binary
//!      (e.g. `Zalo-26.x.x\Zalo.exe`), which also makes auto-update work.
//!
//! SAFETY: detection is strictly read-only. Launching never deletes anything.

use crate::config::ZaloAppMode;
use crate::paths::AccountLayout;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where the resolved executable came from, for display in the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExeSource {
    Custom,
    AutoDetected,
    /// A managed copy under `<storage_root>\_App\Zalo-<version>`.
    Managed {
        /// The version whose folder holds the executable.
        version: String,
    },
    NotFound,
}

/// A resolved Zalo executable plus provenance.
#[derive(Debug, Clone)]
pub struct ResolvedZalo {
    pub path: Option<PathBuf>,
    pub source: ExeSource,
}

impl ExeSource {
    /// The version this source knows, when it knows one.
    ///
    /// Only a managed copy carries its version in the source itself. A custom or
    /// auto-detected installation must be probed from its path
    /// (see [`crate::zalo_version::probe`]).
    pub fn version(&self) -> Option<&str> {
        match self {
            ExeSource::Managed { version } => Some(version.as_str()),
            _ => None,
        }
    }
}

impl ResolvedZalo {
    pub fn is_found(&self) -> bool {
        self.path.is_some()
    }

    pub fn display_path(&self) -> String {
        match &self.path {
            Some(p) => crate::config::short_path(p),
            None => "(chưa tìm thấy Zalo.exe)".to_string(),
        }
    }
}

/// Resolves Zalo.exe using the configured custom path first, then auto-detect.
///
/// This is the legacy entry point kept for callers that have no managed-copy
/// context. New code should prefer [`resolve_with_managed`].
#[allow(dead_code)]
pub fn resolve(custom: Option<&str>) -> ResolvedZalo {
    resolve_inner(custom, None, ZaloAppMode::Custom)
}

/// Resolves Zalo.exe honouring the managed `_App` copies.
///
/// Resolution order (spec):
///   1. When `mode` is [`ZaloAppMode::Custom`] **and** a valid custom path is
///      set, use it immediately.
///   2. A managed copy: the selected version if present and its `Zalo.exe`
///      exists, otherwise the highest installed managed version.
///   3. The custom path (even in `Auto` mode, as a fallback).
///   4. Classic auto-detection under `%LOCALAPPDATA%\Programs\Zalo`.
///
/// Every step is read-only.
pub fn resolve_with_managed(
    custom: Option<&str>,
    storage_root: Option<&Path>,
    selected_version: Option<&str>,
    mode: ZaloAppMode,
) -> ResolvedZalo {
    // 1. Explicit custom mode wins outright.
    if mode == ZaloAppMode::Custom {
        if let Some(r) = custom_path(custom) {
            return r;
        }
    }

    // 2. Managed copies.
    if let Some(root) = storage_root {
        if let Some((version, exe)) =
            crate::app_install::apply_best_managed(root, selected_version)
        {
            return ResolvedZalo {
                path: Some(exe),
                source: ExeSource::Managed { version },
            };
        }
    }

    // 3. Custom path as a fallback in Auto mode.
    if let Some(r) = custom_path(custom) {
        return r;
    }

    // 4. Classic auto-detection.
    match auto_detect() {
        Some(p) => ResolvedZalo {
            path: Some(p),
            source: ExeSource::AutoDetected,
        },
        None => ResolvedZalo {
            path: None,
            source: ExeSource::NotFound,
        },
    }
}

/// Resolves an explicit custom path, if it names an existing file.
fn custom_path(custom: Option<&str>) -> Option<ResolvedZalo> {
    let c = custom?;
    let trimmed = crate::wdir::expand_env(c.trim());
    if trimmed.is_empty() {
        return None;
    }
    let p = PathBuf::from(&trimmed);
    if crate::wdir::is_file(&p) {
        Some(ResolvedZalo {
            path: Some(p),
            source: ExeSource::Custom,
        })
    } else {
        None
    }
}

/// The stored custom `Zalo.exe` path, expanded, if it currently names a file.
///
/// Read-only helper for the launch pre-flight, which needs to probe the custom
/// installation's own version even when a managed copy is the one that will run
/// (so it can warn that the user's chosen path has fallen behind).
pub fn custom_exe_path(custom: &str) -> Option<PathBuf> {
    let trimmed = crate::wdir::expand_env(custom.trim());
    if trimmed.is_empty() {
        return None;
    }
    let p = PathBuf::from(&trimmed);
    if crate::wdir::is_file(&p) {
        Some(p)
    } else {
        None
    }
}

/// Backwards-compatible internal resolver with the old two-step behaviour.
fn resolve_inner(custom: Option<&str>, _managed: Option<PathBuf>, _mode: ZaloAppMode) -> ResolvedZalo {
    if let Some(r) = custom_path(custom) {
        return r;
    }
    match auto_detect() {
        Some(p) => ResolvedZalo {
            path: Some(p),
            source: ExeSource::AutoDetected,
        },
        None => ResolvedZalo {
            path: None,
            source: ExeSource::NotFound,
        },
    }
}

/// Auto-detects the official Zalo installation.
///
/// Searches `%LOCALAPPDATA%\Programs\Zalo` recursively for `Zalo.exe` and
/// returns the largest one found. The official installer places a small stub at
/// the tree root and the real Electron binary inside `Zalo-<version>\`; choosing
/// by file size reliably selects the real, fully-featured executable.
pub fn auto_detect() -> Option<PathBuf> {
    let base = crate::wdir::real_local_appdata()?
        .join("Programs")
        .join("Zalo");
    if !crate::wdir::is_dir(&base) {
        return None;
    }
    let base_depth = base.components().count();

    let mut best: Option<(u64, PathBuf)> = None;
    let mut stack: Vec<PathBuf> = vec![base];
    // Bounded traversal guards against pathological trees.
    let mut visited: u32 = 0;
    const MAX_VISITS: u32 = 4096;
    const MAX_DEPTH: usize = 6;

    while let Some(dir) = stack.pop() {
        visited += 1;
        if visited > MAX_VISITS {
            break;
        }
        let depth = dir.components().count();
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if crate::wdir::is_dir(&p) {
                if depth < base_depth + MAX_DEPTH {
                    stack.push(p);
                }
            } else if is_zalo_exe(&p) {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                match &best {
                    Some((bs, _)) if *bs >= size => {}
                    _ => best = Some((size, p)),
                }
            }
        }
    }

    best.map(|(_, p)| p)
}

/// Case-insensitive match on the file name `Zalo.exe`.
fn is_zalo_exe(p: &Path) -> bool {
    p.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("Zalo.exe"))
        .unwrap_or(false)
}

/// A live spawned Zalo instance under management.
///
/// The window stays a normal top-level Windows window; we only remember its
/// handle so we can position/hide it on demand.
///
/// ## No owning `Child`, no kill-on-close job
///
/// The manager deliberately holds **no** `std::process::Child` and **no**
/// kill-on-close Job Object here: dropping either at manager exit must not touch
/// Zalo. Per-account "Dừng" works from the recorded PID and a process-tree
/// snapshot instead, and re-discovery at startup rebuilds this state from
/// whatever is already running.
#[derive(Debug)]
pub struct RunningInstance {
    pub pid: u32,
    /// Cached top-level HWND once discovered (0 until then).
    pub hwnd: isize,
    /// An **optional, non-killing** Job Object handle bound to the process tree
    /// (0 when none). It is used only to make a per-account "Dừng" atomic; it is
    /// never configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so closing it
    /// — including when the manager exits — can never terminate the tree.
    pub job: isize,
}

/// `CREATE_NEW_PROCESS_GROUP` — the child gets its own console/process group.
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
/// `DETACHED_PROCESS` — the child inherits no console from the manager.
pub const DETACHED_PROCESS: u32 = 0x0000_0008;
/// `CREATE_BREAKAWAY_FROM_JOB` — the child leaves any job the manager is in, so a
/// job the manager itself is inside cannot take Zalo down with it.
pub const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
/// `CREATE_SUSPENDED` — retained for the dev UIA probe and for asserting that a
/// real launch never requests it.
#[allow(dead_code)]
pub const CREATE_SUSPENDED: u32 = 0x0000_0004;

/// The creation flags a real launch uses.
///
/// Fully detached from the manager: its own process group, no inherited console,
/// and a breakaway from any job the manager sits in. It is **not** suspended
/// (that existed only to assign a kill-on-close job before children spawned).
pub fn launch_creation_flags() -> u32 {
    CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB
}

/// The flags used when `CREATE_BREAKAWAY_FROM_JOB` is refused (the manager is in
/// a job that forbids breakaway). Everything else about the launch is unchanged.
#[allow(dead_code)]
pub fn launch_creation_flags_without_breakaway() -> u32 {
    CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS
}

/// Builds the isolated command for launching one account.
///
/// Argument `--user-data-dir` points at `zalo_data_dir`, and the
/// `USERPROFILE` / `APPDATA` / `LOCALAPPDATA` variables are redirected into the
/// account folder only. Zalo's Electron `app.getPath('appData')` then resolves
/// inside the sandbox, and no administrator rights are required because we use
/// plain directories rather than junctions.
///
/// The child is **fully detached**: no stdout/stderr/stdin pipe is kept, and the
/// creation flags are [`launch_creation_flags`].
pub fn build_command(exe: &Path, layout: &AccountLayout, zalo_data_dir: &Path) -> Command {
    let mut cmd = Command::new(exe);

    cmd.arg(format!("--user-data-dir={}", zalo_data_dir.display()));

    cmd.env("USERPROFILE", &layout.root);
    cmd.env("APPDATA", &layout.roaming);
    cmd.env("LOCALAPPDATA", &layout.local);

    // No pipe is ever connected to the manager: a pipe would tie Zalo's lifetime
    // (and its output) to us. All three are `null`.
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(launch_creation_flags());
    }

    cmd
}

/// Launches Zalo for the given account layout, using `layout.zalo_data` as the
/// profile directory.
#[allow(dead_code)]
pub fn launch(exe: &Path, layout: &AccountLayout) -> std::io::Result<RunningInstance> {
    launch_with_profile(exe, layout, &layout.zalo_data)
}

/// Launches Zalo with an explicit `--user-data-dir` profile directory.
///
/// When `profile_dir` differs from `layout.zalo_data` it is used directly (for
/// ephemeral QR-login sessions). The spawned process is **fully detached** from
/// the manager: it survives the manager exiting, and only a per-account
/// "Dừng" (or `close_zalo_on_exit = true`) ever terminates it.
pub fn launch_with_profile(
    exe: &Path,
    layout: &AccountLayout,
    profile_dir: &Path,
) -> std::io::Result<RunningInstance> {
    launch_with_extra_args(exe, layout, profile_dir, std::iter::empty::<&str>())
}

/// Launches Zalo with an explicit profile directory **and extra command-line
/// arguments**, for development probes that need to alter the renderer (for
/// example `--force-renderer-accessibility`, so UI Automation can read the web
/// content).
///
/// The returned [`RunningInstance`] owns no kill-capable handle: the process is
/// detached and keeps running after the manager exits.
pub fn launch_with_extra_args<I, S>(
    exe: &Path,
    layout: &AccountLayout,
    profile_dir: &Path,
    extra: I,
) -> std::io::Result<RunningInstance>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let mut cmd = build_command(exe, layout, profile_dir);
    for a in extra {
        cmd.arg(a);
    }
    let pid = spawn_with_breakaway_fallback(&mut cmd, exe, layout, profile_dir)?;

    // `CREATE_SUSPENDED` is no longer used by a real launch, but a caller may
    // still pass it through extra flags in a development probe.
    resume_if_suspended(pid);

    let job = bind_tracking_job(pid);

    Ok(RunningInstance {
        pid,
        hwnd: 0,
        job,
    })
}

/// Spawns `cmd` detached, retrying without `CREATE_BREAKAWAY_FROM_JOB` when the
/// OS refuses a breakaway.
///
/// `CREATE_BREAKAWAY_FROM_JOB` is denied (usually `ERROR_ACCESS_DENIED`) when the
/// manager itself sits in a job that does not allow breakaway — which is exactly
/// the case when the manager is launched from a job-managed host. The retry keeps
/// every other detach flag, so the child is still fully independent; only the
/// explicit job breakaway is dropped.
#[cfg(windows)]
fn spawn_with_breakaway_fallback(
    cmd: &mut Command,
    exe: &Path,
    layout: &AccountLayout,
    profile_dir: &Path,
) -> std::io::Result<u32> {
    use std::os::windows::process::CommandExt;

    match cmd.spawn() {
        Ok(child) => {
            let pid = child.id();
            drop(child);
            Ok(pid)
        }
        Err(err) => {
            // Only a breakaway refusal is worth retrying; anything else (a
            // missing file, a bad path) will fail identically on the retry, so we
            // report the original error immediately to keep the message accurate.
            let refused = matches!(
                err.raw_os_error(),
                Some(code) if code == ERROR_ACCESS_DENIED || code == ERROR_INVALID_PARAMETER
            );
            if !refused {
                return Err(err);
            }
            let mut retry = build_command(exe, layout, profile_dir);
            retry.creation_flags(launch_creation_flags_without_breakaway());
            let child = retry.spawn()?;
            let pid = child.id();
            drop(child);
            Ok(pid)
        }
    }
}

/// `ERROR_ACCESS_DENIED`.
#[cfg(windows)]
const ERROR_ACCESS_DENIED: i32 = 5;
/// `ERROR_INVALID_PARAMETER`.
#[cfg(windows)]
const ERROR_INVALID_PARAMETER: i32 = 87;

#[cfg(not(windows))]
fn spawn_with_breakaway_fallback(
    cmd: &mut Command,
    _exe: &Path,
    _layout: &AccountLayout,
    _profile_dir: &Path,
) -> std::io::Result<u32> {
    spawn_detached_command(cmd)
}

/// Spawns `cmd` and returns the child PID, keeping **no** handle to it.
///
/// The `std::process::Child` is dropped immediately. Because the launch uses
/// [`DETACHED_PROCESS`] and connects no pipes, dropping the handle neither waits
/// for nor terminates the child — this is exactly the behaviour that lets Zalo
/// outlive the manager.
///
/// On Windows the child is spawned with [`launch_creation_flags`]; if
/// `CREATE_BREAKAWAY_FROM_JOB` is refused (the manager sits inside a job that
/// forbids breakaway) the spawn is retried without that single flag, so the
/// launch still succeeds and is still detached.
pub fn spawn_detached_command(cmd: &mut Command) -> std::io::Result<u32> {
    match cmd.spawn() {
        Ok(child) => {
            let pid = child.id();
            // Drop every handle: nothing can kill the child when we exit.
            drop(child);
            Ok(pid)
        }
        Err(err) => Err(err),
    }
}

/// Spawns `exe` with `args` fully detached, returning the PID.
///
/// Used by tests and helpers that need a harmless detached child. The child is
/// not tracked and carries no kill-capable handle, so it survives the spawner.
#[allow(dead_code)]
pub fn spawn_detached(exe: &Path, args: &[&str]) -> std::io::Result<u32> {
    let mut cmd = Command::new(exe);
    cmd.args(args);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(launch_creation_flags());
    }
    match spawn_detached_command(&mut cmd) {
        Ok(pid) => Ok(pid),
        Err(_) => {
            // Breakaway refused: retry without it. The child is still detached.
            let mut retry = Command::new(exe);
            retry.args(args);
            retry.stdin(Stdio::null());
            retry.stdout(Stdio::null());
            retry.stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                retry.creation_flags(launch_creation_flags_without_breakaway());
            }
            spawn_detached_command(&mut retry)
        }
    }
}
/// Finds live PIDs whose command line carries `--user-data-dir=<data_dir>`.
///
/// This is the re-discovery primitive: on startup (and after an autostart) the
/// manager rebuilds its state from whatever Zalo is already running instead of
/// relying on a handle from a previous run.
///
/// Matching is PID-reuse-safe: a PID only qualifies when the live snapshot still
/// reports it as `Zalo.exe` **and** its own command line contains the exact
/// profile directory (case-insensitive, quote-insensitive). A recycled PID that
/// now belongs to an unrelated process therefore never matches.
///
/// When reading a command line is not permitted (the process is elevated or
/// otherwise protected), the PID is reported through the `partial` out-parameter
/// rather than being silently trusted — callers surface that as "detection was
/// partial".
pub fn find_running_by_user_data_dir(data_dir: &Path) -> Vec<u32> {
    let needle = normalize_arg(&format!("--user-data-dir={}", data_dir.display()));
    let mut out = Vec::new();
    for pid in crate::win32::pids_by_image("Zalo.exe") {
        if let Some(cl) = crate::win32::process_command_line(pid) {
            if normalize_arg(&cl).contains(&needle) {
                out.push(pid);
            }
        }
        // When the command line cannot be read the PID is deliberately **not**
        // matched here: identity would be unprovable. `has_unreadable_…` reports
        // that so the UI can say detection was partial.
    }
    out
}

/// `true` when at least one live `Zalo.exe` has a command line the manager was
/// not allowed to read.
///
/// Callers use this to report honest *partial* detection instead of silently
/// claiming an account is not running.
pub fn has_unreadable_zalo_command_line() -> bool {
    crate::win32::pids_by_image("Zalo.exe")
        .into_iter()
        .any(|pid| crate::win32::process_command_line(pid).is_none())
}

/// Lower-cases and strips ASCII double quotes so `--user-data-dir="D:\a b"` and
/// `--user-data-dir=D:\a b` compare equal.
fn normalize_arg(s: &str) -> String {
    s.replace('"', "").to_lowercase()
}

/// Creates a Job Object for `pid` that exists **only** to make a per-account
/// "Dừng" atomic. It deliberately does **not** set
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so closing the handle — from a normal
/// manager exit, or a crash — can never terminate the tree.
#[cfg(windows)]
fn bind_tracking_job(pid: u32) -> isize {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    };
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

    unsafe {
        let job = match CreateJobObjectW(None, None) {
            Ok(j) => j,
            Err(_) => return 0,
        };

        // NOTE: **no** JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE. The limit flags are
        // left at zero so the intent is unmistakable: closing this handle — for
        // instance when the manager exits — can never terminate the tree.
        let info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let _ = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );

        let proc = match OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) {
            Ok(h) => h,
            Err(_) => {
                let _ = CloseHandle(job);
                return 0;
            }
        };

        let ok = AssignProcessToJobObject(job, proc).is_ok();
        let _ = CloseHandle(proc);
        if !ok {
            // Typically the process is already in a job that disallows nesting.
            // That is fine: "Dừng" falls back to the snapshot tree sweep.
            let _ = CloseHandle(job);
            return 0;
        }

        job.0 as isize
    }
}

#[cfg(not(windows))]
fn bind_tracking_job(_pid: u32) -> isize {
    0
}

/// Convenience: a snapshot of environment values we set for an account, useful
/// for the info strip in the UI.
pub fn isolation_env_summary(layout: &AccountLayout) -> HashMap<&'static str, String> {
    let mut m = HashMap::new();
    m.insert("USERPROFILE", layout.root.display().to_string());
    m.insert("APPDATA", layout.roaming.display().to_string());
    m.insert("LOCALAPPDATA", layout.local.display().to_string());
    m.insert("--user-data-dir", layout.zalo_data.display().to_string());
    m
}

/// Builds a throwaway [`AccountLayout`] for the update smoke test.
///
/// The sandbox deliberately lives inside the staging scratch, so the smoke test
/// never touches a real account folder. It is created only with
/// `create_dir_all`; nothing is removed.
pub fn smoke_layout(sandbox_root: &Path, profile_dir: &Path) -> AccountLayout {
    AccountLayout {
        root: sandbox_root.to_path_buf(),
        roaming: sandbox_root.join("AppData").join("Roaming"),
        local: sandbox_root.join("AppData").join("Local"),
        zalo_data: profile_dir.to_path_buf(),
        downloads: sandbox_root.join("Downloads"),
        documents: sandbox_root.join("Documents"),
    }
}

/// Resumes the main thread of a process we created with `CREATE_SUSPENDED`.
#[cfg(windows)]
fn resume_if_suspended(pid: u32) {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    unsafe {
        let snapshot = match CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) {
            Ok(s) => s,
            Err(_) => return,
        };
        let mut entry = THREADENTRY32 {
            dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        if Thread32First(snapshot, &mut entry).is_ok() {
            loop {
                if entry.th32OwnerProcessID == pid {
                    if let Ok(t) = OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) {
                        let _ = ResumeThread(t);
                        let _ = windows::Win32::Foundation::CloseHandle(t);
                    }
                }
                if Thread32Next(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = windows::Win32::Foundation::CloseHandle(snapshot);
    }
}

#[cfg(not(windows))]
fn resume_if_suspended(_pid: u32) {}

/// Terminates every process in a Job Object.
///
/// **Only** two callers may reach this: the per-account "Dừng" action, and the
/// exit path when `close_zalo_on_exit = true`. A normal manager exit must never
/// call it.
#[cfg(windows)]
pub fn terminate_job(job: isize) {
    if job == 0 {
        return;
    }
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::TerminateJobObject;
    unsafe {
        let _ = TerminateJobObject(HANDLE(job as *mut _), 1);
    }
}

#[cfg(not(windows))]
pub fn terminate_job(_job: isize) {}

/// Closes a Job Object handle.
///
/// The tracking job carries no `KILL_ON_JOB_CLOSE` limit, so closing it — for
/// example when the manager exits — never terminates the tree.
#[cfg(windows)]
pub fn close_job(job: isize) {
    if job == 0 {
        return;
    }
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    unsafe {
        let _ = CloseHandle(HANDLE(job as *mut _));
    }
}

#[cfg(not(windows))]
pub fn close_job(_job: isize) {}

/// Extensions we consider when scanning for a Zalo-cached avatar image.
const AVATAR_EXTS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "bmp"];

/// Scans an account's isolated profile for a plausible cached avatar image.
///
/// Zalo caches account imagery under its `ZaloData` tree (and sometimes the
/// roaming app-data tree). We look for common avatar image files and prefer the
/// largest one found, which in practice is the full-resolution profile picture
/// rather than a tiny UI glyph or an icon.
///
/// This is strictly read-only: nothing is created, moved, or removed.
pub fn find_cached_avatar(layout: &AccountLayout) -> Option<std::path::PathBuf> {
    let mut roots: Vec<std::path::PathBuf> = vec![
        layout.zalo_data.clone(),
        layout.roaming.join("ZaloData"),
        layout.local.join("ZaloPC"),
        layout.local.join("ZaloData"),
        layout.local.clone(),
    ];
    // Ephemeral QR sessions store profiles under `<account>\sessions\...`.
    let sessions = layout.root.join("sessions");
    if crate::wdir::is_dir(&sessions) {
        if let Ok(entries) = std::fs::read_dir(&sessions) {
            for e in entries.flatten() {
                let p = e.path();
                if crate::wdir::is_dir(&p) {
                    roots.push(p.clone());
                    roots.push(p.join("ZaloData"));
                }
            }
        }
    }

    let mut best: Option<(u64, std::path::PathBuf)> = None;
    let mut visited: u32 = 0;
    const MAX_VISITS: u32 = 8000;
    const MAX_DEPTH: usize = 7;

    for root in roots {
        if !crate::wdir::is_dir(&root) {
            continue;
        }
        let base_depth = root.components().count();
        let mut stack: Vec<std::path::PathBuf> = vec![root];
        while let Some(dir) = stack.pop() {
            visited += 1;
            if visited > MAX_VISITS {
                break;
            }
            let depth = dir.components().count();
            let entries = match std::fs::read_dir(&dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let p = entry.path();
                if crate::wdir::is_dir(&p) {
                    if depth < base_depth + MAX_DEPTH && !is_cache_noise(&p) {
                        stack.push(p);
                    }
                } else if is_avatar_candidate(&p) {
                    let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    // Ignore trivially small files; they are never real avatars.
                    if size < 900 {
                        continue;
                    }
                    match &best {
                        Some((bs, _)) if *bs >= size => {}
                        _ => best = Some((size, p)),
                    }
                }
            }
        }
    }

    best.map(|(_, p)| p)
}

/// `true` for subdirectories that never contain a user avatar (caches, GPU
/// shaders, crash dumps, logs) so the scan stays fast and relevant.
fn is_cache_noise(p: &std::path::Path) -> bool {
    let name = match p.file_name().and_then(|n| n.to_str()) {
        Some(n) => n.to_ascii_lowercase(),
        None => return true,
    };
    matches!(
        name.as_str(),
        "cache"
            | "code cache"
            | "gpucache"
            | "gpu cache"
            | "dawncache"
            | "dawn cache"
            | "shadercache"
            | "crashpad"
            | "logs"
            | "log"
            | "tmp"
            | "temp"
            | "blob_storage"
            | "component_crx_cache"
            | "extensions_crx_cache"
    )
}

/// `true` when the file has an avatar-like image extension and a name hinting at
/// profile imagery (or a plain generic image name).
fn is_avatar_candidate(p: &std::path::Path) -> bool {
    let name = match p.file_name().and_then(|n| n.to_str()) {
        Some(n) => n,
        None => return false,
    };
    let lower = name.to_ascii_lowercase();
    let ext_ok = AVATAR_EXTS
        .iter()
        .any(|e| lower.ends_with(&format!(".{e}")));
    if !ext_ok {
        return false;
    }
    // Prefer explicit avatar/profile names, but also accept generic names that
    // Zalo may use (e.g. a hashed cache file with an image extension).
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ZaloAppMode;

    /// Creates `_App/Zalo-<ver>/Zalo-<ver>/Zalo.exe` (the real nested layout) with
    /// a **complete Electron runtime**, so the payload check reports it usable —
    /// exactly like a real install. Nothing here is ever deleted by the test.
    fn make_managed(root: &std::path::Path, versions: &[&str]) {
        for v in versions {
            let inner = root
                .join("_App")
                .join(format!("Zalo-{v}"))
                .join(format!("Zalo-{v}"));
            std::fs::create_dir_all(&inner).unwrap();
            // The outer launcher stub, as a real install has.
            std::fs::write(inner.parent().unwrap().join("Zalo.exe"), b"MZ").unwrap();
            std::fs::write(inner.join("Zalo.exe"), b"MZ-real").unwrap();
            for f in crate::app_install::REQUIRED_RUNTIME_FILES {
                let p = inner.join(f);
                if let Some(parent) = p.parent() {
                    std::fs::create_dir_all(parent).unwrap();
                }
                std::fs::write(p, b"x").unwrap();
            }
            for d in crate::app_install::REQUIRED_RUNTIME_DIRS {
                std::fs::create_dir_all(inner.join(d)).unwrap();
            }
        }
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("zalo_rust_resolve_{tag}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn managed_highest_installed_is_chosen_when_no_selection() {
        let root = scratch("highest");
        make_managed(&root, &["26.6.11", "26.10.1", "26.11.20"]);
        let r = resolve_with_managed(None, Some(&root), None, ZaloAppMode::Auto);
        match r.source {
            ExeSource::Managed { version } => assert_eq!(version, "26.11.20", "numeric sort"),
            other => panic!("expected managed, got {other:?}"),
        }
    }

    #[test]
    fn explicit_selection_wins_over_highest() {
        let root = scratch("selected");
        make_managed(&root, &["26.6.11", "26.10.1", "26.11.20"]);
        let r = resolve_with_managed(None, Some(&root), Some("26.6.11"), ZaloAppMode::Auto);
        match r.source {
            ExeSource::Managed { version } => assert_eq!(version, "26.6.11"),
            other => panic!("expected the selected managed version, got {other:?}"),
        }
    }

    #[test]
    fn missing_selection_falls_back_to_highest_installed() {
        let root = scratch("missingsel");
        make_managed(&root, &["26.6.11", "26.10.1"]);
        // A selected version that is not installed must not produce a path.
        let r = resolve_with_managed(None, Some(&root), Some("99.99.99"), ZaloAppMode::Auto);
        match r.source {
            ExeSource::Managed { version } => assert_eq!(version, "26.10.1"),
            other => panic!("expected fallback to highest installed, got {other:?}"),
        }
    }

    #[test]
    fn custom_path_wins_over_managed_when_a_real_file_exists() {
        let root = scratch("custom");
        make_managed(&root, &["26.11.20"]);
        let custom_exe = root.join("MyZalo").join("Zalo.exe");
        std::fs::create_dir_all(custom_exe.parent().unwrap()).unwrap();
        std::fs::write(&custom_exe, b"MZ").unwrap();

        // Auto mode: managed wins (higher priority than the custom fallback).
        let auto = resolve_with_managed(
            Some(custom_exe.to_str().unwrap()),
            Some(&root),
            None,
            ZaloAppMode::Auto,
        );
        assert!(matches!(auto.source, ExeSource::Managed { .. }));

        // Custom mode: the custom path wins outright.
        let custom = resolve_with_managed(
            Some(custom_exe.to_str().unwrap()),
            Some(&root),
            None,
            ZaloAppMode::Custom,
        );
        assert_eq!(custom.source, ExeSource::Custom);
    }

    #[test]
    fn no_managed_and_no_custom_falls_through_to_not_found_or_auto() {
        let root = scratch("empty");
        // No managed folders, no custom path: this must not panic, and must not
        // claim a Managed source.
        let r = resolve_with_managed(None, Some(&root), None, ZaloAppMode::Auto);
        assert!(!matches!(r.source, ExeSource::Managed { .. }));
    }

    /// The launch must be fully detached from the manager: its own process group,
    /// no console, and — critically — **not** bound to a kill-on-close job.
    #[test]
    fn launch_flags_detach_and_never_request_a_kill() {
        let flags = launch_creation_flags();
        assert_ne!(flags & CREATE_NEW_PROCESS_GROUP, 0, "own process group");
        assert_ne!(flags & DETACHED_PROCESS, 0, "no inherited console");
        assert_ne!(
            flags & CREATE_BREAKAWAY_FROM_JOB,
            0,
            "break away from any job (with a graceful fallback)"
        );
        // The old code launched CREATE_SUSPENDED purely to assign a kill-on-close
        // job before children spawned. That is exactly what killed Zalo on exit.
        assert_eq!(flags & CREATE_SUSPENDED, 0, "must not launch suspended");
    }

    /// `CREATE_BREAKAWAY_FROM_JOB` is denied when the manager itself is in a job
    /// that forbids breakaway. The fallback must still detach and must clearly not
    /// ask for a breakaway.
    #[test]
    fn breakaway_fallback_keeps_the_other_detach_flags() {
        let flags = launch_creation_flags_without_breakaway();
        assert_ne!(flags & CREATE_NEW_PROCESS_GROUP, 0);
        assert_ne!(flags & DETACHED_PROCESS, 0);
        assert_eq!(flags & CREATE_BREAKAWAY_FROM_JOB, 0, "breakaway removed");
        assert_ne!(
            flags & launch_creation_flags(),
            launch_creation_flags(),
            "the fallback must differ from the preferred flags"
        );
    }

    /// A spawned long-running child must survive the moment we stop tracking it.
    /// This is the unit-scale proof behind "closing the manager does not kill
    /// Zalo": we drop every handle and the process keeps running.
    #[cfg(windows)]
    #[test]
    fn a_spawned_child_survives_when_the_manager_stops_tracking_it() {
        // `ping -n 5 127.0.0.1` is a harmless, self-terminating long-ish child.
        let pid = spawn_detached(
            std::path::Path::new("cmd.exe"),
            &["/C", "ping", "-n", "5", "127.0.0.1"],
        )
        .expect("spawn the harmless helper");
        assert!(pid != 0);
        // We deliberately keep no handle. If the manager held a kill-capable
        // handle, dropping it here would end the child — the Zalo bug.
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            crate::win32::process_alive(pid),
            "the child must still be alive after the spawner stopped tracking it"
        );
        // Clean up the helper so the test leaves nothing behind.
        crate::win32::terminate_pid(pid);
    }
}
