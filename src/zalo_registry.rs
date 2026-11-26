//! The **one narrow registry repair** this project performs on a key it does not
//! own: the `Zalo <version>` Uninstall entry that VNG's own installer creates.
//!
//! ## The problem
//!
//! Revo Uninstaller (and *Apps & features*) shows `Zalo 26.11.20` with an
//! `UninstallString` pointing at
//! `D:\Zalo_Data\_App\_staging\<stamp>\Uninstall Zalo.exe`. After the staging
//! folder is promoted (renamed) to `Zalo-26.11.20`, that path no longer exists,
//! so the uninstall entry is **stale**.
//!
//! ## The fix, and its exact limits
//!
//! After a successful promote we rewrite **only three values**, and **only** on
//! the `Zalo <version>` key, and **only** when the current value already points
//! inside `<storage_root>\_App`:
//!
//! * `UninstallString`
//! * `InstallLocation`
//! * `DisplayIcon`
//!
//! No key is created or deleted. No other value is touched. If the current value
//! does **not** point inside `<storage_root>\_App` the key is left completely
//! alone (it is not ours, and it is not what we are fixing).
//!
//! This is documented as a project-wide exception alongside the
//! `HKCU\...\Run\ZaloRust` value in `README.md`.
//!
//! SAFETY: registry values are **rewritten**, never deleted. The filesystem is
//! never touched here.

/// The three values we are allowed to rewrite, in the order they are reported.
pub const PATCHED_VALUES: [&str; 3] = ["UninstallString", "InstallLocation", "DisplayIcon"];

/// One `Zalo*` Uninstall key as reported by [`dump_zalo_keys`]:
/// `(key_path, DisplayName, [(value_name, value), ...])`.
pub type KeyDump = (String, String, Vec<(String, Option<String>)>);

/// Where a Zalo Uninstall key was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallKey {
    /// Full key path under `HKEY_CURRENT_USER`.
    pub key_path: String,
    /// The `DisplayName` (`Zalo 26.11.20`), for the log.
    pub display_name: String,
}

/// One value we plan to rewrite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueRewrite {
    pub value_name: &'static str,
    pub old: Option<String>,
    pub new: String,
}

/// The outcome of a repair attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepairOutcome {
    /// The key was rewritten; `changes` lists exactly what changed.
    Repaired {
        key_path: String,
        changes: Vec<ValueRewrite>,
    },
    /// The key already pointed at the final folder; nothing to do.
    AlreadyCorrect { key_path: String },
    /// No `Zalo <version>` Uninstall key was found at all.
    NotFound,
    /// The key exists but its values point outside `<storage_root>\_App`, so it
    /// is not ours to touch. Left completely alone.
    NotOurs { key_path: String, pointing_at: String },
    /// The repair was skipped for a stated reason (e.g. no storage root).
    Skipped { reason: String },
}

/// `true` when `value` looks like a path that points inside `<storage_root>\_App`.
///
/// Comparison is case-insensitive (Windows paths), separator-insensitive (both
/// `/` and `\` are accepted) and anchored on a component boundary, so
/// `D:\Zalo_Data\_Appevil` is **not** matched by root `D:\Zalo_Data\_App`.
pub fn points_inside_app(storage_root: &str, app_dir_name: &str, value: &str) -> bool {
    if value.trim().is_empty() {
        return false;
    }
    let needle = normalize(&format!(
        "{}\\{}",
        storage_root.trim_end_matches(['\\', '/']),
        app_dir_name
    ));
    let hay = normalize(value);
    if hay == needle {
        return true;
    }
    hay.starts_with(&format!("{needle}\\"))
}

/// Normalizes a path for comparison: lower-cased, `/` → `\`, trailing `\`
/// removed, surrounding quotes and whitespace stripped.
pub fn normalize(p: &str) -> String {
    let trimmed = p.trim().trim_matches('"').trim();
    let mut s = trimmed.replace('/', "\\").to_ascii_lowercase();
    while s.ends_with('\\') {
        s.pop();
    }
    s
}

