//! The **launch pre-flight**: the single decision point every launch walks
//! through before Zalo is started.
//!
//! ## Why this exists
//!
//! Before this module, `Mở` / a `--launch` shortcut / autostart went straight
//! from "resolve an exe" to "spawn it". On this machine that meant the old
//! user-chosen `D:\Zalo` (24.10.1) was launched and immediately showed Zalo's
//! *"Yêu cầu cập nhật ứng dụng"* screen, with no way for the manager to know.
//!
//! Every launch now asks this module one question: **which version should I
//! run, and do I have to update first?** The answer is a pure
//! [`PreflightDecision`] with no I/O, so it is fully unit-testable, and the
//! worker/UI only has to execute it.
//!
//! ## Rules (from the goal, non-negotiable)
//!
//! * A usable managed version that is **not** older than the latest official
//!   build is launched immediately.
//! * No usable version, **or** the chosen one is strictly older than the latest
//!   official build → an update runs first, then the launch.
//! * When the latest version is **unknown** (offline, no cache) a launch whose
//!   version exists is **not** blocked. Only a total absence of any usable
//!   version blocks.
//! * A user-chosen custom exe strictly older than the latest official build is
//!   **not** used: its stored path is kept, the managed latest is used instead,
//!   and a one-time toast is shown.
//!
//! SAFETY: pure logic only. Nothing here touches the filesystem.

use crate::zalo_version::{self, Freshness};

/// Which executable the resolution step picked, before any freshness check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Candidate {
    /// A managed copy under `<storage_root>\_App\Zalo-<version>`.
    Managed { version: String },
    /// A user-chosen path (the stored `zalo_exe_path`).
    Custom { version: Option<String> },
    /// A classic auto-detected `%LOCALAPPDATA%\Programs\Zalo` installation.
    AutoDetected { version: Option<String> },
    /// Nothing usable was found.
    None,
}

impl Candidate {
    /// The version we know for this candidate, if any.
    pub fn version(&self) -> Option<&str> {
        match self {
            Candidate::Managed { version } => Some(version),
            Candidate::Custom { version } => version.as_deref(),
            Candidate::AutoDetected { version } => version.as_deref(),
            Candidate::None => None,
        }
    }

    /// A human-friendly label for the "nguồn" (source) column.
    pub fn source_label(&self) -> &'static str {
        match self {
            Candidate::Managed { .. } => "tự quản lý",
            Candidate::Custom { .. } => "người dùng chỉ định",
            Candidate::AutoDetected { .. } => "tự dò trên máy",
            Candidate::None => "(chưa có)",
        }
    }
}

/// What the caller must do next for a launch request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightDecision {
    /// Launch the given version right away.
    Launch {
        version: String,
        candidate: Candidate,
    },
    /// An update is required first, then launch.
    UpdateThenLaunch {
        /// The version we would have run (may be missing).
        current: Option<String>,
        /// The official version to install.
        latest: String,
        /// Why the update is needed, for the log.
        reason: UpdateReason,
    },
    /// The launch cannot proceed; the caller shows `reason` and a retry button.
    Blocked { reason: String },
    /// A launch that should run the existing version, with a one-time toast
    /// explaining that a stored custom path was bypassed.
    LaunchWithToast {
        version: String,
        candidate: Candidate,
        toast: String,
    },
}

/// Why an update was triggered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateReason {
    /// No usable installation exists at all.
    NoVersionInstalled,
    /// The chosen installation is strictly older than the latest official build.
    ChosenIsOutdated,
}

impl UpdateReason {
    pub fn label(&self) -> &'static str {
        match self {
            UpdateReason::NoVersionInstalled => "chưa có bản Zalo nào",
            UpdateReason::ChosenIsOutdated => "bản đang dùng đã cũ",
        }
    }
}

