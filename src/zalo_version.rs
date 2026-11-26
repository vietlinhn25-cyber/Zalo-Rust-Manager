//! Reading the **real** version of a Zalo installation, and deciding whether it
//! is outdated relative to the latest official version.
//!
//! ## Why this exists
//!
//! On this machine two very different Zalo trees are present:
//!
//! * the user-chosen `D:\Zalo\Zalo.exe` (a 1 MB launcher **stub**) that nests the
//!   real binary at `D:\Zalo\Zalo-24.10.1\Zalo.exe` (130 MB, FileVersion
//!   `24.10.1`), and
//! * the managed `D:\Zalo_Data\_App\Zalo-26.11.20\Zalo.exe` (also a stub) that
//!   nests the real binary at `...\Zalo-26.11.20\Zalo.exe` (229 MB, FileVersion
//!   `26.11.20.3672`).
//!
//! The outer stub always reports `1.0.0.0`, so it can never be used to decide
//! freshness. The real version comes from **the enclosing `Zalo-<version>`
//! folder name**, which is exact and matches the official installer's own
//! naming. Only when no such folder can be found do we fall back to the
//! executable's `FileVersion`, trimmed to three components (so `26.11.20.3672`
//! compares equal to the official `26.11.20`).
//!
//! ## What "outdated" means
//!
//! A version is outdated when it is **strictly older** than the latest official
//! version. Equal or newer is honoured. When the latest version is unknown
//! (offline with no cache) nothing is ever called outdated — see
//! [`Freshness::Unknown`].
//!
//! SAFETY: every function here is strictly read-only. Nothing is deleted.

use std::path::{Path, PathBuf};

use crate::app_install::{compare_versions, validate_version};

/// How fresh a given installation is relative to the latest official version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Freshness {
    /// A usable installation that is at (or ahead of) the latest official build.
    Current { version: String, latest: String },
    /// A usable installation that is strictly older than the latest official
    /// build, so it must not be launched until it is updated.
    Outdated {
        version: String,
        latest: String,
    },
    /// No usable installation at all.
    Missing,
    /// A usable installation exists, but the latest official version could not
    /// be determined (offline, blocked, bad answer). The installation is **not**
    /// treated as outdated: it is launched as-is.
    Unknown { version: String },
}

impl Freshness {
    /// `true` when the caller may launch this installation right now.
    pub fn may_launch(&self) -> bool {
        matches!(
            self,
            Freshness::Current { .. } | Freshness::Unknown { .. }
        )
    }

    /// `true` when an update is required before launching.
    pub fn needs_update(&self) -> bool {
        matches!(self, Freshness::Outdated { .. })
    }

    /// The version we would launch, when there is one.
    pub fn version(&self) -> Option<&str> {
        match self {
            Freshness::Current { version, .. }
            | Freshness::Outdated { version, .. }
            | Freshness::Unknown { version } => Some(version),
            Freshness::Missing => None,
        }
    }
}

/// The result of probing one executable on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbedVersion {
    /// The version we could establish, if any.
    pub version: Option<String>,
    /// Where the version came from, for the log/UI.
    pub source: VersionSource,
}

/// Where a probed version came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionSource {
    /// The enclosing `Zalo-<version>` folder name (exact, preferred).
    FolderName,
    /// The executable's own `FileVersion` resource (trimmed to 3 parts).
    FileVersion,
    /// Nothing usable was found.
    Unknown,
}

/// Reads the version of the installation that owns `exe`.
///
/// Order of preference:
///   1. The nearest ancestor folder whose name parses as `Zalo-<version>`.
///   2. The executable's `FileVersion`, trimmed to three components.
///
/// The outer launcher stub is always bypassed: if `exe` is a small stub its
/// sibling `Zalo-<version>\Zalo.exe` is probed instead, because only that binary
/// carries the real `FileVersion`.
pub fn probe(exe: &Path) -> ProbedVersion {
    // 1. Folder name from any ancestor (the managed and the custom layout both
    //    nest the real binary inside `Zalo-<version>`).
    if let Some(v) = version_from_ancestor_folder(exe) {
        return ProbedVersion {
            version: Some(v),
            source: VersionSource::FolderName,
        };
    }

    // 2. FileVersion of the executable, or of the nested real binary when `exe`
    //    is the stub.
    if let Some(v) = file_version_3(exe) {
        if !is_stub_version(&v) {
            return ProbedVersion {
                version: Some(v),
                source: VersionSource::FileVersion,
            };
        }
    }
    if let Some(inner) = nested_real_exe(exe) {
        if let Some(v) = file_version_3(&inner) {
            if !is_stub_version(&v) {
                return ProbedVersion {
                    version: Some(v),
                    source: VersionSource::FileVersion,
                };
            }
        }
    }

    ProbedVersion {
        version: None,
        source: VersionSource::Unknown,
    }
}

