//! Strict path sandboxing and filesystem helpers.
//!
//! SAFETY: every function here only ever *creates* directories. There is no
//! deletion, no junction, no symlink, and no reparse point anywhere in this
//! module. Account folders are plain standard directories.

use std::path::{Component, Path, PathBuf};

/// Maximum length of an account name.
pub const MAX_NAME_LEN: usize = 40;

/// Validates a candidate account name against a strict whitelist.
///
/// Allowed: `[a-zA-Z0-9_-]+`, length 1..=40. Rejects empty strings, whitespace,
/// dots (including `..`), slashes, backslashes, drive letters, control chars,
/// reserved Windows device names, and anything non-ASCII.
pub fn validate_account_name(name: &str) -> Result<(), String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("Tên tài khoản không được để trống.".into());
    }
    if n.len() > MAX_NAME_LEN {
        return Err(format!("Tên tài khoản tối đa {MAX_NAME_LEN} ký tự."));
    }
    if n != name {
        return Err("Tên không được bắt đầu/kết thúc bằng khoảng trắng.".into());
    }
    if n.contains("..") || n.contains('.') {
        return Err("Tên không được chứa dấu chấm (.).".into());
    }
    if n.contains('/') || n.contains('\\') {
        return Err("Tên không được chứa dấu gạch chéo.".into());
    }
    if !n
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err("Tên chỉ cho phép chữ, số, gạch dưới (_) và gạch ngang (-).".into());
    }
    if is_reserved_name(n) {
        return Err(format!("'{n}' là tên dành riêng của Windows."));
    }
    Ok(())
}

/// Windows reserved device names (case-insensitive), with or without extension.
fn is_reserved_name(n: &str) -> bool {
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let upper = n.to_ascii_uppercase();
    let base = upper.split('.').next().unwrap_or("");
    RESERVED.contains(&base)
}

/// Validates a storage-root path chosen by the user.
///
/// Rejects: empty paths, drive roots (e.g. `D:\`), and paths containing a
/// `..` component. Any normal folder on any drive is accepted.
pub fn validate_storage_root(root: &Path) -> Result<(), String> {
    if root.as_os_str().is_empty() {
        return Err("Thư mục lưu dữ liệu không hợp lệ.".into());
    }
    if roots_at_drive_root(root) {
        return Err(
            "Không nên chọn thẳng gốc ổ đĩa (ví dụ D:\\). Hãy chọn một thư mục con.".into(),
        );
    }
    if root.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Đường dẫn không được chứa '..'.".into());
    }
    Ok(())
}

/// `true` if the path is exactly a drive root such as `C:\` or `D:\`.
fn roots_at_drive_root(p: &Path) -> bool {
    let mut comps = p.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Prefix(_)), Some(Component::RootDir)) => comps.next().is_none(),
        (Some(Component::RootDir), None) => true,
        _ => false,
    }
}

/// Ensures that `child` resolves to a location strictly inside `root`.
///
/// This is a defense-in-depth check performed after name validation: it guards
/// against surprises such as a storage root that itself contains `..`.
pub fn ensure_inside(root: &Path, child: &str) -> Result<PathBuf, String> {
    validate_account_name(child)?;
    let full = root.join(child);
    // A validated name cannot contain separators, so `full` is always a direct
    // child. Re-assert that invariant defensively.
    if full.parent() != Some(root) {
        return Err("Đường dẫn không nằm trong thư mục lưu dữ liệu.".into());
    }
    Ok(full)
}

/// The set of subdirectories created for one account.
#[derive(Debug, Clone)]
pub struct AccountLayout {
    pub root: PathBuf,
    pub roaming: PathBuf,
    pub local: PathBuf,
    pub zalo_data: PathBuf,
    pub downloads: PathBuf,
    pub documents: PathBuf,
}