/// Inputs to the pure decision. The caller has already resolved the candidate
/// and probed versions; this function performs no I/O.
#[derive(Debug, Clone)]
pub struct PreflightInputs {
    /// The candidate the resolver picked (managed preferred, then custom, …).
    pub candidate: Candidate,
    /// The freshness of that candidate against `latest`.
    pub freshness: Freshness,
    /// The latest official version, when it is known. This is authoritative even
    /// when no installation exists (so `Missing` can still trigger an update).
    pub latest: Option<String>,
    /// Whether a stored custom path exists at all (so the bypass toast can be
    /// raised even when the managed candidate wins).
    pub custom_path_stored: bool,
    /// Whether the stored custom path is itself strictly older than `latest`.
    pub custom_is_outdated: bool,
    /// Whether a managed copy is available to fall back to.
    pub managed_available: bool,
    /// Whether an update is even possible (a storage root is configured).
    pub can_update: bool,
}

/// Decides what a launch request must do.
///
/// The decision is deliberately conservative: it **never** blocks when it is
/// unsure, and it **never** silently ignores a known-outdated build.
pub fn decide(inp: &PreflightInputs) -> PreflightDecision {
    // 1. No usable version anywhere → update (or block if we cannot).
    if matches!(inp.freshness, Freshness::Missing) {
        return match inp.latest.clone() {
            Some(latest) if inp.can_update => PreflightDecision::UpdateThenLaunch {
                current: None,
                latest,
                reason: UpdateReason::NoVersionInstalled,
            },
            _ => PreflightDecision::Blocked {
                reason: "Chưa có bản Zalo nào và chưa thể cập nhật. Hãy chọn thư mục lưu trữ \
                         và kết nối mạng, rồi thử lại."
                    .to_string(),
            },
        };
    }

    // 2. A known-outdated chosen installation → update first.
    if inp.freshness.needs_update() {
        if let Freshness::Outdated { version, latest } = &inp.freshness {
            if inp.can_update {
                return PreflightDecision::UpdateThenLaunch {
                    current: Some(version.clone()),
                    latest: latest.clone(),
                    reason: UpdateReason::ChosenIsOutdated,
                };
            }
            return PreflightDecision::Blocked {
                reason: format!(
                    "Bản Zalo {version} đã cũ (mới nhất {latest}) nhưng chưa thể cập nhật. \
                     Hãy kiểm tra ổ đĩa lưu trữ và kết nối mạng, rồi thử lại."
                ),
            };
        }
    }

    // 3. A usable version. If a *stored custom path* is itself outdated and the
    //    managed copy won, honour managed and raise a one-time toast.
    if !inp.freshness.may_launch() {
        return PreflightDecision::Blocked {
            reason: "Không xác định được phiên bản Zalo để chạy.".to_string(),
        };
    }
    let version = match inp.freshness.version() {
        Some(v) => v.to_string(),
        None => {
            return PreflightDecision::Blocked {
                reason: "Không xác định được phiên bản Zalo để chạy.".to_string(),
            }
        }
    };

    if inp.custom_path_stored
        && inp.custom_is_outdated
        && inp.managed_available
        && !matches!(inp.candidate, Candidate::Custom { .. })
    {
        let latest = inp
            .latest
            .clone()
            .unwrap_or_else(|| "(không rõ)".to_string());
        return PreflightDecision::LaunchWithToast {
            version,
            candidate: inp.candidate.clone(),
            toast: format!(
                "Đường dẫn Zalo do bạn chỉ định đã cũ (bản mới nhất là {latest}). \
                 Đã dùng bản tự quản lý thay thế; đường dẫn cũ vẫn được giữ nguyên."
            ),
        };
    }

    PreflightDecision::Launch {
        version,
        candidate: inp.candidate.clone(),
    }
}

/// A convenience wrapper that computes the managed fallback for the common
/// "stored custom path is outdated" case, used by the resolver and by tests.
pub fn custom_is_outdated(custom_version: Option<&str>, latest: Option<&str>) -> bool {
    match (custom_version, latest) {
        (Some(c), Some(l)) => {
            crate::app_install::compare_versions(c, l) == std::cmp::Ordering::Less
        }
        _ => false,
    }
}

