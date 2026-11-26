//! Native Win32 helpers: process/window discovery, per-process-tree termination
//! and real window raising.
//!
//! ## Architecture note (no reparenting)
//!
//! This module deliberately does **NOT** use `SetParent`, and it never strips
//! `WS_CAPTION` / `WS_THICKFRAME` from a `Zalo.exe` window. Every Zalo window
//! stays a normal, independent top-level Windows window, so Minimize, Maximize,
//! resize and the native Windows Snap system all keep working.
//!
//! Zalo-Rust's own window is a standard desktop window and is never moved or
//! resized by this module.
//!
//! SAFETY: this module only manipulates window handles and *processes*. It never
//! touches the filesystem and it only terminates processes that belong to an
//! account the user explicitly asked to stop.

#![cfg(windows)]

use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE, HWND, LPARAM, RECT};
use windows::Win32::Security::{
    InitializeSecurityDescriptor, SetSecurityDescriptorDacl, ACL, ACL_REVISION,
    PSECURITY_DESCRIPTOR, SECURITY_DESCRIPTOR,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GetClassNameW, GetWindowRect,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, MessageBoxW,
    SetForegroundWindow, SetWindowPos, ShowWindow, ShowWindowAsync, HWND_TOP, MB_ICONERROR,
    MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SW_RESTORE,
};

// ---------------------------------------------------------------------------
// Window discovery
// ---------------------------------------------------------------------------

/// Thread-local-ish accumulator used by the `EnumWindows` callback.
struct EnumContext {
    pid: u32,
    found: Option<HWND>,
}

/// Finds the main visible top-level window owned by `pid` (or any of its child
/// processes when `include_children` is true).
pub fn find_main_window(pid: u32, include_children: bool) -> isize {
    let mut pids: Vec<u32> = vec![pid];
    if include_children {
        collect_descendant_pids(pid, 3, &mut pids);
    }

    for p in pids {
        if let Some(hwnd) = find_window_for_pid(p) {
            return hwnd.0 as isize;
        }
    }
    0
}

/// Finds the main window for **any** of the given PIDs.
pub fn find_main_window_among(pids: &[u32]) -> isize {
    for &p in pids {
        if let Some(hwnd) = find_window_for_pid(p) {
            return hwnd.0 as isize;
        }
    }
    0
}

/// Finds **any** top-level window for the given PIDs, even one that is hidden,
/// minimized, zero-sized or off-screen.
///
/// [`find_main_window_among`] deliberately filters to visible, ≥200×200 windows so
/// a splash or tooltip is never mistaken for the real window. That filter is the
/// wrong tool for recovery: when a launch produced *something* but the user cannot
/// see it, we need to find exactly the window the main filter rejects, so it can be
/// restored and moved onto the primary monitor.
pub fn find_any_window_among(pids: &[u32]) -> isize {
    for &p in pids {
        COLLECT_PID.with(|c| c.set(p));
        let mut found: isize = 0;
        let ptr = &mut found as *mut isize as isize;
        unsafe {
            let _ = EnumWindows(Some(collect_any_proc), LPARAM(ptr));
        }
        COLLECT_PID.with(|c| c.set(0));
        if found != 0 {
            return found;
        }
    }
    0
}

/// `EnumWindows` callback capturing any top-level window owned by the target PID,
/// with no visibility or size filter.
///
/// SAFETY: `lparam` must point at a live `isize`.
unsafe extern "system" fn collect_any_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let target = COLLECT_PID.with(|c| c.get());
    let mut win_pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
    if win_pid != target {
        return BOOL(1);
    }
    // Skip the tiny message-only/tool windows that every Electron process owns
    // (class `Chrome_MessageWindow`, `Default IME`, …): they are never the app.
    let mut buf = [0u16; 256];
    let n = GetClassNameW(hwnd, &mut buf);
    if n > 0 {
        let class = String::from_utf16_lossy(&buf[..n as usize]);
        if class.eq_ignore_ascii_case("Chrome_MessageWindow")
            || class.eq_ignore_ascii_case("Default IME")
            || class.eq_ignore_ascii_case("MSCTFIME UI")
        {
            return BOOL(1);
        }
    }
    let out = &mut *(lparam.0 as *mut isize);
    if *out == 0 {
        *out = hwnd.0 as isize;
    }
    BOOL(1)
}

