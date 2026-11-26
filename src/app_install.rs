//! Managed Zalo application copies on the persistent drive.
//!
//! Zalo-Rust can own its own Zalo PC copy instead of relying on the system
//! installation under `C:\Users\<user>\AppData\Local\Programs\Zalo`, which Deep
//! Freeze wipes on every reboot. Every managed copy lives under
//! `<storage_root>\_App\` — never on `C:`:
//!
//! ```text
//! <storage_root>\
//!   _App\
//!     Zalo-26.11.20\          one folder per installed version
//!       Zalo.exe              the outer launcher stub
//!       Zalo-26.11.20\
//!         Zalo.exe            the real Electron binary (this is what we launch)
//!       resources\ plugins\ locales\ *.dll ...
//!     _staging\<timestamp>\   while installing; renamed to Zalo-<version> after checks
//!     _downloads\             the downloaded ZaloSetup-<version>.exe files are KEPT
//!     _failed_<timestamp>\    an abandoned staging folder (renamed, never deleted)
//! ```
//!
//! ## Safety rules (enforced here and in `update.rs`)
//!
//! * Nothing is ever deleted. A failed staging folder is *renamed* to
//!   `_failed_<timestamp>` (a rename within the same volume).
//! * Every path is validated to stay inside `<storage_root>`.
//! * A version string must match `^[0-9]+(\.[0-9]+){1,3}$` before it is used in
//!   a path, so a hostile file name can never escape the `_App` folder.
//!
//! ## Why the real exe is nested
//!
//! The official NSIS installer always produces an outer `Zalo.exe` (a 778 KB
//! launcher stub, `FileVersion 1.0.0.0`) plus the real Electron binary at
//! `Zalo-<version>\Zalo.exe` (`FileVersion <version>.xxxx`, ~240 MB). Both are
//! preserved exactly as the installer lays them out — the manager never flattens
//! or rewrites the tree — and [`managed_exe`] resolves the *real* inner binary
//! explicitly, so launch code and tests always agree on which one runs.

use std::path::{Path, PathBuf};

/// The manager's own folder inside the storage root.
pub const APP_DIR_NAME: &str = "_App";
/// Prefix of every installed version folder.
pub const VERSION_PREFIX: &str = "Zalo-";
/// Folder used while installing (then renamed to `Zalo-<version>`).
pub const STAGING_DIR_NAME: &str = "_staging";
/// Folder that keeps every downloaded installer.
pub const DOWNLOADS_DIR_NAME: &str = "_downloads";
/// Prefix of an abandoned staging folder.
pub const FAILED_PREFIX: &str = "_failed_";

/// `true` when `version` is a safe, well-formed dotted numeric version.
///
/// Matches `^[0-9]+(\.[0-9]+){1,3}$`: at least one dot, at most three, and only
/// ASCII digits. This is checked **before** a version is ever used to build a
/// path, so `..`, a drive letter or a separator can never appear.
pub fn validate_version(version: &str) -> Result<(), String> {
    let v = version.trim();
    if v.is_empty() {
        return Err("Chuỗi phiên bản không được để trống.".into());
    }
    let parts: Vec<&str> = v.split('.').collect();
    if parts.len() < 2 || parts.len() > 4 {
        return Err(format!(
            "Phiên bản '{version}' không hợp lệ (cần dạng số, ví dụ 26.11.20)."
        ));
    }
    for p in parts {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("Phiên bản '{version}' không hợp lệ."));
        }
    }
    Ok(())
}

/// Parses a version string into a fixed 4-component numeric tuple for numeric
/// (not lexical) comparison. Returns `None` for an invalid string.
///
/// `"26.6.11"` → `[26, 6, 11, 0]` and `"26.10.1"` → `[26, 10, 1, 0]`, so a
/// numeric comparison correctly reports `26.6.11 < 26.10.1` (whereas a lexical
/// one would wrongly say `"26.10.1" < "26.6.11"`).
pub fn parse_version(version: &str) -> Option<[u32; 4]> {
    validate_version(version).ok()?;
    let mut out = [0u32; 4];
    for (i, p) in version.trim().split('.').enumerate() {
        out[i] = p.parse::<u32>().ok()?;
    }
    Some(out)
}

/// Compares two version strings numerically. Invalid strings sort last.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    match (parse_version(a), parse_version(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}

/// Extracts the version from a `Zalo-<version>` folder name.
pub fn version_from_folder_name(name: &str) -> Option<String> {
    let v = name.strip_prefix(VERSION_PREFIX)?;
    if validate_version(v).is_ok() {
        Some(v.to_string())
    } else {
        None
    }
}