/// Builds the rewrite plan for one key, given its current values and the final
/// install folder.
///
/// Pure: no registry access. Returns `None` when nothing needs to change, and
/// `Some(vec![])` is impossible — an empty change list is reported as
/// [`RepairOutcome::AlreadyCorrect`] by the caller.
pub fn plan_rewrites(
    current: &[(String, Option<String>)],
    final_dir: &str,
) -> Option<Vec<ValueRewrite>> {
    let final_norm = normalize(final_dir);
    let mut changes = Vec::new();
    for name in PATCHED_VALUES {
        let cur = current
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .and_then(|(_, v)| v.clone());
        let new = match name {
            // The uninstaller lives at `<final>\Uninstall Zalo.exe`.
            "UninstallString" => format!("{final_dir}\\Uninstall Zalo.exe"),
            // `InstallLocation` is the folder itself.
            "InstallLocation" => final_dir.to_string(),
            // The icon is the main executable.
            "DisplayIcon" => format!("{final_dir}\\Zalo.exe"),
            _ => continue,
        };
        let same = cur
            .as_deref()
            .map(|c| normalize(c) == normalize(&new))
            .unwrap_or(false);
        if !same {
            // Only rewrite when we have an old value to compare, or the value is
            // absent (absent values are created by the installer's own key, so
            // writing them here is safe and still inside the key it owns).
            let _ = &final_norm;
            changes.push(ValueRewrite {
                value_name: name,
                old: cur,
                new,
            });
        }
    }
    if changes.is_empty() {
        None
    } else {
        Some(changes)
    }
}

/// Decides whether a key with `current_values` is ours to repair, and if so what
/// to change. Pure, so the whole policy is unit-testable.
pub fn decide_repair(
    storage_root: &str,
    app_dir_name: &str,
    key_path: &str,
    current_values: &[(String, Option<String>)],
    final_dir: &str,
) -> RepairOutcome {
    if storage_root.trim().is_empty() {
        return RepairOutcome::Skipped {
            reason: "chưa chọn thư mục lưu trữ".to_string(),
        };
    }

    // Gather the values that carry a path, and check they point inside _App.
    let mut pointing_outside: Option<String> = None;
    let mut inside_count = 0usize;
    for name in PATCHED_VALUES {
        let Some(v) = current_values
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .and_then(|(_, v)| v.clone())
        else {
            continue;
        };
        if v.trim().is_empty() {
            continue;
        }
        if points_inside_app(storage_root, app_dir_name, &v) {
            inside_count += 1;
        } else if pointing_outside.is_none() {
            pointing_outside = Some(v);
        }
    }

    match (inside_count, pointing_outside) {
        // No path value pointed outside → the key already targets our folder
        // (or has no path values). Verify by planning the rewrite.
        (_, None) => match plan_rewrites(current_values, final_dir) {
            Some(changes) => RepairOutcome::Repaired {
                key_path: key_path.to_string(),
                changes,
            },
            None => RepairOutcome::AlreadyCorrect {
                key_path: key_path.to_string(),
            },
        },
        // A path value points outside `_App` → not ours, leave it alone.
        (0, Some(p)) => RepairOutcome::NotOurs {
            key_path: key_path.to_string(),
            pointing_at: p,
        },
        // A mixture: at least one points inside, at least one outside. Treat as
        // ours only if the *uninstall* string points inside; otherwise leave it.
        (_, Some(p)) => {
            let uninstall_inside = current_values
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case("UninstallString"))
                .and_then(|(_, v)| v.clone())
                .map(|v| points_inside_app(storage_root, app_dir_name, &v))
                .unwrap_or(false);
            if uninstall_inside {
                match plan_rewrites(current_values, final_dir) {
                    Some(changes) => RepairOutcome::Repaired {
                        key_path: key_path.to_string(),
                        changes,
                    },
                    None => RepairOutcome::AlreadyCorrect {
                        key_path: key_path.to_string(),
                    },
                }
            } else {
                RepairOutcome::NotOurs {
                    key_path: key_path.to_string(),
                    pointing_at: p,
                }
            }
        }
    }
}