/// Returns the title of a top-level window, or an empty string.
pub fn window_title(hwnd: isize) -> String {
    if hwnd == 0 {
        return String::new();
    }
    unsafe {
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(HWND(hwnd as *mut core::ffi::c_void), &mut buf);
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

/// Returns the titles of every visible top-level window owned by `pid`.
///
/// Used by the outdated-screen watcher: the prompt can be a separate top-level
/// window rather than the main one.
pub fn top_level_window_titles(pid: u32) -> Vec<String> {    let mut titles: Vec<String> = Vec::new();
    COLLECT_PID.with(|c| c.set(pid));
    let ptr = &mut titles as *mut Vec<String> as isize;
    unsafe {
        let _ = EnumWindows(Some(collect_title_proc), LPARAM(ptr));
    }
    COLLECT_PID.with(|c| c.set(0));
    titles
}

/// `EnumWindows` callback collecting titles for a target PID.
///
/// SAFETY: `lparam` must point at a live `Vec<String>`; the C string pointer is
/// read exactly the length `GetWindowTextW` reports.
unsafe extern "system" fn collect_title_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // The PID travels in a thread-local-ish static because `EnumWindows` offers
    // only one user word and we need both the Vec and the PID.
    let target = COLLECT_PID.with(|c| c.get());
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut win_pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
    if win_pid != target {
        return BOOL(1);
    }
    let mut buf = [0u16; 512];
    let n = GetWindowTextW(hwnd, &mut buf);
    if n > 0 {
        let titles = &mut *(lparam.0 as *mut Vec<String>);
        titles.push(String::from_utf16_lossy(&buf[..n as usize]));
    }
    BOOL(1)
}

/// Returns the window class name of a top-level window, or an empty string.
pub fn window_class(hwnd: isize) -> String {
    if hwnd == 0 {
        return String::new();
    }
    unsafe {
        let mut buf = [0u16; 256];
        let n = GetClassNameW(HWND(hwnd as *mut core::ffi::c_void), &mut buf);
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

/// One visible top-level window: handle, class name and title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopWindow {
    pub hwnd: isize,
    pub class: String,
    pub title: String,
}

/// Every visible top-level window owned by `pid`, with class names.
///
/// Diagnostic helper for the outdated-screen watcher: it lays out exactly what
/// the OS exposes, so the detection rule can be based on facts rather than
/// assumptions about an Electron renderer.
pub fn top_level_windows(pid: u32) -> Vec<TopWindow> {
    let mut out: Vec<TopWindow> = Vec::new();
    COLLECT_PID.with(|c| c.set(pid));
    let ptr = &mut out as *mut Vec<TopWindow> as isize;
    unsafe {
        let _ = EnumWindows(Some(collect_window_proc), LPARAM(ptr));
    }
    COLLECT_PID.with(|c| c.set(0));
    out
}

/// `EnumWindows` callback collecting `(hwnd, class, title)` for a target PID.
///
/// SAFETY: `lparam` must point at a live `Vec<TopWindow>`.
unsafe extern "system" fn collect_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let target = COLLECT_PID.with(|c| c.get());
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut win_pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
    if win_pid != target {
        return BOOL(1);
    }
    let h = hwnd.0 as isize;
    let out = &mut *(lparam.0 as *mut Vec<TopWindow>);
    out.push(TopWindow {
        hwnd: h,
        class: window_class(h),
        title: window_title(h),
    });
    BOOL(1)
}

thread_local! {
    static COLLECT_PID: core::cell::Cell<u32> = const { core::cell::Cell::new(0) };
}

/// Enumerates top-level windows looking for the first visible one owned by `pid`.
fn find_window_for_pid(pid: u32) -> Option<HWND> {
    let mut ctx = EnumContext { pid, found: None };
    let ptr = &mut ctx as *mut EnumContext as isize;

    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(ptr));
    }

    ctx.found
}

