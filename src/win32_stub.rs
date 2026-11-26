//! Non-Windows stub so the crate still compiles on other platforms.
//!
//! On Windows the real `win32` module is used instead. Every function here is a
//! harmless no-op; nothing touches the filesystem and no process is terminated.

#![cfg(not(windows))]

/// A rectangle in physical screen pixels (mirrors the Windows definition).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WinRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl WinRect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn is_valid(&self) -> bool {
        self.w > 1 && self.h > 1
    }
}

/// One running process entry (mirrors the Windows type).
#[derive(Debug, Clone)]
pub struct ProcessEntry {
    pub pid: u32,
    pub parent_pid: u32,
    pub exe_name: String,
}

pub fn find_main_window(_pid: u32, _include_children: bool) -> isize {
    0
}

pub fn find_main_window_among(_pids: &[u32]) -> isize {
    0
}

/// Non-Windows stub: no window to find.
pub fn find_any_window_among(_pids: &[u32]) -> isize {
    0
}

pub fn window_title(_hwnd: isize) -> String {
    String::new()
}

pub fn top_level_window_titles(_pid: u32) -> Vec<String> {
    Vec::new()
}

/// One visible top-level window (mirrors the Windows type).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopWindow {
    pub hwnd: isize,
    pub class: String,
    pub title: String,
}

pub fn window_class(_hwnd: isize) -> String {
    String::new()
}

pub fn top_level_windows(_pid: u32) -> Vec<TopWindow> {
    Vec::new()
}

pub fn process_snapshot() -> Vec<ProcessEntry> {
    Vec::new()
}

pub fn process_alive(_pid: u32) -> bool {
    false
}

pub fn process_image_path(_pid: u32) -> Option<String> {
    None
}

pub fn process_command_line(_pid: u32) -> Option<String> {
    None
}

/// Non-Windows stub: no process to discover by image name.
pub fn pids_by_image(_exe_name: &str) -> Vec<u32> {
    Vec::new()
}

/// Non-Windows stub: identity can never be confirmed, so it never matches.
pub fn pid_matches(_pid: u32, _exe_name: &str, _needle: &str) -> bool {
    false
}

pub fn terminate_pid(_pid: u32) {}

/// Non-Windows stub: free space is unknown.
pub fn free_space_bytes(_path: &std::path::Path) -> Option<u64> {
    None
}

pub fn pids_in_tree(_roots: &[u32], _exe_name: &str) -> Vec<u32> {
    Vec::new()
}

pub fn primary_work_area() -> Option<WinRect> {
    None
}

pub fn bring_to_front(_hwnd: isize) {}

/// Non-Windows stub: no window to reveal.
pub fn reveal_window(_hwnd: isize) -> bool {
    false
}

/// Single-instance guard (always succeeds on non-Windows).
pub struct SingleInstance;

impl SingleInstance {
    pub fn acquire() -> Option<Self> {
        Some(Self)
    }
}

/// Non-Windows stub: no console to hide.
pub fn hide_console_window() {}

/// Non-Windows stub: never issues an activation request.
pub fn request_activation_for_own_process() -> bool {
    false
}

/// Non-Windows stub: startup errors go to stderr only.
pub fn message_box(_title: &str, _text: &str, _is_error: bool) {}

/// Non-Windows stub of the per-user pipe security descriptor.
///
/// Mirrors the Windows type so `ipc.rs` compiles unchanged; it is never
/// constructed because the pipe layer is a no-op off Windows. The return type
/// is `*mut core::ffi::c_void` here so the stub needs no `windows` crate at all.
pub struct PipeSecurity {
    _private: (),
}

impl PipeSecurity {
    pub fn for_current_user() -> Option<Self> {
        None
    }

    pub fn descriptor_mut(&mut self) -> *mut core::ffi::c_void {
        std::ptr::null_mut()
    }
}