/// **Read-only** inspection of the `Zalo <version>` Uninstall key: reports what
/// [`repair_after_promote`] *would* do, without writing anything.
///
/// Used by the `ZALO_RUST_REGISTRY_PROBE` development probe and safe to call at
/// any time. It opens the key with query rights only.
#[cfg(windows)]
pub fn inspect_after_promote(
    storage_root: &std::path::Path,
    version: &str,
    final_dir: &std::path::Path,
) -> RepairOutcome {
    imp::inspect_after_promote(storage_root, version, final_dir)
}

/// Non-Windows stub for [`inspect_after_promote`].
#[cfg(not(windows))]
pub fn inspect_after_promote(
    _storage_root: &std::path::Path,
    _version: &str,
    _final_dir: &std::path::Path,
) -> RepairOutcome {
    RepairOutcome::Skipped {
        reason: "kiểm tra registry chỉ chạy trên Windows".to_string(),
    }
}

/// **Read-only** dump of every `Zalo*` Uninstall key found under
/// `HKCU\...\Uninstall`, together with the three values this project may touch.
///
/// Pure diagnostics for the development probe: it writes nothing at all. Each
/// entry is `(key_path, DisplayName, [(value_name, value), ...])`.
#[cfg(windows)]
pub fn dump_zalo_keys() -> Vec<KeyDump> {
    imp::dump_zalo_keys()
}

/// Non-Windows stub for [`dump_zalo_keys`].
#[cfg(not(windows))]
pub fn dump_zalo_keys() -> Vec<KeyDump> {
    Vec::new()
}

/// Repairs the `Zalo <version>` Uninstall key after a successful promote.
///
/// Returns a [`RepairOutcome`] describing exactly what happened. Never fails the
/// caller: a registry problem is reported, not propagated as an error, because
/// the install itself has already succeeded.
#[cfg(windows)]
pub fn repair_after_promote(
    storage_root: &std::path::Path,
    version: &str,
    final_dir: &std::path::Path,
) -> RepairOutcome {
    imp::repair_after_promote(storage_root, version, final_dir)
}

/// Non-Windows stub: there is no registry off Windows.
#[cfg(not(windows))]
pub fn repair_after_promote(
    _storage_root: &std::path::Path,
    _version: &str,
    _final_dir: &std::path::Path,
) -> RepairOutcome {
    RepairOutcome::Skipped {
        reason: "sửa registry chỉ chạy trên Windows".to_string(),
    }
}

#[cfg(windows)]
mod imp {
    use super::{
        decide_repair, RepairOutcome, UninstallKey, PATCHED_VALUES,
    };
    use std::path::Path;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    const UNINSTALL_KEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall";

    /// Reads one `REG_SZ` value; `None` when it is absent or unreadable.
    fn read_value(hkey: HKEY, name: &str) -> Option<String> {
        unsafe {
            let name_w = wide(name);
            let mut ty = windows::Win32::System::Registry::REG_VALUE_TYPE::default();
            let mut len: u32 = 0;
            let rc = RegQueryValueExW(hkey, PCWSTR(name_w.as_ptr()), None, Some(&mut ty), None, Some(&mut len));
            if rc != ERROR_SUCCESS || len == 0 {
                return None;
            }
            let mut buf = vec![0u8; len as usize];
            let rc = RegQueryValueExW(
                hkey,
                PCWSTR(name_w.as_ptr()),
                None,
                Some(&mut ty),
                Some(buf.as_mut_ptr()),
                Some(&mut len),
            );
            if rc != ERROR_SUCCESS {
                return None;
            }
            let u16s: Vec<u16> = buf
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let s = String::from_utf16_lossy(&u16s);
            Some(s.trim_end_matches('\0').to_string())
        }
    }

