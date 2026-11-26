//! Safe, read-only working directory helpers.
//!
//! SAFETY: these functions only read metadata and enumerate directories. They
//! never create, modify, move, or remove anything on disk.

use std::path::{Path, PathBuf};

/// Returns the real, inherited `%LOCALAPPDATA%` directory of the *current*
/// process, captured before we ever override environment variables for a child
/// Zalo instance.
///
/// This is essential: once we spawn Zalo with an isolated `LOCALAPPDATA`, any
/// later lookup must still resolve the genuine system location.
pub fn real_local_appdata() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

/// Returns the real, inherited `%APPDATA%` directory of the current process.
#[allow(dead_code)]
pub fn real_roaming_appdata() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

/// Returns the real user profile directory of the current process.
#[allow(dead_code)]
pub fn real_user_profile() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from)
}

/// Expands a leading `%VAR%` occurrence in a path string using the current
/// process environment. Returns the input unchanged when no variable matches.
pub fn expand_env(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let Some(end_rel) = input[i + 1..].find('%') {
                let end = i + 1 + end_rel;
                let name = &input[i + 1..end];
                if !name.is_empty() {
                    if let Ok(val) = std::env::var(name) {
                        out.push_str(&val);
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

/// Reports whether a path exists and is a directory.
pub fn is_dir(p: &Path) -> bool {
    p.is_dir()
}

/// Reports whether a path exists and is a regular file.
pub fn is_file(p: &Path) -> bool {
    p.is_file()
}