/// The `<storage_root>\_App` root, if a storage root is configured.
pub fn app_root(storage_root: &Path) -> PathBuf {
    storage_root.join(APP_DIR_NAME)
}

/// The folder that holds one installed version: `<storage_root>\_App\Zalo-<v>`.
///
/// Returns an error for an invalid version so a bad string can never be turned
/// into a path.
pub fn version_dir(storage_root: &Path, version: &str) -> Result<PathBuf, String> {
    validate_version(version)?;
    Ok(app_root(storage_root).join(format!("{VERSION_PREFIX}{version}")))
}

/// The real Electron binary inside a version folder.
///
/// The installer nests the real binary one level down
/// (`Zalo-<version>\Zalo.exe`); the outer `Zalo.exe` is only a launcher stub.
/// Resolution prefers the nested real binary and falls back to the outer one so
/// an unusual future layout still launches something.
pub fn managed_exe(version_dir: &Path) -> Option<PathBuf> {
    // 1. The real Electron binary: `<version_dir>\Zalo-<ver>\Zalo.exe`, where the
    //    inner folder name equals the outer one.
    if let Some(outer) = version_dir.file_name().and_then(|n| n.to_str()) {
        let inner = version_dir.join(outer).join("Zalo.exe");
        if inner.is_file() {
            return Some(inner);
        }
    }
    // 2. Fallback: an inner `Zalo-*\Zalo.exe` chosen by the largest file.
    let mut best: Option<(u64, PathBuf)> = None;
    if let Ok(entries) = std::fs::read_dir(version_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let candidate = p.join("Zalo.exe");
                if candidate.is_file() {
                    let size = std::fs::metadata(&candidate).map(|m| m.len()).unwrap_or(0);
                    match &best {
                        Some((s, _)) if *s >= size => {}
                        _ => best = Some((size, candidate)),
                    }
                }
            }
        }
    }
    if let Some((_, p)) = best {
        return Some(p);
    }
    // 3. Last resort: the outer stub.
    let outer = version_dir.join("Zalo.exe");
    if outer.is_file() {
        return Some(outer);
    }
    None
}

/// The Chromium/Electron runtime files an installed Zalo **must** have for
/// `Zalo.exe` to actually create a window.
///
/// Discovered by comparing a working install (`Zalo\Zalo-24.10.1\`) with the
/// broken managed copy on this machine: the app payload (`Zalo.exe`,
/// `resources\app.asar`, `plugins\`, `*.dll`) was present while **every** loader
/// file was gone, and Chromium aborted at ICU init with
/// `Invalid file descriptor to ICU data received` before ever making a window.
///
/// These are the files whose absence makes the launch fail *before* any window
/// exists, so they are exactly what a completeness check has to look for.
pub const REQUIRED_RUNTIME_FILES: [&str; 8] = [
    "icudtl.dat",
    "resources.pak",
    "chrome_100_percent.pak",
    "chrome_200_percent.pak",
    "snapshot_blob.bin",
    "v8_context_snapshot.bin",
    "vk_swiftshader_icd.json",
    "resources/app.asar",
];

/// A folder that must exist for the runtime to be complete.
pub const REQUIRED_RUNTIME_DIRS: [&str; 1] = ["locales"];

/// Why a version folder is not usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayloadStatus {
    /// The folder has the exe, every runtime file and the `locales` folder.
    Complete,
    /// No resolvable inner `Zalo.exe` at all.
    NoExe,
    /// The exe is there but these runtime entries are missing.
    Incomplete {
        /// Missing file names (relative to the inner folder), sorted.
        missing: Vec<String>,
    },
}

impl PayloadStatus {
    /// `true` only for [`PayloadStatus::Complete`].
    pub fn is_complete(&self) -> bool {
        matches!(self, PayloadStatus::Complete)
    }

    /// The missing entry names, empty when complete or when there is no exe.
    pub fn missing(&self) -> &[String] {
        match self {
            PayloadStatus::Incomplete { missing } => missing,
            _ => &[],
        }
    }

    /// A short Vietnamese explanation for the UI.
    pub fn reason(&self) -> String {
        match self {
            PayloadStatus::Complete => "Đầy đủ".to_string(),
            PayloadStatus::NoExe => "Thiếu Zalo.exe".to_string(),
            PayloadStatus::Incomplete { missing } => {
                format!("Thiếu {} tệp runtime của Electron", missing.len())
            }
        }
    }
}