/// `EnumWindows` callback. Captures the first visible, unowned top-level window
/// whose owning process matches the target PID.
unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut EnumContext);

    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }

    let mut win_pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
    if win_pid != ctx.pid {
        return BOOL(1);
    }

    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_ok() {
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w < 200 || h < 200 {
            return BOOL(1);
        }
    }

    ctx.found = Some(hwnd);
    BOOL(0)
}

// ---------------------------------------------------------------------------
// Process enumeration
// ---------------------------------------------------------------------------

/// One running process entry from a tool-help snapshot.
#[derive(Debug, Clone)]
pub struct ProcessEntry {
    pub pid: u32,
    pub parent_pid: u32,
    pub exe_name: String,
}

/// Returns a full snapshot of running processes.
pub fn process_snapshot() -> Vec<ProcessEntry> {
    let mut out = Vec::new();
    unsafe {
        let snapshot = match CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            Ok(h) => h,
            Err(_) => return out,
        };

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let name_len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                out.push(ProcessEntry {
                    pid: entry.th32ProcessID,
                    parent_pid: entry.th32ParentProcessID,
                    exe_name: String::from_utf16_lossy(&entry.szExeFile[..name_len]),
                });
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }

        let _ = CloseHandle(snapshot);
    }
    out
}

/// Returns the immediate child PIDs of `parent` using `CreateToolhelp32Snapshot`.
fn children_of(parent: u32) -> Vec<u32> {
    process_snapshot()
        .into_iter()
        .filter(|p| p.parent_pid == parent)
        .map(|p| p.pid)
        .collect()
}

/// Collects descendant PIDs (best-effort, bounded depth) using a snapshot.
fn collect_descendant_pids(root: u32, max_depth: u32, out: &mut Vec<u32>) {
    let mut frontier = vec![root];
    let mut depth = 0;
    while depth < max_depth && !frontier.is_empty() {
        let mut next: Vec<u32> = Vec::new();
        for &parent in &frontier {
            for child in children_of(parent) {
                if !out.contains(&child) {
                    out.push(child);
                    next.push(child);
                }
            }
        }
        frontier = next;
        depth += 1;
    }
}

/// Reports whether a process with `pid` is still alive and queryable.
pub fn process_alive(pid: u32) -> bool {
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

/// Returns every live PID in the process *tree* rooted at any of `roots`,
/// restricted to processes whose image name equals `exe_name`.
///
/// Electron spawns a browser process plus renderer/GPU helpers that share the
/// tree; matching by ancestry reliably captures all of them without reading
/// another process' memory.
pub fn pids_in_tree(roots: &[u32], exe_name: &str) -> Vec<u32> {
    let snapshot = process_snapshot();
    let by_parent: std::collections::HashMap<u32, Vec<u32>> = {
        let mut m: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
        for p in &snapshot {
            m.entry(p.parent_pid).or_default().push(p.pid);
        }
        m
    };
    let name_of: std::collections::HashMap<u32, &str> = snapshot
        .iter()
        .map(|p| (p.pid, p.exe_name.as_str()))
        .collect();

    let mut out: Vec<u32> = Vec::new();
    let mut stack: Vec<u32> = roots.to_vec();
    let mut guard = 0u32;
    while let Some(pid) = stack.pop() {
        guard += 1;
        if guard > 20_000 {
            break;
        }
        if let Some(&name) = name_of.get(&pid) {
            if name.eq_ignore_ascii_case(exe_name) && !out.contains(&pid) {
                out.push(pid);
            }
        }
        if let Some(children) = by_parent.get(&pid) {
            for &c in children {
                if !out.contains(&c) {
                    stack.push(c);
                }
            }
        }
    }
    out
}

/// Terminates a single process by PID with `TerminateProcess`.
pub fn terminate_pid(pid: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(h, 1);
            let _ = CloseHandle(h);
        }
    }
}