/// Walks up from `exe` looking for a `Zalo-<version>` folder name.
fn version_from_ancestor_folder(exe: &Path) -> Option<String> {
    let mut cur = exe.parent();
    while let Some(dir) = cur {
        if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
            if let Some(v) = crate::app_install::version_from_folder_name(name) {
                return Some(v);
            }
        }
        cur = dir.parent();
    }
    None
}

/// `true` for the launcher stub's placeholder version (`1.0.0.0`).
fn is_stub_version(v: &str) -> bool {
    matches!(
        crate::app_install::parse_version(v),
        Some([1, 0, 0, 0])
    )
}

/// The nested real binary next to a stub: `<dir>\Zalo-<x>\Zalo.exe` (largest).
fn nested_real_exe(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let candidate = p.join("Zalo.exe");
        if candidate.is_file() {
            let size = std::fs::metadata(&candidate).map(|m| m.len()).unwrap_or(0);
            match &best {
                Some((s, _)) if *s >= size => {}
                _ => best = Some((size, candidate)),
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Reads `FileVersion` and trims it to three numeric components.
///
/// `26.11.20.3672` becomes `26.11.20`, so it compares equal to the official
/// `26.11.20`. Returns `None` when the resource is missing or not numeric.
fn file_version_3(path: &Path) -> Option<String> {
    let raw = read_file_version(path)?;
    trim_to_three(&raw)
}

/// Trims a dotted version to its first three numeric components.
///
/// Accepts a 3- or 4-part version; anything non-numeric yields `None`.
pub fn trim_to_three(raw: &str) -> Option<String> {
    let core = raw.trim();
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() < 2 {
        return None;
    }
    let take = parts.len().min(3);
    let mut out: Vec<&str> = Vec::with_capacity(take);
    for p in parts.iter().take(take) {
        let p = p.trim();
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        out.push(p);
    }
    let joined = out.join(".");
    if validate_version(&joined).is_ok() {
        Some(joined)
    } else {
        None
    }
}

/// Decides the freshness of `exe` against `latest`.
///
/// * `latest == None` → [`Freshness::Unknown`] when a version is known, else
///   [`Freshness::Missing`]. The caller must **not** block the launch.
/// * A known version strictly older than `latest` → [`Freshness::Outdated`].
pub fn freshness(probed: &ProbedVersion, latest: Option<&str>) -> Freshness {
    let Some(version) = probed.version.clone() else {
        return Freshness::Missing;
    };
    match latest {
        None => Freshness::Unknown { version },
        Some(l) => {
            let cmp = compare_versions(&version, l);
            if cmp == std::cmp::Ordering::Less {
                Freshness::Outdated {
                    version,
                    latest: l.to_string(),
                }
            } else {
                Freshness::Current {
                    version,
                    latest: l.to_string(),
                }
            }
        }
    }
}

/// Convenience: probe `exe` and classify it in one call (read-only).
pub fn check(exe: &Path, latest: Option<&str>) -> (ProbedVersion, Freshness) {
    let p = probe(exe);
    let f = freshness(&p, latest);
    (p, f)
}

#[cfg(windows)]
fn read_file_version(path: &Path) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    use windows::Win32::Storage::FileSystem::{VS_FIXEDFILEINFO, VS_FFI_SIGNATURE};

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(
            PCWSTR(wide.as_ptr()),
            0,
            size,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
        )
        .is_err()
        {
            return None;
        }
        let mut info: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        let sub: Vec<u16> = "\\".encode_utf16().chain(std::iter::once(0)).collect();
        if !VerQueryValueW(
            buf.as_ptr() as *const core::ffi::c_void,
            PCWSTR(sub.as_ptr()),
            &mut info,
            &mut len,
        )
        .as_bool()
        {
            return None;
        }
        if info.is_null() || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let ffi = &*(info as *const VS_FIXEDFILEINFO);
        if ffi.dwSignature != VS_FFI_SIGNATURE as u32 {
            return None;
        }
        let ms = ffi.dwFileVersionMS;
        let ls = ffi.dwFileVersionLS;
        let major = (ms >> 16) & 0xFFFF;
        let minor = ms & 0xFFFF;
        let build = (ls >> 16) & 0xFFFF;
        let rev = ls & 0xFFFF;
        Some(format!("{major}.{minor}.{build}.{rev}"))
    }
}

#[cfg(not(windows))]
fn read_file_version(_path: &Path) -> Option<String> {
    None
}

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn trims_four_part_file_version_to_three() {
        assert_eq!(trim_to_three("26.11.20.3672").as_deref(), Some("26.11.20"));
        assert_eq!(trim_to_three("24.10.1.0").as_deref(), Some("24.10.1"));
        assert_eq!(trim_to_three("26.11.20").as_deref(), Some("26.11.20"));
        assert_eq!(trim_to_three("1.0").as_deref(), Some("1.0"));
    }

    #[test]
    fn trims_reject_junk() {
        assert_eq!(trim_to_three(""), None);
        assert_eq!(trim_to_three("abc"), None);
        assert_eq!(trim_to_three("26.11.beta"), None);
        assert_eq!(trim_to_three("v26.11.20"), None);
        assert_eq!(trim_to_three("1"), None);
    }

    #[test]
    fn folder_name_from_managed_layout_is_exact() {
        // The exact managed path observed on this machine.
        let exe = PathBuf::from(r"D:\Zalo_Data\_App\Zalo-26.11.20\Zalo-26.11.20\Zalo.exe");
        assert_eq!(
            version_from_ancestor_folder(&exe).as_deref(),
            Some("26.11.20")
        );
    }

    #[test]
    fn folder_name_from_custom_layout_is_exact() {
        // The exact user-chosen path observed on this machine.
        let exe = PathBuf::from(r"D:\Zalo\Zalo-24.10.1\Zalo.exe");
        assert_eq!(
            version_from_ancestor_folder(&exe).as_deref(),
            Some("24.10.1")
        );
    }

    #[test]
    fn folder_name_absent_when_no_versioned_ancestor() {
        let exe = PathBuf::from(r"D:\somewhere\Zalo.exe");
        assert_eq!(version_from_ancestor_folder(&exe), None);
    }

    #[test]
    fn stub_version_is_recognised() {
        assert!(is_stub_version("1.0.0.0"));
        assert!(!is_stub_version("26.11.20.3672"));
        assert!(!is_stub_version("24.10.1"));
    }

    #[test]
    fn freshness_outdated_when_strictly_older() {
        let p = ProbedVersion {
            version: Some("24.10.1".into()),
            source: VersionSource::FolderName,
        };
        let f = freshness(&p, Some("26.11.20"));
        assert_eq!(
            f,
            Freshness::Outdated {
                version: "24.10.1".into(),
                latest: "26.11.20".into()
            }
        );
        assert!(f.needs_update());
        assert!(!f.may_launch());
    }

    #[test]
    fn freshness_current_when_equal_or_newer() {
        let p = ProbedVersion {
            version: Some("26.11.20".into()),
            source: VersionSource::FolderName,
        };
        let f = freshness(&p, Some("26.11.20"));
        assert!(f.may_launch());
        assert!(!f.needs_update());

        let newer = ProbedVersion {
            version: Some("26.12.1".into()),
            source: VersionSource::FolderName,
        };
        assert!(freshness(&newer, Some("26.11.20")).may_launch());
    }

    #[test]
    fn unknown_latest_never_blocks_a_known_version() {
        // Offline with a usable install: must be launchable.
        let p = ProbedVersion {
            version: Some("24.10.1".into()),
            source: VersionSource::FolderName,
        };
        let f = freshness(&p, None);
        assert_eq!(
            f,
            Freshness::Unknown {
                version: "24.10.1".into()
            }
        );
        assert!(f.may_launch());
        assert!(!f.needs_update());
    }

    #[test]
    fn missing_when_no_version_can_be_probed() {
        let p = ProbedVersion {
            version: None,
            source: VersionSource::Unknown,
        };
        let f = freshness(&p, Some("26.11.20"));
        assert_eq!(f, Freshness::Missing);
        assert!(!f.may_launch());
        assert!(!f.needs_update());
    }

    #[test]
    fn numeric_comparison_not_lexical() {
        // "26.6.11" is older than "26.10.1" numerically.
        let p = ProbedVersion {
            version: Some("26.6.11".into()),
            source: VersionSource::FolderName,
        };
        assert!(freshness(&p, Some("26.10.1")).needs_update());
    }
}