/// Checks whether an installed version folder can actually run Zalo.
///
/// The inner folder (the one that holds the real Electron binary — see
/// [`managed_exe`]) is where Chromium looks for its loaders, so the check is run
/// against **that** folder, not the outer stub folder. Discovering the inner
/// folder from the exe path keeps this in step with [`managed_exe`]: whatever exe
/// would be launched is the folder whose runtime files are verified.
///
/// Strictly read-only.
pub fn check_payload(version_dir: &Path) -> PayloadStatus {
    let exe = match managed_exe(version_dir) {
        Some(e) => e,
        None => return PayloadStatus::NoExe,
    };
    let root = exe.parent().unwrap_or(version_dir);

    let mut missing: Vec<String> = Vec::new();
    for f in REQUIRED_RUNTIME_FILES {
        if !root.join(f).is_file() {
            missing.push(f.replace('/', "\\"));
        }
    }
    for d in REQUIRED_RUNTIME_DIRS {
        if !root.join(d).is_dir() {
            missing.push(d.to_string());
        }
    }
    if missing.is_empty() {
        PayloadStatus::Complete
    } else {
        missing.sort();
        PayloadStatus::Incomplete { missing }
    }
}

/// One installed managed version plus the size of its folder on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledVersion {
    /// The version string (`26.11.20`).
    pub version: String,
    /// Absolute path of the version folder.
    pub dir: PathBuf,
    /// Total bytes used by the folder (best-effort, bounded).
    pub size_bytes: u64,
    /// Whether the folder can actually run (`Complete`) or is missing runtime
    /// files (`Incomplete`/`NoExe`). A broken copy is still listed so the UI can
    /// tell the user exactly what is wrong instead of silently ignoring it.
    pub payload: PayloadStatus,
}

impl InstalledVersion {
    /// Human-readable size, e.g. `412,3 MB`.
    pub fn size_display(&self) -> String {
        human_size(self.size_bytes)
    }

    /// `true` when this copy can be launched meaningfully.
    pub fn is_usable(&self) -> bool {
        self.payload.is_complete()
    }
}

/// Formats a byte count in Vietnamese style (`412,3 MB`).
pub fn human_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * MB;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB).replace('.', ",")
    } else if b >= MB {
        format!("{:.1} MB", b / MB).replace('.', ",")
    } else {
        format!("{:.0} KB", b / 1024.0)
    }
}

/// Scans `<storage_root>\_App` for installed versions and returns them sorted by
/// numeric version, **newest first**.
///
/// Only folders named `Zalo-<valid-version>` are considered; `_staging`,
/// `_downloads` and `_failed_*` are ignored. Strictly read-only.
pub fn scan_installed(storage_root: &Path) -> Vec<InstalledVersion> {
    let root = app_root(storage_root);
    let mut out: Vec<InstalledVersion> = Vec::new();
    let entries = match std::fs::read_dir(&root) {
        Ok(e) => e,
        Err(_) => return out,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n,
            None => continue,
        };
        let version = match version_from_folder_name(name) {
            Some(v) => v,
            None => continue,
        };
        // A folder without a resolvable Zalo.exe is not a usable version.
        if managed_exe(&path).is_none() {
            continue;
        }
        out.push(InstalledVersion {
            version,
            size_bytes: dir_size_bounded(&path),
            payload: check_payload(&path),
            dir: path,
        });
    }
    out.sort_by(|a, b| compare_versions(&b.version, &a.version));
    out
}

/// The highest installed managed version **that can actually run**.
///
/// A version folder missing its Electron runtime files (see [`check_payload`])
/// is skipped here, so a broken copy can never be selected as "the latest
/// installed" and can never be launched into a stuck state.
pub fn highest_usable(storage_root: &Path) -> Option<InstalledVersion> {
    scan_installed(storage_root)
        .into_iter()
        .find(|v| v.is_usable())
}