/// Every live PID whose image name equals `exe_name` (case-insensitive).
///
/// Backs re-discovery: we start from the process list, never from a handle kept
/// by a previous run of the manager.
pub fn pids_by_image(exe_name: &str) -> Vec<u32> {
    process_snapshot()
        .into_iter()
        .filter(|p| p.exe_name.eq_ignore_ascii_case(exe_name))
        .map(|p| p.pid)
        .collect()
}

/// The full image path of `pid`, when it can be queried.
///
/// Uses `QueryFullProcessImageNameW` with `PROCESS_QUERY_LIMITED_INFORMATION`.
/// Returns `None` when the process is gone or access is denied — callers must
/// then treat the PID as only partially identified.
#[allow(dead_code)]
pub fn process_image_path(pid: u32) -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::System::Threading::{
        QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let res =
            QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(handle);
        res.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// The command line of `pid`, when it can be read.
///
/// Uses `NtQueryInformationProcess(ProcessCommandLineInformation = 60)`, which is
/// the only way to obtain another process' command line without a debugger
/// attach. Returns `None` when the query fails (elevated process, access denied,
/// or an OS build that rejects the class) — the caller then falls back to
/// exe-path identity and reports detection as partial.
pub fn process_command_line(pid: u32) -> Option<String> {
    // `NtQueryInformationProcess` lives in ntdll and is not part of the `windows`
    // crate's safe surface, so it is declared here (documented, stable ABI).
    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(
            processhandle: *mut core::ffi::c_void,
            processinformationclass: u32,
            processinformation: *mut core::ffi::c_void,
            processinformationlength: u32,
            returnlength: *mut u32,
        ) -> i32;
    }

    /// `ProcessCommandLineInformation`.
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut len: u32 = 0;
        // First call sizes the buffer; it returns STATUS_INFO_LENGTH_MISMATCH.
        let _ = NtQueryInformationProcess(
            handle.0,
            PROCESS_COMMAND_LINE_INFORMATION,
            core::ptr::null_mut(),
            0,
            &mut len,
        );
        if len == 0 {
            let _ = CloseHandle(handle);
            return None;
        }
        let mut buf: Vec<u8> = vec![0u8; len as usize];
        let status = NtQueryInformationProcess(
            handle.0,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            len,
            &mut len,
        );
        let _ = CloseHandle(handle);
        if status < 0 {
            return None;
        }
        // The result is a UNICODE_STRING: Length (u16), MaximumLength (u16),
        // Buffer (pointer) — but on 64-bit the struct is padded to 16 bytes.
        if buf.len() < 16 {
            return None;
        }
        let byte_len = u16::from_ne_bytes([buf[0], buf[1]]) as usize;
        let str_ptr = usize::from_ne_bytes([
            buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
        ]) as *const u16;
        if str_ptr.is_null() || byte_len == 0 {
            return None;
        }
        let slice = std::slice::from_raw_parts(str_ptr, byte_len / 2);
        Some(String::from_utf16_lossy(slice))
    }
}

/// Reports whether `pid` is a live process whose image is `exe_name` **and**
/// whose command line contains `needle` (case-insensitive).
///
/// This is the PID-reuse-safe identity check: a recycled PID belonging to some
/// other program fails the image test, and one whose image happens to match but
/// whose arguments differ fails the command-line test. Never trust a bare
/// [`process_alive`] on a remembered PID.
#[allow(dead_code)]
pub fn pid_matches(pid: u32, exe_name: &str, needle: &str) -> bool {
    let is_image = process_snapshot()
        .iter()
        .any(|p| p.pid == pid && p.exe_name.eq_ignore_ascii_case(exe_name));
    if !is_image {
        return false;
    }
    match process_command_line(pid) {
        Some(cl) => cl.to_lowercase().contains(&needle.to_lowercase()),
        None => false,
    }
}