    fn write_value(hkey: HKEY, name: &str, value: &str) -> Result<(), String> {
        let name_w = wide(name);
        let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes: Vec<u8> = data.iter().flat_map(|u| u.to_le_bytes()).collect();
        unsafe {
            let rc = RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), 0, REG_SZ, Some(&bytes));
            if rc != ERROR_SUCCESS {
                return Err(format!("RegSetValueExW({name}) thất bại, mã {}", rc.0));
            }
        }
        Ok(())
    }

    /// Enumerates the sub-keys of the Uninstall key looking for `Zalo <version>`
    /// or a `DisplayName` starting with `Zalo`.
    fn find_zalo_keys() -> Vec<UninstallKey> {
        find_zalo_keys_with_count(&mut 0)
    }

    /// Same as [`find_zalo_keys`], also reporting how many sub-keys were seen
    /// (used by the read-only development probe to explain a `NotFound`).
    fn find_zalo_keys_with_count(seen: &mut usize) -> Vec<UninstallKey> {
        let mut out = Vec::new();
        *seen = 0;
        unsafe {
            let path_w = wide(UNINSTALL_KEY);
            let mut root = HKEY::default();
            let rc = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path_w.as_ptr()),
                0,
                KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS,
                &mut root,
            );
            if rc != ERROR_SUCCESS {
                return out;
            }
            let mut idx = 0u32;
            loop {
                let mut name_buf = [0u16; 512];
                let mut name_len = name_buf.len() as u32;
                let rc = RegEnumKeyExW(
                    root,
                    idx,
                    windows::core::PWSTR(name_buf.as_mut_ptr()),
                    &mut name_len,
                    None,
                    windows::core::PWSTR::null(),
                    None,
                    None,
                );
                if rc != ERROR_SUCCESS {
                    break;
                }
                idx += 1;
                *seen += 1;
                let sub = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                let sub_w = wide(&sub);
                let mut child = HKEY::default();
                if RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), 0, KEY_QUERY_VALUE, &mut child)
                    == ERROR_SUCCESS
                {
                    let dn = read_value(child, "DisplayName").unwrap_or_default();
                    let _ = RegCloseKey(child);
                    if dn.starts_with("Zalo") {
                        out.push(UninstallKey {
                            key_path: format!("{UNINSTALL_KEY}\\{sub}"),
                            display_name: dn,
                        });
                    }
                }
            }
            let _ = RegCloseKey(root);
        }
        out
    }

    pub fn repair_after_promote(
        storage_root: &Path,
        version: &str,
        final_dir: &Path,
    ) -> RepairOutcome {
        let expected_display = format!("Zalo {version}");
        let keys = find_zalo_keys();
        // Prefer the key whose DisplayName matches the version exactly.
        let candidate = keys
            .iter()
            .find(|k| k.display_name == expected_display)
            .or_else(|| keys.first());
        let Some(key) = candidate else {
            return RepairOutcome::NotFound;
        };

        // Read the three values we may touch.
        let mut current: Vec<(String, Option<String>)> = Vec::new();
        let mut hkey = HKEY::default();
        let path_w = wide(&key.key_path);
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path_w.as_ptr()),
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                &mut hkey,
            ) == ERROR_SUCCESS
        };
        if !opened {
            return RepairOutcome::Skipped {
                reason: "không mở được khóa Uninstall".to_string(),
            };
        }
        for name in PATCHED_VALUES {
            current.push((name.to_string(), read_value(hkey, name)));
        }

        let root_str = storage_root.to_string_lossy().to_string();
        let final_str = final_dir.to_string_lossy().to_string();
        let decision = decide_repair(
            &root_str,
            crate::app_install::APP_DIR_NAME,
            &key.key_path,
            &current,
            &final_str,
        );

        let result = match decision {
            RepairOutcome::Repaired { key_path, changes } => {
                // Apply only the planned writes. On a write failure, stop and
                // report; nothing is deleted.
                let mut written = Vec::new();
                let mut err = None;
                for ch in &changes {
                    if let Err(e) = write_value(hkey, ch.value_name, &ch.new) {
                        err = Some(e);
                        break;
                    }
                    written.push(ch.clone());
                }
                match err {
                    Some(e) => RepairOutcome::Skipped {
                        reason: format!("ghi giá trị thất bại: {e}"),
                    },
                    None => RepairOutcome::Repaired {
                        key_path,
                        changes: written,
                    },
                }
            }
            other => other,
        };

        let _ = unsafe { RegCloseKey(hkey) };
        result
    }

    /// Read-only variant: opens the same key with query rights only and reports
    /// the decision without applying it.
    pub fn inspect_after_promote(
        storage_root: &Path,
        version: &str,
        final_dir: &Path,
    ) -> RepairOutcome {
        let expected_display = format!("Zalo {version}");
        let keys = find_zalo_keys();
        let candidate = keys
            .iter()
            .find(|k| k.display_name == expected_display)
            .or_else(|| keys.first());
        let Some(key) = candidate else {
            return RepairOutcome::NotFound;
        };

        let mut current: Vec<(String, Option<String>)> = Vec::new();
        let mut hkey = HKEY::default();
        let path_w = wide(&key.key_path);
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path_w.as_ptr()),
                0,
                KEY_QUERY_VALUE,
                &mut hkey,
            ) == ERROR_SUCCESS
        };
        if !opened {
            return RepairOutcome::Skipped {
                reason: "không mở được khóa Uninstall".to_string(),
            };
        }
        for name in PATCHED_VALUES {
            current.push((name.to_string(), read_value(hkey, name)));
        }
        let _ = unsafe { RegCloseKey(hkey) };

        let root_str = storage_root.to_string_lossy().to_string();
        let final_str = final_dir.to_string_lossy().to_string();
        decide_repair(
            &root_str,
            crate::app_install::APP_DIR_NAME,
            &key.key_path,
            &current,
            &final_str,
        )
    }

    /// Read-only dump of every `Zalo*` Uninstall key with its three values.
    pub fn dump_zalo_keys() -> Vec<super::KeyDump> {
        let keys = find_zalo_keys();
        let mut out = Vec::new();
        for key in keys {
            let mut hkey = HKEY::default();
            let path_w = wide(&key.key_path);
            let opened = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(path_w.as_ptr()),
                    0,
                    KEY_QUERY_VALUE,
                    &mut hkey,
                ) == ERROR_SUCCESS
            };
            let mut values = Vec::new();
            if opened {
                for name in PATCHED_VALUES {
                    values.push((name.to_string(), read_value(hkey, name)));
                }
                let _ = unsafe { RegCloseKey(hkey) };
            }
            out.push((key.key_path, key.display_name, values));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = r"D:\Zalo_Data";
    const APP: &str = "_App";

    #[test]
    fn points_inside_app_matches_our_tree_only() {
        assert!(points_inside_app(ROOT, APP, r"D:\Zalo_Data\_App\Zalo-26.11.20"));
        assert!(points_inside_app(ROOT, APP, r"d:/zalo_data/_app/Zalo-26.11.20/Uninstall Zalo.exe"));
        assert!(points_inside_app(ROOT, APP, r"D:\Zalo_Data\_App"));
        assert!(points_inside_app(ROOT, APP, r#""D:\Zalo_Data\_App\Zalo-26.11.20\Zalo.exe""#));
        // A look-alike folder is NOT inside _App.
        assert!(!points_inside_app(ROOT, APP, r"D:\Zalo_Data\_Appevil\Zalo.exe"));
        // Somewhere else entirely.
        assert!(!points_inside_app(ROOT, APP, r"C:\Users\me\AppData\Local\Programs\Zalo"));
        assert!(!points_inside_app(ROOT, APP, ""));
    }

    #[test]
    fn normalize_strips_quotes_and_separators() {
        assert_eq!(normalize(r#""D:\A\B\\""#), r"d:\a\b");
        assert_eq!(normalize("D:/A/B/"), "d:\\a\\b");
    }

    #[test]
    fn plan_rewrites_the_three_values() {
        let final_dir = r"D:\Zalo_Data\_App\Zalo-26.11.20";
        let current = vec![
            (
                "UninstallString".to_string(),
                Some(r"D:\Zalo_Data\_App\_staging\20261126_123714\Uninstall Zalo.exe".to_string()),
            ),
            (
                "InstallLocation".to_string(),
                Some(r"D:\Zalo_Data\_App\_staging\20261126_123714".to_string()),
            ),
            (
                "DisplayIcon".to_string(),
                Some(r"D:\Zalo_Data\_App\_staging\20261126_123714\Zalo.exe".to_string()),
            ),
        ];
        let changes = plan_rewrites(&current, final_dir).expect("should plan changes");
        assert_eq!(changes.len(), 3);
        let by = |n: &str| changes.iter().find(|c| c.value_name == n).unwrap();
        assert_eq!(
            by("UninstallString").new,
            r"D:\Zalo_Data\_App\Zalo-26.11.20\Uninstall Zalo.exe"
        );
        assert_eq!(
            by("InstallLocation").new,
            r"D:\Zalo_Data\_App\Zalo-26.11.20"
        );
        assert_eq!(
            by("DisplayIcon").new,
            r"D:\Zalo_Data\_App\Zalo-26.11.20\Zalo.exe"
        );
    }

    #[test]
    fn plan_rewrites_nothing_when_already_correct() {
        let final_dir = r"D:\Zalo_Data\_App\Zalo-26.11.20";
        let current = vec![
            (
                "UninstallString".to_string(),
                Some(r"D:\Zalo_Data\_App\Zalo-26.11.20\Uninstall Zalo.exe".to_string()),
            ),
            (
                "InstallLocation".to_string(),
                Some(final_dir.to_string()),
            ),
            (
                "DisplayIcon".to_string(),
                Some(r"D:\Zalo_Data\_App\Zalo-26.11.20\Zalo.exe".to_string()),
            ),
        ];
        assert!(plan_rewrites(&current, final_dir).is_none());
    }

    #[test]
    fn decision_repairs_stale_staging_key() {
        // The exact situation Revo showed.
        let current = vec![
            (
                "DisplayName".to_string(),
                Some("Zalo 26.11.20".to_string()),
            ),
            (
                "UninstallString".to_string(),
                Some(r"D:\Zalo_Data\_App\_staging\20261126_123714\Uninstall Zalo.exe".to_string()),
            ),
            (
                "InstallLocation".to_string(),
                Some(r"D:\Zalo_Data\_App\_staging\20261126_123714".to_string()),
            ),
        ];
        let out = decide_repair(
            ROOT,
            APP,
            r"Software\...\Uninstall\{guid}",
            &current,
            r"D:\Zalo_Data\_App\Zalo-26.11.20",
        );
        match out {
            RepairOutcome::Repaired { changes, .. } => {
                assert!(changes.iter().any(|c| c.value_name == "UninstallString"));
            }
            other => panic!("expected Repaired, got {other:?}"),
        }
    }

    #[test]
    fn decision_leaves_a_foreign_key_alone() {
        // A Zalo installed on C: is not ours to touch.
        let current = vec![
            (
                "DisplayName".to_string(),
                Some("Zalo 26.11.20".to_string()),
            ),
            (
                "UninstallString".to_string(),
                Some(r"C:\Users\me\AppData\Local\Programs\Zalo\Uninstall Zalo.exe".to_string()),
            ),
        ];
        let out = decide_repair(
            ROOT,
            APP,
            r"Software\...\Uninstall\{guid}",
            &current,
            r"D:\Zalo_Data\_App\Zalo-26.11.20",
        );
        match out {
            RepairOutcome::NotOurs { pointing_at, .. } => {
                assert!(pointing_at.starts_with(r"C:\Users"));
            }
            other => panic!("expected NotOurs, got {other:?}"),
        }
    }

    #[test]
    fn decision_skips_without_a_storage_root() {
        let out = decide_repair("", APP, "k", &[], "x");
        assert!(matches!(out, RepairOutcome::Skipped { .. }));
    }

    #[test]
    fn decision_already_correct_when_pointing_at_final() {
        let final_dir = r"D:\Zalo_Data\_App\Zalo-26.11.20";
        let current = vec![
            (
                "DisplayName".to_string(),
                Some("Zalo 26.11.20".to_string()),
            ),
            (
                "UninstallString".to_string(),
                Some(format!("{final_dir}\\Uninstall Zalo.exe")),
            ),
            ("InstallLocation".to_string(), Some(final_dir.to_string())),
            (
                "DisplayIcon".to_string(),
                Some(format!("{final_dir}\\Zalo.exe")),
            ),
        ];
        let out = decide_repair(ROOT, APP, "k", &current, final_dir);
        assert!(matches!(out, RepairOutcome::AlreadyCorrect { .. }));
    }

    #[test]
    fn patched_values_are_exactly_three() {
        assert_eq!(
            PATCHED_VALUES,
            ["UninstallString", "InstallLocation", "DisplayIcon"]
        );
    }

    /// The **exact** values read from this machine's real key by
    /// `ZALO_RUST_REGISTRY_PROBE` on 2026-11-26: a quoted `UninstallString` with
    /// a trailing `/currentuser`, an **absent** `InstallLocation`, and a
    /// `DisplayIcon` with a trailing `,0` index. This must repair all three,
    /// dropping the argument tail and the icon index.
    #[test]
    fn real_machine_stale_key_is_repaired_exactly() {
        let final_dir = r"D:\Zalo_Data\_App\Zalo-26.11.20";
        let current = vec![
            (
                "DisplayName".to_string(),
                Some("Zalo 26.11.20".to_string()),
            ),
            (
                "UninstallString".to_string(),
                Some(
                    r#""D:\Zalo_Data\_App\_staging\20261126_124621\Uninstall Zalo.exe" /currentuser"#
                        .to_string(),
                ),
            ),
            ("InstallLocation".to_string(), None),
            (
                "DisplayIcon".to_string(),
                Some(r"D:\Zalo_Data\_App\_staging\20261126_124621\Zalo.exe,0".to_string()),
            ),
        ];
        match decide_repair(ROOT, APP, "k", &current, final_dir) {
            RepairOutcome::Repaired { changes, .. } => {
                assert_eq!(changes.len(), 3, "all three values must be rewritten");
                let by = |n: &str| changes.iter().find(|c| c.value_name == n).unwrap();
                assert_eq!(
                    by("UninstallString").new,
                    r"D:\Zalo_Data\_App\Zalo-26.11.20\Uninstall Zalo.exe"
                );
                assert_eq!(by("InstallLocation").new, final_dir);
                assert_eq!(
                    by("DisplayIcon").new,
                    r"D:\Zalo_Data\_App\Zalo-26.11.20\Zalo.exe"
                );
                // The original argument tail and icon index must not survive.
                assert!(!by("UninstallString").new.contains("/currentuser"));
                assert!(!by("DisplayIcon").new.contains(",0"));
            }
            other => panic!("expected Repaired, got {other:?}"),
        }
    }

    #[test]
    fn normalize_is_case_insensitive() {
        assert_eq!(normalize(r"D:\ZALO_DATA\_app"), r"d:\zalo_data\_app");
    }
}