/// Recursively sums file sizes under `dir`, bounded so a pathological tree can
/// never stall the UI thread for long.
fn dir_size_bounded(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    let mut visits = 0u32;
    const MAX_VISITS: u32 = 20_000;
    while let Some(d) = stack.pop() {
        visits += 1;
        if visits > MAX_VISITS {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                stack.push(e.path());
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Creates `<storage_root>\_App`, `_downloads` and the staging root. Only
/// `create_dir_all` is used; nothing is ever removed.
pub fn ensure_app_dirs(storage_root: &Path) -> std::io::Result<PathBuf> {
    let root = app_root(storage_root);
    std::fs::create_dir_all(&root)?;
    std::fs::create_dir_all(root.join(DOWNLOADS_DIR_NAME))?;
    std::fs::create_dir_all(root.join(STAGING_DIR_NAME))?;
    Ok(root)
}

/// Makes a unique staging folder `<storage_root>\_App\_staging\<timestamp>`.
///
/// `create_dir_all` is used, and the folder is unique because the timestamp is
/// nanosecond based; a collision simply reuses the folder (nothing is deleted).
pub fn new_staging_dir(storage_root: &Path, stamp: &str) -> std::io::Result<PathBuf> {
    let dir = app_root(storage_root)
        .join(STAGING_DIR_NAME)
        .join(sanitize_stamp(stamp));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Keeps only digits, `_` and `-` so a timestamp is always filesystem-safe.
fn sanitize_stamp(stamp: &str) -> String {
    let s: String = stamp
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '_' || *c == '-')
        .collect();
    if s.is_empty() {
        "0".to_string()
    } else {
        s
    }
}

/// The staging scratch folder for the installer environment:
/// `<staging>\tmp`. Only created, never removed.
pub fn staging_tmp(staging: &Path) -> PathBuf {
    staging.join("tmp")
}

/// Result of promoting a staging folder to an installed version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromoteOutcome {
    /// The staging folder was renamed to `Zalo-<version>`.
    Renamed { version: String, dir: PathBuf },
    /// `Zalo-<version>` already existed, so the existing folder is used and the
    /// staging folder is renamed to `_failed_<timestamp>` with `reason`.
    AlreadyExisted {
        version: String,
        dir: PathBuf,
        failed_dir: PathBuf,
    },
}

/// Renames `_staging\<stamp>` to `Zalo-<version>`.
///
/// If `Zalo-<version>` already exists the staging folder is *renamed* (never
/// deleted) to `_failed_<stamp>` and the existing version is reported, so an
/// interrupted duplicate install can never overwrite a good one.
pub fn promote_staging(
    storage_root: &Path,
    staging: &Path,
    version: &str,
    stamp: &str,
) -> Result<PromoteOutcome, String> {
    validate_version(version)?;
    let final_dir = version_dir(storage_root, version)?;
    if final_dir.exists() {
        let failed = app_root(storage_root).join(format!("{FAILED_PREFIX}{}", sanitize_stamp(stamp)));
        let failed = rename_staging_aside(staging, &failed);
        return Ok(PromoteOutcome::AlreadyExisted {
            version: version.to_string(),
            dir: final_dir,
            failed_dir: failed,
        });
    }
    rename_with_retry(staging, &final_dir)
        .map_err(|e| format!("Không đổi tên được thư mục cài đặt: {e}"))?;
    Ok(PromoteOutcome::Renamed {
        version: version.to_string(),
        dir: final_dir,
    })
}

/// Renames `from` to `to`, retrying briefly on a transient lock.
///
/// Windows can keep a handle on a just-terminated process's image (and on the
/// files it was writing) for a short moment, so a `rename` immediately after
/// the smoke test may fail with "Access is denied" even though the rename is
/// perfectly legal a few hundred milliseconds later. This retries with a short
/// back-off a bounded number of times; it never deletes anything.
fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    const ATTEMPTS: u32 = 20;
    let mut last = None;
    for attempt in 0..ATTEMPTS {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                if attempt + 1 < ATTEMPTS {
                    std::thread::sleep(std::time::Duration::from_millis(150));
                }
            }
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("rename failed")))
}

/// Renames an abandoned staging folder aside (to `_failed_<stamp>`), returning
/// the destination it actually landed on. Never deletes; if the destination
/// exists, a numeric suffix is appended so nothing is overwritten.
pub fn rename_staging_aside(staging: &Path, preferred: &Path) -> PathBuf {
    let mut target = preferred.to_path_buf();
    let mut n = 1u32;
    while target.exists() {
        target = PathBuf::from(format!("{}_{n}", preferred.display()));
        n += 1;
        if n > 1000 {
            break;
        }
    }
    match std::fs::rename(staging, &target) {
        Ok(()) => target,
        Err(_) => preferred.to_path_buf(),
    }
}

/// The path of a downloaded installer: `_App\_downloads\ZaloSetup-<version>.exe`.
pub fn installer_path(storage_root: &Path, version: &str) -> Result<PathBuf, String> {
    validate_version(version)?;
    Ok(app_root(storage_root)
        .join(DOWNLOADS_DIR_NAME)
        .join(format!("ZaloSetup-{version}.exe")))
}

/// The in-progress download file: `...\ZaloSetup-<version>.exe.part`.
pub fn installer_part_path(storage_root: &Path, version: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::from(format!(
        "{}.part",
        installer_path(storage_root, version)?.display()
    )))
}