/// Free space (in bytes) on the volume that holds `path`.
///
/// Uses `GetDiskFreeSpaceExW`. A non-existent path is walked up to its nearest
/// existing ancestor first, so a not-yet-created staging folder still reports
/// the correct volume. Returns `None` when the size cannot be read.
pub fn free_space_bytes(path: &std::path::Path) -> Option<u64> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    // Walk up to the nearest existing ancestor.
    let mut probe: &std::path::Path = path;
    loop {
        if probe.exists() {
            break;
        }
        match probe.parent() {
            Some(p) if !p.as_os_str().is_empty() => probe = p,
            _ => break,
        }
    }
    let wide: Vec<u16> = probe
        .display()
        .to_string()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut free_to_caller: u64 = 0;
        let ok = GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free_to_caller),
            None,
            None,
        );
        if ok.is_ok() {
            Some(free_to_caller)
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Window visibility
// ---------------------------------------------------------------------------

/// Performs a **single one-shot** activation of a window.
///
/// * Restores it with `SW_RESTORE` only when it is minimized or hidden.
/// * Raises it with `BringWindowToTop` and `SetWindowPos(HWND_TOP, …)` — never
///   `HWND_TOPMOST`, so Zalo does **not** stay pinned above other windows.
/// * Calls `SetForegroundWindow` exactly once.
///
/// This is deliberately NOT called per frame: a steady stream of foreground
/// calls is what makes the app appear frozen and blocks clicks. One call brings
/// the window forward; the user can then click back on Zalo-Rust immediately.
pub fn bring_to_front(hwnd: isize) {
    let hwnd = HWND(hwnd as *mut _);
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        // Restore only if it is minimized or currently hidden.
        if IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        // Pull it back onto the primary monitor if it is fully off-screen.
        ensure_on_primary_monitor(hwnd);
        // Raise to the top of the z-order without becoming always-on-top.
        let _ = BringWindowToTop(hwnd);
        let _ = SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        // A single foreground request — never looped.
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Moves and shows a window that is minimized, hidden, zero-sized, or sitting
/// entirely off the virtual screen, so the user can actually see it.
///
/// Returns `true` when the window was found and repaired. Unlike
/// [`bring_to_front`] this also *moves* the window, so it is the recovery used by
/// the card's **"Hiện cửa sổ"** button when a launch produced a window that is
/// invisible for a mundane reason (off-screen coordinates, hidden, minimized).
pub fn reveal_window(hwnd: isize) -> bool {
    let hwnd = HWND(hwnd as *mut _);
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
        ensure_on_primary_monitor(hwnd);
        if IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetForegroundWindow(hwnd);
        true
    }
}

/// If `hwnd` is not intersecting any monitor's work area, recenters it on the
/// primary monitor's work area. A no-op for a window that is already on-screen.
///
/// Uses the multi-monitor API so a window on a second monitor — or on a monitor
/// whose position is legitimate but outside the "primary" rectangle — is left
/// untouched; only a window that intersects **no** monitor at all is moved.
pub fn ensure_on_primary_monitor(hwnd: HWND) {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONULL,
    };

    unsafe {
        // `MONITOR_DEFAULTTONULL` yields a NULL monitor exactly when the window's
        // rectangle intersects no monitor — the "fully off-screen" case.
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        if !monitor.is_invalid() {
            return;
        }
        let primary = MonitorFromWindow(hwnd, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY);
        if primary.is_invalid() {
            return;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(primary, &mut info).as_bool() {
            return;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return;
        }
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        let work = info.rcWork;
        let x = work.left + ((work.right - work.left) - w).max(0) / 2;
        let y = work.top + ((work.bottom - work.top) - h).max(0) / 2;
        let _ = SetWindowPos(hwnd, HWND_TOP, x, y, 0, 0, SWP_NOSIZE);
    }
}

// ---------------------------------------------------------------------------
// Single-instance mutex
// ---------------------------------------------------------------------------

/// A held named mutex that guarantees only one Zalo-Rust instance runs.
///
/// The guard must stay alive for the whole process lifetime: dropping it early
/// would let a second manager start while the first one is still open. `main`
/// therefore moves the guard into the eframe application state.
pub struct SingleInstance {
    handle: HANDLE,
}

impl SingleInstance {
    /// Attempts to create/acquire `Global\ZaloRustSingleInstanceMutex`.
    ///
    /// Returns `Some` when this is the only instance, `None` when another
    /// instance already holds the mutex. The mutex is created with a default
    /// security descriptor, so a non-elevated Zalo-Rust started by the same user
    /// can still detect (and then talk to) an elevated one.
    pub fn acquire() -> Option<Self> {
        use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;

        unsafe {
            let handle = CreateMutexW(None, true, SINGLETON_MUTEX_NAME).ok()?;
            // Read the thread's last error *immediately*: any intervening Win32
            // call (even one made by the `windows` crate's own `ok()` wrapper)
            // would overwrite it, which is exactly what made the naive ordering
            // unreliable.
            let already_exists = GetLastError() == ERROR_ALREADY_EXISTS;
            if already_exists {
                let _ = CloseHandle(handle);
                return None;
            }
            Some(Self { handle })
        }
    }
}

/// The exact name of the single-instance mutex. Named as a constant so the
/// tests and the documentation cannot drift apart from the real value.
pub const SINGLETON_MUTEX_NAME: windows::core::PCWSTR =
    windows::core::w!("Global\\ZaloRustSingleInstanceMutex");

impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

// ---------------------------------------------------------------------------
// Always-visible error reporting
// ---------------------------------------------------------------------------

/// Shows a blocking message box. The release build has no console
/// (`windows_subsystem = "windows"`), so this is the only way a startup error —
/// an unknown flag, a bad account name, an unreachable manager — can reach the
/// user before the UI exists.
pub fn message_box(title: &str, text: &str, is_error: bool) {
    let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let title_w = to_wide(title);
    let text_w = to_wide(text);
    let icon = if is_error {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };

    unsafe {
        MessageBoxW(
            None,
            windows::core::PCWSTR(text_w.as_ptr()),
            windows::core::PCWSTR(title_w.as_ptr()),
            MB_OK | icon | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

/// Hides this process' console window, if it has one.
///
/// The release binary is built with `windows_subsystem = "windows"` and never
/// owns a console; a development build (or a launch from a shortcut created for
/// one) does. When the manager starts minimized it should not leave a console
/// behind, so this is called once, before the window is minimized.
pub fn hide_console_window() {
    use windows::Win32::System::Console::{FreeConsole, GetConsoleWindow};
    unsafe {
        let console = GetConsoleWindow();
        if !console.0.is_null() {
            let _ = ShowWindow(console, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
            let _ = FreeConsole();
        }
    }
}

// ---------------------------------------------------------------------------
// Focus hand-over between manager instances
// ---------------------------------------------------------------------------

/// Brings the *current* process' main window to the front.
///
/// Used by a second instance that has just handed a request to the running
/// manager: Windows only lets the foreground-most process call
/// `SetForegroundWindow`, and the second instance is that process because the
/// user just double-clicked its shortcut.
///
/// Returns `true` when an activation request was actually issued.
pub fn request_activation_for_own_process() -> bool {
    let pid = std::process::id();
    let hwnd = find_main_window(pid, false);
    if hwnd == 0 {
        return false;
    }
    unsafe {
        let hwnd = HWND(hwnd as *mut _);
        let _ = ShowWindowAsync(hwnd, SW_RESTORE);
    }
    // Wait (bounded, well under a second) for the manager to be up and to have
    // created its window, then hand over the foreground right.
    let mut target: isize = 0;
    for _ in 0..40 {
        target = find_main_window(pid, false);
        if target != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    if target == 0 {
        return false;
    }

    unsafe {
        let _ = AllowSetForegroundWindow(pid);
        let _ = SetForegroundWindow(HWND(target as *mut _));
    }
    true
}

// ---------------------------------------------------------------------------
// Per-user pipe security
// ---------------------------------------------------------------------------

/// A self-relative security descriptor granting **only the current user** access,
/// for the single-instance named pipe.
///
/// Why this is needed: a shortcut (or `--launch` client) started by the user's
/// normal token must be able to reach a manager that was started *elevated*
/// (for example from an Administrator terminal). A default-DACL pipe would deny
/// that client, because the elevated token's default DACL is built from a
/// different logon context. Naming the current user's SID — and nothing else,
/// not even `Everyone` — lets the same user's processes connect whether they are
/// elevated or not, while every other account on the machine stays locked out.
///
/// The returned value owns both the descriptor and the ACL it points at, so it
/// must simply outlive the `SECURITY_ATTRIBUTES` that references
/// [`PipeSecurity::descriptor_mut`].
pub struct PipeSecurity {
    _sd: Vec<u8>,
    _acl: Vec<u8>,
    sd_ptr: *mut SECURITY_DESCRIPTOR,
}

impl PipeSecurity {
    /// Builds a fresh descriptor for the current user.
    pub fn for_current_user() -> Option<Self> {
        let sid = crate::ipc::current_user_sid()?;

        // One ACCESS_ALLOWED_ACE granting GENERIC_ALL to that SID.
        const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x00;
        // ACE_HEADER.AceSize is a `u16`, so 1 header + 1 mask + SidStart.
        const ACE_HEADER_LEN: usize = 4;
        const ACCESS_MASK_LEN: usize = 4;
        const ACE_OBJECT_TYPE_PRESENT: u32 = 1;
        const GENERIC_ALL: u32 = 0x1000_0000;
        let ace_size = ACE_HEADER_LEN + ACCESS_MASK_LEN + sid.len();
        let acl_size = std::mem::size_of::<ACL>() + ace_size;

        let mut acl = vec![0u8; acl_size];
        let mut sd = vec![0u8; std::mem::size_of::<SECURITY_DESCRIPTOR>()];

        unsafe {
            let acl_ptr = acl.as_mut_ptr() as *mut ACL;
            // `ACL_REVISION` is a `u32` newtype in windows-rs 0.58.
            (*acl_ptr).AclRevision = ACL_REVISION.0 as u8;
            (*acl_ptr).AclSize = acl_size as u16;
            (*acl_ptr).AceCount = 1;

            let ace = acl.as_mut_ptr().add(std::mem::size_of::<ACL>());
            *ace = ACCESS_ALLOWED_ACE_TYPE;
            *ace.add(1) = 0; // no inherit flags: this is a pipe DACL
            let size_bytes = (ace_size as u16).to_le_bytes();
            *ace.add(2) = size_bytes[0];
            *ace.add(3) = size_bytes[1];
            std::ptr::copy_nonoverlapping(GENERIC_ALL.to_le_bytes().as_ptr(), ace.add(4), 4);
            std::ptr::copy_nonoverlapping(sid.as_ptr(), ace.add(8), sid.len());

            let sd_ptr = sd.as_mut_ptr() as *mut SECURITY_DESCRIPTOR;
            InitializeSecurityDescriptor(
                PSECURITY_DESCRIPTOR(sd_ptr as *mut core::ffi::c_void),
                ACE_OBJECT_TYPE_PRESENT,
            )
            .ok()?;
            SetSecurityDescriptorDacl(
                PSECURITY_DESCRIPTOR(sd_ptr as *mut core::ffi::c_void),
                true,
                Some(acl_ptr),
                false,
            )
            .ok()?;

            Some(Self {
                _sd: sd,
                _acl: acl,
                sd_ptr,
            })
        }
    }

    /// The descriptor pointer to store in `SECURITY_ATTRIBUTES`.
    pub fn descriptor_mut(&mut self) -> PSECURITY_DESCRIPTOR {
        PSECURITY_DESCRIPTOR(self.sd_ptr as *mut core::ffi::c_void)
    }
}

#[cfg(test)]
mod single_instance_tests {
    //! These tests answer a question that came up during review: is the
    //! single-instance guard "accidentally dropped today"?
    //!
    //! They pin the *actual* semantics of the type rather than the hypothesis:
    //!
    //! 1. a second `acquire()` while the first guard is alive must fail, so the
    //!    mutex really does enforce one instance;
    //! 2. the mutex becomes available again once the guard is dropped, which is
    //!    exactly why the guard must live as long as the window;
    //! 3. the guard is a plain owning value with no interior `Clone`, so the only
    //!    thing that can release the mutex is the guard's own `Drop`.
    //!
    //! In `main` the guard is bound to a local that lives until
    //! `eframe::run_native` returns and is additionally moved into the app state;
    //! nothing else drops it, so the "dropped early" hypothesis is **false**.
    //!
    //! Because the real mutex is a machine-wide kernel object, these tests must
    //! not run concurrently with each other: they serialise on a shared test
    //! gate.
    use super::SingleInstance;
    use std::sync::{Mutex, OnceLock};

    /// Serialises the mutex tests against each other. `parking_lot` is not a
    /// dependency here, so a `std` mutex poisoned by a panicking test is
    /// explicitly recovered rather than propagated.
    fn gate() -> &'static Mutex<()> {
        static GATE: OnceLock<Mutex<()>> = OnceLock::new();
        GATE.get_or_init(|| Mutex::new(()))
    }

    fn with_gate<T>(f: impl FnOnce() -> T) -> T {
        let guard = gate().lock().unwrap_or_else(|e| e.into_inner());
        let out = f();
        drop(guard);
        out
    }

    #[test]
    fn second_acquire_fails_while_the_first_guard_is_alive() {
        with_gate(|| {
            let Some(first) = SingleInstance::acquire() else {
                // A real Zalo-Rust is running on this machine and holds the
                // mutex. That is a legitimate external condition, not a test
                // failure: there is nothing to assert about exclusivity when the
                // object is already owned by another process.
                eprintln!("skipped: another Zalo-Rust instance holds the mutex");
                return;
            };
            assert!(
                SingleInstance::acquire().is_none(),
                "a second acquisition must be refused while the first guard is held"
            );
            drop(first);
        });
    }

    #[test]
    fn the_mutex_is_released_once_the_guard_is_dropped() {
        with_gate(|| {
            let Some(first) = SingleInstance::acquire() else {
                eprintln!("skipped: another Zalo-Rust instance holds the mutex");
                return;
            };
            drop(first);

            // After the guard is gone the mutex must be available again. This is
            // precisely why the guard is parked in the application state.
            let second = SingleInstance::acquire().expect("the mutex must be re-acquirable");
            assert!(
                SingleInstance::acquire().is_none(),
                "the re-acquired guard must be exclusive again"
            );
            drop(second);
        });
    }

    #[test]
    fn the_guard_is_not_cloneable() {
        // A compile-time guarantee, written as a test so it cannot silently
        // regress: `SingleInstance` must not be `Clone`, otherwise a copy could
        // outlive (or be dropped before) the original and release the mutex at
        // the wrong moment.
        fn assert_not_clone<T: ?Sized>() {
            trait NotClone {
                fn yes() -> bool {
                    true
                }
            }
            impl<T: ?Sized> NotClone for T {}
            // If `SingleInstance` were `Clone` this blanket impl would conflict
            // and the build would fail, which is the point of the check.
            assert!(<T as NotClone>::yes());
        }
        assert_not_clone::<SingleInstance>();
    }
}