/// Classifies a candidate directly, for callers that already know the version.
pub fn freshness_of(version: Option<&str>, latest: Option<&str>) -> Freshness {
    let probed = zalo_version::ProbedVersion {
        version: version.map(|s| s.to_string()),
        source: if version.is_some() {
            zalo_version::VersionSource::FolderName
        } else {
            zalo_version::VersionSource::Unknown
        },
    };
    zalo_version::freshness(&probed, latest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canned(
        candidate: Candidate,
        freshness: Freshness,
        custom_stored: bool,
        custom_outdated: bool,
        managed: bool,
        can_update: bool,
    ) -> PreflightInputs {
        // Derive `latest` from the freshness when it carries one.
        let latest = match &freshness {
            Freshness::Current { latest, .. } | Freshness::Outdated { latest, .. } => {
                Some(latest.clone())
            }
            _ => None,
        };
        PreflightInputs {
            candidate,
            freshness,
            latest,
            custom_path_stored: custom_stored,
            custom_is_outdated: custom_outdated,
            managed_available: managed,
            can_update,
        }
    }

    /// Like [`canned`] but with an explicit latest (for the "nothing installed"
    /// case where the freshness carries no version).
    fn canned_with_latest(
        candidate: Candidate,
        freshness: Freshness,
        latest: Option<&str>,
        can_update: bool,
    ) -> PreflightInputs {
        PreflightInputs {
            candidate,
            freshness,
            latest: latest.map(|s| s.to_string()),
            custom_path_stored: false,
            custom_is_outdated: false,
            managed_available: false,
            can_update,
        }
    }

    #[test]
    fn current_managed_version_launches_immediately() {
        let inp = canned(
            Candidate::Managed {
                version: "26.11.20".into(),
            },
            Freshness::Current {
                version: "26.11.20".into(),
                latest: "26.11.20".into(),
            },
            true,
            true, // even if the stored custom path is old…
            true,
            true,
        );
        match decide(&inp) {
            PreflightDecision::LaunchWithToast { version, .. } => {
                // …managed wins and a toast explains the bypass.
                assert_eq!(version, "26.11.20");
            }
            other => panic!("expected LaunchWithToast, got {other:?}"),
        }
    }

    #[test]
    fn current_managed_launches_plainly_when_no_custom_path() {
        let inp = canned(
            Candidate::Managed {
                version: "26.11.20".into(),
            },
            Freshness::Current {
                version: "26.11.20".into(),
                latest: "26.11.20".into(),
            },
            false,
            false,
            true,
            true,
        );
        assert!(matches!(
            decide(&inp),
            PreflightDecision::Launch { .. }
        ));
    }

    #[test]
    fn outdated_chosen_version_updates_then_launches() {
        let inp = canned(
            Candidate::Custom {
                version: Some("24.10.1".into()),
            },
            Freshness::Outdated {
                version: "24.10.1".into(),
                latest: "26.11.20".into(),
            },
            true,
            true,
            false,
            true,
        );
        match decide(&inp) {
            PreflightDecision::UpdateThenLaunch {
                current, latest, reason,
            } => {
                assert_eq!(current.as_deref(), Some("24.10.1"));
                assert_eq!(latest, "26.11.20");
                assert_eq!(reason, UpdateReason::ChosenIsOutdated);
            }
            other => panic!("expected UpdateThenLaunch, got {other:?}"),
        }
    }

    #[test]
    fn no_version_installed_updates_then_launches() {
        let inp = canned_with_latest(
            Candidate::None,
            Freshness::Missing,
            Some("26.11.20"),
            true,
        );
        match decide(&inp) {
            PreflightDecision::UpdateThenLaunch { reason, latest, current } => {
                assert_eq!(reason, UpdateReason::NoVersionInstalled);
                assert_eq!(latest, "26.11.20");
                assert_eq!(current, None);
            }
            other => panic!("expected UpdateThenLaunch, got {other:?}"),
        }
    }

    #[test]
    fn unknown_latest_launches_the_existing_version() {
        // Offline with a usable managed install: must NOT be blocked.
        let inp = canned(
            Candidate::Managed {
                version: "26.11.20".into(),
            },
            Freshness::Unknown {
                version: "26.11.20".into(),
            },
            true,
            false,
            true,
            false, // even with no ability to update
        );
        assert!(matches!(
            decide(&inp),
            PreflightDecision::Launch { .. }
        ));
    }

    #[test]
    fn missing_and_cannot_update_blocks_with_a_reason() {
        let inp = canned_with_latest(Candidate::None, Freshness::Missing, None, false);
        match decide(&inp) {
            PreflightDecision::Blocked { reason } => {
                assert!(reason.contains("Chưa có bản Zalo"));
            }
            other => panic!("expected Blocked, got {other:?}"),
        }
    }

    #[test]
    fn outdated_and_cannot_update_blocks_with_a_reason() {
        let inp = canned(
            Candidate::Managed {
                version: "24.10.1".into(),
            },
            Freshness::Outdated {
                version: "24.10.1".into(),
                latest: "26.11.20".into(),
            },
            false,
            false,
            true,
            false,
        );
        match decide(&inp) {
            PreflightDecision::Blocked { reason } => {
                assert!(reason.contains("đã cũ"));
                assert!(reason.contains("26.11.20"));
            }
            other => panic!("expected Blocked, got {other:?}"),
        }
    }

    #[test]
    fn custom_is_outdated_only_when_strictly_older() {
        assert!(custom_is_outdated(Some("24.10.1"), Some("26.11.20")));
        assert!(!custom_is_outdated(Some("26.11.20"), Some("26.11.20")));
        assert!(!custom_is_outdated(Some("27.0.0"), Some("26.11.20")));
        // Unknown latest never marks anything outdated.
        assert!(!custom_is_outdated(Some("24.10.1"), None));
        assert!(!custom_is_outdated(None, Some("26.11.20")));
    }

    #[test]
    fn numeric_not_lexical_ordering_is_used() {
        assert!(custom_is_outdated(Some("26.6.11"), Some("26.10.1")));
        assert!(!custom_is_outdated(Some("26.10.1"), Some("26.6.11")));
    }

    /// The exact configuration found on the development machine: the stored
    /// custom path is `D:\Zalo\Zalo.exe` (24.10.1, old) while a managed copy of
    /// 26.11.20 exists. The stored path must be refused in favour of managed, the
    /// user must be told once, and the old path must be kept.
    #[test]
    fn real_machine_config_prefers_managed_and_warns_once() {
        let inp = canned(
            Candidate::Managed {
                version: "26.11.20".into(),
            },
            Freshness::Current {
                version: "26.11.20".into(),
                latest: "26.11.20".into(),
            },
            true,  // a custom path IS stored
            true,  // and it is 24.10.1, strictly older
            true,  // a managed copy is available
            true,
        );
        match decide(&inp) {
            PreflightDecision::LaunchWithToast {
                version,
                candidate,
                toast,
            } => {
                assert_eq!(version, "26.11.20");
                assert_eq!(candidate, Candidate::Managed {
                    version: "26.11.20".into(),
                });
                assert!(toast.contains("đã cũ"));
                assert!(toast.contains("giữ nguyên"));
            }
            other => panic!("expected LaunchWithToast, got {other:?}"),
        }
    }

    #[test]
    fn freshness_of_handles_absent_version() {
        assert_eq!(freshness_of(None, Some("26.11.20")), Freshness::Missing);
        assert!(matches!(
            freshness_of(Some("24.10.1"), None),
            Freshness::Unknown { .. }
        ));
    }

    #[test]
    fn candidate_source_labels_are_vietnamese() {
        assert_eq!(
            Candidate::Managed {
                version: "1.0".into()
            }
            .source_label(),
            "tự quản lý"
        );
        assert_eq!(Candidate::Custom { version: None }.source_label(), "người dùng chỉ định");
        assert_eq!(Candidate::None.source_label(), "(chưa có)");
    }
}
