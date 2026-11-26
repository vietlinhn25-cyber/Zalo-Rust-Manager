//! Authenticode signature verification for downloaded installers.
//!
//! A downloaded `ZaloSetup-x64-<version>.exe` is only accepted when:
//!
//! 1. `WinVerifyTrust` reports the file's Authenticode signature is valid
//!    (this uses the Windows certificate store and the full trust chain), **and**
//! 2. the signer certificate's subject contains `CN=VNG GROUP JSC`, the real
//!    publisher verified in Step 0.
//!
//! Only the **CN** is pinned. The signing certificate rotates (the certificate
//! seen in Step 0 expires 10 Dec 2026), so pinning a serial number or thumbprint
//! would break on the next rotation. Verification stays "signature valid" +
//! "issued to VNG GROUP JSC".
//!
//! SAFETY: strictly read-only — it opens the file for reading and asks the OS to
//! verify it. Nothing is written, moved, or removed.

/// The result of verifying one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureCheck {
    /// The signature is valid and the subject contains the expected CN.
    Trusted { subject: String },
    /// The signature verified but the publisher is not the expected one.
    WrongPublisher { subject: String },
    /// No signature, or the signature did not verify.
    Invalid { reason: String },
}

impl SignatureCheck {
    /// `true` only for [`SignatureCheck::Trusted`].
    pub fn is_trusted(&self) -> bool {
        matches!(self, SignatureCheck::Trusted { .. })
    }

    /// The signer subject, when one could be read.
    pub fn subject(&self) -> Option<&str> {
        match self {
            SignatureCheck::Trusted { subject } | SignatureCheck::WrongPublisher { subject } => {
                Some(subject)
            }
            SignatureCheck::Invalid { .. } => None,
        }
    }

    /// A Vietnamese explanation for the UI.
    pub fn reason_text(&self) -> String {
        match self {
            SignatureCheck::Trusted { subject } => {
                format!("Chữ ký hợp lệ. Nhà phát hành: {subject}")
            }
            SignatureCheck::WrongPublisher { subject } => format!(
                "Tệp được ký bởi '{subject}', không phải VNG GROUP JSC. Đã từ chối cài đặt."
            ),
            SignatureCheck::Invalid { reason } => {
                format!("Tệp không có chữ ký số hợp lệ ({reason}). Đã từ chối cài đặt.")
            }
        }
    }
}

/// Decides whether a subject string matches the expected publisher CN.
///
/// The value obtained from Windows may be either the bare common name
/// (`VNG GROUP JSC`, from `CERT_NAME_SIMPLE_DISPLAY_TYPE`) or a full RDN string
/// (`CN=VNG GROUP JSC, O=...`). Both are accepted, case-insensitively, and the
/// comparison is anchored so a longer name that merely *contains* the expected
/// text (e.g. `VNG GROUP JSC EVIL`) is rejected.
pub fn subject_matches_expected(subject: &str, expected_cn: &str) -> bool {
    let s = subject.trim().to_ascii_lowercase();
    let e = expected_cn.trim().to_ascii_lowercase();
    if s.is_empty() || e.is_empty() {
        return false;
    }
    // Bare CN form.
    if s == e {
        return true;
    }
    // RDN form: the CN component must equal the expected name exactly.
    let cn_needle = format!("cn={e}");
    s.split(',').any(|part| part.trim() == cn_needle)
}

/// Verifies the installer at `path`.
#[cfg(windows)]
pub fn verify_file(path: &std::path::Path) -> SignatureCheck {
    imp::verify_file(path)
}

/// Non-Windows stub: refuses, so no unsigned file is ever accepted off Windows.
#[cfg(not(windows))]
pub fn verify_file(_path: &std::path::Path) -> SignatureCheck {
    SignatureCheck::Invalid {
        reason: "việc kiểm tra chữ ký chỉ chạy trên Windows".to_string(),
    }
}