/// The managed exe to launch for a chosen version, honouring resolution rules.
///
/// Resolution order (spec):
///   1. selected managed version, if configured, its `Zalo.exe` exists **and its
///      runtime files are complete**;
///   2. the highest installed managed version that is complete;
///   3. `(none)` — the caller falls back to the custom path / C: auto-detection.
///
/// A version folder that is missing its Electron runtime files (the broken state
/// observed in Step 0) is never returned: launching it would produce no window.
pub fn apply_best_managed(
    storage_root: &Path,
    selected: Option<&str>,
) -> Option<(String, PathBuf)> {
    if let Some(v) = selected {
        if let Ok(dir) = version_dir(storage_root, v) {
            if check_payload(&dir).is_complete() {
                if let Some(exe) = managed_exe(&dir) {
                    return Some((v.to_string(), exe));
                }
            }
        }
    }
    highest_usable(storage_root)
        .and_then(|iv| managed_exe(&iv.dir).map(|exe| (iv.version, exe)))
}

/// Renames an unusable `Zalo-<version>` folder aside so a fresh, complete copy
/// can be installed into the canonical name.
///
/// Nothing is deleted: the broken folder keeps all of its files under a new name
/// (`Zalo-<version>_broken_<stamp>`), exactly as the project's "never delete"
/// rule requires. Returns the path the folder actually landed on.
///
/// This is the repair half of "an incomplete managed copy must not silently
/// break every launch": the promotion of a new install cannot proceed while the
/// canonical name is taken, so the broken copy is moved out of the way first.
pub fn rename_broken_version_aside(
    storage_root: &Path,
    version: &str,
    stamp: &str,
) -> Result<PathBuf, String> {
    let dir = version_dir(storage_root, version)?;
    if !dir.exists() {
        return Err(format!("Không có thư mục Zalo-{version} để đổi tên."));
    }
    let preferred = app_root(storage_root).join(format!(
        "{VERSION_PREFIX}{version}_broken_{}",
        sanitize_stamp(stamp)
    ));
    let landed = rename_staging_aside(&dir, &preferred);
    Ok(landed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_validation_accepts_dotted_numbers() {
        for ok in ["26.11.20", "26.6.11", "1.0", "26.10.1", "1.2.3.4"] {
            assert!(validate_version(ok).is_ok(), "should accept {ok}");
        }
    }

    #[test]
    fn version_validation_rejects_unsafe_strings() {
        for bad in [
            "", "26", "26.", ".26", "26..11", "26.11.20.1.2", "v26.11", "26.11.20-beta",
            "..", "26/11", "26\\11", "26.1 1", "26.١١",
        ] {
            assert!(validate_version(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn versions_compare_numerically_not_lexically() {
        use std::cmp::Ordering::*;
        assert_eq!(compare_versions("26.6.11", "26.10.1"), Less);
        assert_eq!(compare_versions("26.10.1", "26.6.11"), Greater);
        assert_eq!(compare_versions("26.11.20", "26.11.20"), Equal);
        assert_eq!(compare_versions("26.11.2", "26.11.20"), Less);
        assert_eq!(compare_versions("26.11", "26.11.0"), Equal);
        // Invalid versions sort last so they never win "highest".
        assert_eq!(compare_versions("bogus", "1.0"), Greater);
        assert_eq!(compare_versions("1.0", "bogus"), Less);
    }

    #[test]
    fn folder_names_parse_to_versions() {
        assert_eq!(version_from_folder_name("Zalo-26.11.20").as_deref(), Some("26.11.20"));
        assert_eq!(version_from_folder_name("Zalo-1.0").as_deref(), Some("1.0"));
        assert_eq!(version_from_folder_name("Zalo-bogus"), None);
        assert_eq!(version_from_folder_name("_staging"), None);
        assert_eq!(version_from_folder_name("Zalo-"), None);
        assert_eq!(version_from_folder_name("Zalo-26.11.20.beta"), None);
    }

    #[test]
    fn version_dir_stays_inside_app_root() {
        let root = PathBuf::from(r"D:\Zalo_Data");
        let dir = version_dir(&root, "26.11.20").unwrap();
        assert_eq!(dir, root.join("_App").join("Zalo-26.11.20"));
        // A hostile string can never produce a path.
        assert!(version_dir(&root, "..\\..\\evil").is_err());
        assert!(version_dir(&root, "26.11.20").unwrap().starts_with(app_root(&root)));
    }

    #[test]
    fn installer_paths_are_named_for_the_version() {
        let root = PathBuf::from(r"D:\Zalo_Data");
        let p = installer_path(&root, "26.11.20").unwrap();
        assert!(p.ends_with(r"_downloads\ZaloSetup-26.11.20.exe"));
        let part = installer_part_path(&root, "26.11.20").unwrap();
        assert!(part.display().to_string().ends_with("ZaloSetup-26.11.20.exe.part"));
        assert!(installer_path(&root, "bogus").is_err());
    }

    #[test]
    fn human_size_formats_in_vietnamese_style() {
        assert!(human_size(412 * 1024 * 1024).contains("MB"));
        assert!(human_size(412 * 1024 * 1024).contains(','));
        assert!(human_size(2 * 1024 * 1024 * 1024).contains("GB"));
        assert!(human_size(2048).contains("KB"));
    }

    /// A unique scratch root under %TEMP%. Nothing is ever deleted, mirroring the
    /// product's own rule, so every test gets its own stamp.
    fn scratch_root(tag: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("zalo_rust_app_{tag}_{stamp}"));
        std::fs::create_dir_all(&dir).expect("scratch root");
        dir
    }

    /// Lays down a fake installed version with the nested real-exe layout **and**
    /// a complete Electron runtime, so the payload check reports `Complete`.
    fn fake_version(root: &Path, version: &str) {
        let dir = version_dir(root, version).unwrap();
        let inner = dir.join(format!("{VERSION_PREFIX}{version}"));
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(dir.join("Zalo.exe"), b"stub").unwrap();
        std::fs::write(inner.join("Zalo.exe"), b"real-binary-bigger").unwrap();
        write_complete_runtime(&inner);
    }

    /// Writes every file/folder [`check_payload`] requires into `inner`.
    fn write_complete_runtime(inner: &Path) {
        for f in REQUIRED_RUNTIME_FILES {
            let p = inner.join(f);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(p, b"x").unwrap();
        }
        for d in REQUIRED_RUNTIME_DIRS {
            std::fs::create_dir_all(inner.join(d)).unwrap();
        }
    }

    /// Reproduces the **observed broken on-disk layout** from Step 0: the app
    /// payload exists (exe, asar, the shipped DLLs) but every Electron runtime
    /// loader is gone. Only the exe is written here, which is the minimum that
    /// makes `managed_exe` resolve; the runtime files are deliberately absent.
    fn fake_broken_version(root: &Path, version: &str) {
        let dir = version_dir(root, version).unwrap();
        let inner = dir.join(format!("{VERSION_PREFIX}{version}"));
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(dir.join("Zalo.exe"), b"stub").unwrap();
        std::fs::write(inner.join("Zalo.exe"), b"real-binary-bigger").unwrap();
        // `resources\app.asar` is an app file, not a loader; write it so the only
        // missing entries are the Chromium runtime loaders.
        std::fs::create_dir_all(inner.join("resources")).unwrap();
        std::fs::write(inner.join("resources").join("app.asar"), b"asar").unwrap();
    }

    #[test]
    fn managed_exe_prefers_the_nested_real_binary() {
        let root = scratch_root("nested");
        fake_version(&root, "26.11.20");
        let dir = version_dir(&root, "26.11.20").unwrap();
        let exe = managed_exe(&dir).unwrap();
        assert_eq!(exe, dir.join("Zalo-26.11.20").join("Zalo.exe"));
    }

    /// A storage root whose path contains a **space** (spec item 8) must resolve
    /// to the real nested binary, not the outer stub, and the resolved path must
    /// round-trip exactly. This is the path the launcher hands to
    /// `launch_with_profile`, and it is the case a naive `%1`-style quoting breaks.
    #[test]
    fn managed_exe_handles_a_storage_root_with_a_space() {
        let base = scratch_root("spaced");
        let root = base.join("Zalo Data");
        std::fs::create_dir_all(&root).unwrap();
        fake_version(&root, "26.11.20");
        let dir = version_dir(&root, "26.11.20").unwrap();
        assert!(
            dir.to_string_lossy().contains(' '),
            "the scratch root must actually contain a space"
        );
        let exe = managed_exe(&dir).unwrap();
        assert_eq!(exe, dir.join("Zalo-26.11.20").join("Zalo.exe"));
        assert!(exe.is_file(), "the resolved nested exe must exist on disk");
        assert!(exe.to_string_lossy().contains("Zalo Data"));
    }

    #[test]
    fn scan_installed_sorts_numerically_newest_first() {
        let root = scratch_root("scan");
        fake_version(&root, "26.6.11");
        fake_version(&root, "26.10.1");
        fake_version(&root, "26.11.20");
        // Noise folders must be ignored.
        std::fs::create_dir_all(app_root(&root).join("_staging")).unwrap();
        std::fs::create_dir_all(app_root(&root).join("_downloads")).unwrap();
        std::fs::create_dir_all(app_root(&root).join("_failed_123")).unwrap();
        std::fs::create_dir_all(app_root(&root).join("Zalo-notaversion")).unwrap();

        let list = scan_installed(&root);
        let versions: Vec<String> = list.iter().map(|v| v.version.clone()).collect();
        assert_eq!(versions, vec!["26.11.20", "26.10.1", "26.6.11"]);
        assert_eq!(highest_usable(&root).unwrap().version, "26.11.20");
    }

    #[test]
    fn resolution_prefers_selected_then_highest() {
        let root = scratch_root("resolve");
        fake_version(&root, "26.6.11");
        fake_version(&root, "26.10.1");

        // A selected, valid version wins.
        let (v, _) = apply_best_managed(&root, Some("26.6.11")).unwrap();
        assert_eq!(v, "26.6.11");

        // A selected-but-missing version falls back to the highest.
        let (v, _) = apply_best_managed(&root, Some("99.99.99")).unwrap();
        assert_eq!(v, "26.10.1");

        // No selection → highest installed.
        let (v, _) = apply_best_managed(&root, None).unwrap();
        assert_eq!(v, "26.10.1");

        // No managed installs at all → None (caller falls back to custom / C:).
        let empty = scratch_root("resolve_empty");
        assert!(apply_best_managed(&empty, None).is_none());
    }

    #[test]
    fn complete_payload_is_reported_complete() {
        let root = scratch_root("payload_ok");
        fake_version(&root, "26.11.20");
        let dir = version_dir(&root, "26.11.20").unwrap();
        assert_eq!(check_payload(&dir), PayloadStatus::Complete);
    }

    /// REGRESSION for the Step 0 root cause: a managed folder that has the app
    /// payload but none of the Electron loaders must be reported incomplete, and
    /// must never be selected for launch.
    #[test]
    fn observed_broken_layout_is_detected_and_not_selected() {
        let root = scratch_root("payload_broken");
        fake_broken_version(&root, "26.11.20");
        let dir = version_dir(&root, "26.11.20").unwrap();

        let status = check_payload(&dir);
        assert!(!status.is_complete(), "a loader-less copy is not complete");
        let missing = status.missing();
        assert!(
            missing.iter().any(|m| m == "icudtl.dat"),
            "icudtl.dat must be reported missing: {missing:?}"
        );
        assert!(
            missing.iter().any(|m| m == "locales"),
            "the locales folder must be reported missing: {missing:?}"
        );
        // `resources\app.asar` is present, so it must NOT be listed.
        assert!(
            !missing.iter().any(|m| m == "resources\\app.asar"),
            "app.asar is present and must not be listed: {missing:?}"
        );

        // It is still *listed* (so the UI can explain it) but never *selected*.
        assert_eq!(scan_installed(&root).len(), 1);
        assert!(highest_usable(&root).is_none());
        assert!(
            apply_best_managed(&root, None).is_none(),
            "a broken copy must never be the launch target"
        );
        assert!(
            apply_best_managed(&root, Some("26.11.20")).is_none(),
            "an explicitly selected broken copy must still be refused"
        );
    }

    #[test]
    fn selection_falls_back_to_a_complete_older_version() {
        let root = scratch_root("payload_fallback");
        fake_broken_version(&root, "26.11.20");
        fake_version(&root, "26.10.1");

        // The newest is broken, so the complete older one must win.
        let (v, _) = apply_best_managed(&root, None).unwrap();
        assert_eq!(v, "26.10.1");
        // Even when the broken one is explicitly selected, a complete copy is
        // preferred over launching something that cannot open a window.
        let (v, _) = apply_best_managed(&root, Some("26.11.20")).unwrap();
        assert_eq!(v, "26.10.1");
    }

    #[test]
    fn rename_broken_version_aside_keeps_every_file() {
        let root = scratch_root("repair_rename");
        fake_broken_version(&root, "26.11.20");
        let dir = version_dir(&root, "26.11.20").unwrap();

        let landed = rename_broken_version_aside(&root, "26.11.20", "20260101_000000").unwrap();
        assert!(!dir.exists(), "the canonical name must be free for a reinstall");
        assert!(landed.is_dir(), "the broken folder must still exist, renamed");
        assert!(
            landed.join("Zalo-26.11.20").join("Zalo.exe").is_file(),
            "no file may be lost by the rename"
        );
        let name = landed.file_name().unwrap().to_string_lossy();
        assert!(
            name.starts_with("Zalo-26.11.20_broken_"),
            "unexpected rename target: {name}"
        );
        // Removing a folder that is not there is a clear error, not a panic.
        assert!(rename_broken_version_aside(&root, "26.11.20", "x").is_err());
    }

    #[test]
    fn promote_staging_renames_into_place() {
        let root = scratch_root("promote");
        ensure_app_dirs(&root).unwrap();
        let staging = new_staging_dir(&root, "1000").unwrap();
        let inner = staging.join("Zalo-26.11.20");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("Zalo.exe"), b"real").unwrap();

        let outcome = promote_staging(&root, &staging, "26.11.20", "1000").unwrap();
        match outcome {
            PromoteOutcome::Renamed { version, dir } => {
                assert_eq!(version, "26.11.20");
                assert!(dir.is_dir());
                assert!(dir.join("Zalo-26.11.20").join("Zalo.exe").is_file());
            }
            other => panic!("expected Renamed, got {other:?}"),
        }
        // The staging folder is gone (it moved), not deleted.
        assert!(!staging.exists());
    }

    #[test]
    fn promote_staging_moves_aside_a_duplicate_instead_of_overwriting() {
        let root = scratch_root("promote_dup");
        fake_version(&root, "26.11.20");
        ensure_app_dirs(&root).unwrap();
        let staging = new_staging_dir(&root, "2000").unwrap();
        std::fs::create_dir_all(staging.join("Zalo-26.11.20")).unwrap();

        let outcome = promote_staging(&root, &staging, "26.11.20", "2000").unwrap();
        match outcome {
            PromoteOutcome::AlreadyExisted {
                version,
                dir,
                failed_dir,
            } => {
                assert_eq!(version, "26.11.20");
                assert!(dir.is_dir(), "existing version must be kept");
                assert!(failed_dir.is_dir(), "staging folder must be renamed aside");
                assert!(failed_dir
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(FAILED_PREFIX));
            }
            other => panic!("expected AlreadyExisted, got {other:?}"),
        }
        // The original good version was never overwritten.
        let exe = managed_exe(&version_dir(&root, "26.11.20").unwrap()).unwrap();
        assert!(exe.is_file());
    }

    #[test]
    fn rename_staging_aside_never_overwrites() {
        let root = scratch_root("aside");
        let a = root.join("stage_a");
        std::fs::create_dir_all(&a).unwrap();
        let preferred = root.join("_failed_1");
        let b = root.join("stage_b");
        std::fs::create_dir_all(&b).unwrap();

        let first = rename_staging_aside(&a, &preferred);
        assert_eq!(first, preferred);
        // A second rename with the same preferred target must land elsewhere.
        let second = rename_staging_aside(&b, &preferred);
        assert_ne!(second, preferred);
        assert!(second.exists());
    }

    #[test]
    fn ensure_app_dirs_creates_keeps_folders() {
        let root = scratch_root("dirs");
        let app = ensure_app_dirs(&root).unwrap();
        assert!(app.ends_with("_App"));
        assert!(app.join("_downloads").is_dir());
        assert!(app.join("_staging").is_dir());
        // Idempotent.
        ensure_app_dirs(&root).unwrap();
    }

    /// A source-level guard: no code path in the crate may delete anything.
    ///
    /// The project's central promise is that updates and rollbacks never remove
    /// a file or folder. This test reads every `src/*.rs` and fails if any of
    /// the deletion primitives appears in production code. Test modules are
    /// skipped: the guard's own needle list would otherwise match itself.
    #[test]
    fn no_source_file_calls_a_deletion_primitive() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let forbidden = [
            concat!("remove", "_file("),
            concat!("remove", "_dir("),
            concat!("remove", "_dir_all("),
        ];
        let mut offenders: Vec<String> = Vec::new();

        let entries = std::fs::read_dir(&src).expect("src dir must be readable");
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let mut in_tests = false;
            for (i, line) in text.lines().enumerate() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("#[cfg(test)]") {
                    in_tests = true;
                }
                if in_tests || trimmed.starts_with("//") {
                    continue;
                }
                for needle in forbidden {
                    if line.contains(needle) {
                        offenders.push(format!(
                            "{}:{}: {}",
                            path.file_name().unwrap().to_string_lossy(),
                            i + 1,
                            trimmed
                        ));
                    }
                }
            }
        }

        assert!(
            offenders.is_empty(),
            "no code may delete files/folders, but found:\n{}",
            offenders.join("\n")
        );
    }

    #[test]
    fn expected_deletion_helper_allowlist_is_empty() {
        // Guards against a future contributor reintroducing a helper named
        // `delete_*` as an escape hatch: the README says there is exactly one
        // documented deletion (the HKCU Run value), performed via the registry
        // API — never the filesystem.
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let needle = concat!("fn ", "delete_");
        let mut hits: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(&src).unwrap().flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let mut in_tests = false;
            for line in text.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("#[cfg(test)]") {
                    in_tests = true;
                }
                if in_tests || trimmed.starts_with("//") {
                    continue;
                }
                if line.contains(needle) {
                    hits.push(trimmed.to_string());
                }
            }
        }
        assert!(hits.is_empty(), "no `fn delete_*` allowed: {hits:?}");
    }
}