impl AccountLayout {
    /// Computes the layout for `<storage_root>\<name>`.
    pub fn for_account(storage_root: &Path, name: &str) -> Result<Self, String> {
        let root = ensure_inside(storage_root, name)?;
        let appdata = root.join("AppData");
        Ok(Self {
            roaming: appdata.join("Roaming"),
            local: appdata.join("Local"),
            zalo_data: root.join("ZaloData"),
            downloads: root.join("Downloads"),
            documents: root.join("Documents"),
            root,
        })
    }

    /// Creates every directory in the layout using `create_dir_all`.
    ///
    /// Idempotent: safe to call on an already-existing account. Never removes
    /// anything, never uses junctions or symlinks.
    pub fn create_all(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.root)?;
        std::fs::create_dir_all(&self.roaming)?;
        std::fs::create_dir_all(&self.local)?;
        std::fs::create_dir_all(&self.zalo_data)?;
        std::fs::create_dir_all(&self.downloads)?;
        std::fs::create_dir_all(&self.documents)?;
        Ok(())
    }
}

/// Names of folders that Zalo (or this manager) may create *inside* an account
/// folder. They must never be mistaken for accounts during a scan.
const INTERNAL_SUBFOLDERS: [&str; 10] = [
    "Data",
    "Local",
    "Roaming",
    "TaiLieu",
    "ZaloData",
    "ZaloApp",
    "AppData",
    "Downloads",
    "Documents",
    "_App",
];

/// `true` when a folder name is one of the internal per-account subfolders that
/// should be hidden from the account list.
pub fn is_internal_subfolder(name: &str) -> bool {
    INTERNAL_SUBFOLDERS
        .iter()
        .any(|r| name.eq_ignore_ascii_case(r))
        || name.eq_ignore_ascii_case("_App")
}

/// Lists immediate subdirectories of `root` that look like accounts.
///
/// Excludes the manager's internal `_App` helper folder, dotted entries, and any
/// folder whose name matches a known internal Zalo data subfolder, so those
/// never appear as fake accounts. The result is sorted for stable UI ordering.
///
/// Only reads directory metadata; nothing is modified.
pub fn list_subdirs(root: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let entries = match std::fs::read_dir(root) {
        Ok(e) => e,
        Err(_) => return out,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        if name.starts_with('.') {
            continue;
        }
        if is_internal_subfolder(&name) {
            continue;
        }
        out.push(name);
    }
    out.sort_by_key(|a| a.to_ascii_lowercase());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn validate_account_name_accepts_whitelist() {
        let long = "A".repeat(40);
        for ok in ["a", "Zalo1", "my_account", "acc-01", long.as_str()] {
            assert!(validate_account_name(ok).is_ok(), "should accept {ok:?}");
        }
    }

    #[test]
    fn validate_account_name_rejects_unsafe() {
        let too_long = "a".repeat(41);
        let bad = [
            "",
            " ",
            "has space",
            "dot.name",
            "..",
            "a/b",
            "a\\b",
            "C:",
            "con",
            "NUL",
            "lpt1",
            "ünïcode",
            too_long.as_str(),
        ];
        for n in bad {
            assert!(validate_account_name(n).is_err(), "should reject {n:?}");
        }
    }

    #[test]
    fn internal_subfolders_are_filtered() {
        for f in [
            "ZaloData",
            "AppData",
            "Downloads",
            "Documents",
            "_App",
            "local",
            "ROAMING",
        ] {
            assert!(is_internal_subfolder(f), "{f} should be internal");
        }
        for f in ["Barian", "TanLinh", "Wordpress", "account1"] {
            assert!(!is_internal_subfolder(f), "{f} should be an account");
        }
    }

    #[test]
    fn ensure_inside_builds_a_direct_child() {
        let root = PathBuf::from(r"D:\Zalo_Data");
        let child = ensure_inside(&root, "acc_1").unwrap();
        assert_eq!(child, root.join("acc_1"));
        assert!(ensure_inside(&root, "../evil").is_err());
    }

    #[test]
    fn storage_root_rejects_drive_roots() {
        assert!(validate_storage_root(&PathBuf::from(r"D:\")).is_err());
        assert!(validate_storage_root(&PathBuf::from(r"D:\Zalo_Data")).is_ok());
    }
}