#[cfg(windows)]
mod imp {
    use super::{subject_matches_expected, SignatureCheck};
    use std::path::Path;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HANDLE, HWND};
    use windows::Win32::Security::Cryptography::{
        CertGetNameStringW, CERT_CONTEXT, CERT_NAME_SIMPLE_DISPLAY_TYPE,
    };
    use windows::Win32::Security::WinTrust::{
        WinVerifyTrust, WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain,
        WTHelperProvDataFromStateData, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA,
        WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_NONE,
        WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Reads a certificate's simple display name (subject) as a string.
    unsafe fn cert_subject(cert: *const CERT_CONTEXT) -> String {
        // First call sizes the buffer (returns the required character count).
        let needed = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, None);
        if needed <= 1 {
            return String::new();
        }
        let mut buf = vec![0u16; needed as usize];
        let written =
            CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut buf));
        if written <= 1 {
            return String::new();
        }
        let used = (written as usize - 1).min(buf.len());
        String::from_utf16_lossy(&buf[..used])
    }

    pub fn verify_file(path: &Path) -> SignatureCheck {
        let path_w = wide(&path.display().to_string());

        let mut file_info = WINTRUST_FILE_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: PCWSTR(path_w.as_ptr()),
            hFile: HANDLE::default(),
            pgKnownSubject: std::ptr::null_mut(),
        };

        let mut wintrust = WINTRUST_DATA {
            cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_FILE,
            Anonymous: WINTRUST_DATA_0 {
                pFile: &mut file_info,
            },
            dwStateAction: WTD_STATEACTION_VERIFY,
            // No online CRL/OCSP fetch (a machine behind Deep Freeze or offline
            // must still verify a properly signed file).
            dwProvFlags: WTD_REVOCATION_CHECK_NONE,
            ..Default::default()
        };

        unsafe {
            let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
            let status = WinVerifyTrust(
                HWND::default(),
                &mut action,
                &mut wintrust as *mut _ as *mut core::ffi::c_void,
            );

            // Read the signer subject while the state data is still open.
            let mut subject = String::new();
            if status == 0 {
                let prov_data = WTHelperProvDataFromStateData(wintrust.hWVTStateData);
                if !prov_data.is_null() {
                    let signer = WTHelperGetProvSignerFromChain(prov_data, 0, false, 0);
                    if !signer.is_null() {
                        let cert = WTHelperGetProvCertFromChain(signer, 0);
                        if !cert.is_null() && !(*cert).pCert.is_null() {
                            subject = cert_subject((*cert).pCert);
                        }
                    }
                }
            }

            // Close the verification state (releases WinTrust resources).
            wintrust.dwStateAction = WTD_STATEACTION_CLOSE;
            let _ = WinVerifyTrust(
                HWND::default(),
                &mut action,
                &mut wintrust as *mut _ as *mut core::ffi::c_void,
            );

            if status != 0 {
                return SignatureCheck::Invalid {
                    reason: format!("WinVerifyTrust trả về 0x{:08X}", status as u32),
                };
            }
            if !subject_matches_expected(&subject, crate::update::EXPECTED_SIGNER_CN) {
                return SignatureCheck::WrongPublisher { subject };
            }
            SignatureCheck::Trusted { subject }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::EXPECTED_SIGNER_CN;

    #[test]
    fn real_subject_matches_expected_cn() {
        // Two forms are produced by different Windows APIs: the bare common name
        // (`CERT_NAME_SIMPLE_DISPLAY_TYPE`) and the full RDN string. Both must
        // be accepted.
        assert!(subject_matches_expected("VNG GROUP JSC", EXPECTED_SIGNER_CN));
        assert!(subject_matches_expected(
            "CN=VNG GROUP JSC, O=VNG GROUP JSC, S=Ho Chi Minh City, C=VN",
            EXPECTED_SIGNER_CN
        ));
    }

    #[test]
    fn wrong_publisher_is_rejected() {
        for bad in [
            "CN=Some Other Corp, O=Evil, C=RU",
            "CN=VNG, O=VNG, C=VN",
            "CN=Zalo Corp",
            "",
            // A longer name that merely *contains* the expected text must fail:
            // the comparison is anchored, not a substring search.
            "VNG GROUP JSC EVIL",
            "CN=VNG GROUP JSC EVIL, C=RU",
            "O=VNG GROUP JSC",
        ] {
            assert!(
                !subject_matches_expected(bad, EXPECTED_SIGNER_CN),
                "'{bad}' must not be accepted as {EXPECTED_SIGNER_CN}"
            );
        }
        // The real subject, in any RDN order, is accepted.
        assert!(subject_matches_expected(
            "O=VNG GROUP JSC, CN=VNG GROUP JSC, C=VN",
            EXPECTED_SIGNER_CN
        ));
    }

    #[test]
    fn invalid_reports_no_subject() {
        let s = SignatureCheck::Invalid {
            reason: "test".to_string(),
        };
        assert!(!s.is_trusted());
        assert!(s.subject().is_none());
        assert!(s.reason_text().contains("từ chối"));
    }

    #[test]
    fn trusted_requires_the_right_publisher() {
        let ok = SignatureCheck::Trusted {
            subject: "CN=VNG GROUP JSC".to_string(),
        };
        assert!(ok.is_trusted());
        let bad = SignatureCheck::WrongPublisher {
            subject: "CN=Other".to_string(),
        };
        assert!(!bad.is_trusted());
        assert!(bad.reason_text().contains("VNG GROUP JSC"));
    }
}
