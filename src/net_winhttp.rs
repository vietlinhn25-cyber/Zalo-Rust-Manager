//! HTTP client for the update pipeline.
//!
//! ## Why WinHTTP, not a bundled TLS stack
//!
//! Requirement: no C/C++ dependencies. The widely used pure-Rust stacks
//! (`ureq`/`rustls`) pull in `ring`, which is C/asm, and they ignore the Windows
//! certificate store and the system proxy. **WinHTTP** is already part of
//! Windows, uses the system proxy (auto-detected) and the Windows certificate
//! store, and needs no extra crate beyond the `windows` bindings the project
//! already depends on. So WinHTTP is the primary transport.
//!
//! A `curl.exe`-based fallback exists only for the unlikely case that WinHTTP
//! cannot be initialised; it is never the default.
//!
//! ## Redirect handling
//!
//! * [`head_location`] sends a `HEAD` with redirects **disabled** and returns the
//!   raw `Location:` header. The version check parses the file name out of it —
//!   the cheapest reliable way to learn the latest version (no ~240 MB body).
//! * [`download_to_file`] follows redirects (WinHTTP's own policy), streams the
//!   body to disk, and validates every redirect host against the allow-list.
//!
//! TLS validation is always ON: nothing here ever disables certificate checks.

use std::path::Path;

use crate::update::{host_allowed, url_host};

/// What a `HEAD` returned.
#[derive(Debug, Clone)]
pub struct HeadResult {
    /// The final URL the request would redirect to (`Location`), if any.
    pub location: Option<String>,
    /// HTTP status code of the first response.
    pub status: u32,
}

/// Errors from the HTTP layer, all with a user-facing Vietnamese reason.
#[derive(Debug)]
pub enum HttpError {
    /// Network unreachable / DNS failure / offline.
    Network(String),
    /// The server answered with an unexpected status.
    Status(u32),
    /// A redirect pointed at a host that is not in the allow-list.
    HostNotAllowed(String),
    /// Anything else (a WinHTTP API failure).
    Other(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Network(m) => write!(
                f,
                "Không kết nối được tới máy chủ Zalo ({m}). Kiểm tra mạng rồi thử lại."
            ),
            HttpError::Status(s) => write!(f, "Máy chủ Zalo trả về mã lỗi {s}."),
            HttpError::HostNotAllowed(h) => {
                write!(f, "Máy chủ '{h}' không nằm trong danh sách chính thức.")
            }
            HttpError::Other(m) => write!(f, "Lỗi mạng: {m}"),
        }
    }
}

impl std::error::Error for HttpError {}

/// Callback invoked with `(bytes_done_delta)`; returns `false` to cancel.
pub type ProgressFn<'a> = &'a dyn Fn(u64) -> bool;

impl HeadResult {
    /// The version parsed out of a `Location` like
    /// `.../ZaloSetup-x64-26.11.20.exe`, if the file name is the x64 build.
    pub fn version(&self) -> Option<String> {
        self.location
            .as_deref()
            .and_then(crate::update::parse_x64_version)
    }
}

/// Sends a `HEAD` request with redirects **disabled** and returns the location.
///
/// The caller parses the file name out of the `Location`.
#[cfg(windows)]
pub fn head_location(url: &str) -> Result<HeadResult, HttpError> {
    use crate::net_winhttp::winhttp_impl;

    if let Some(host) = url_host(url) {
        if !host_allowed(host) {
            return Err(HttpError::HostNotAllowed(host.to_string()));
        }
    }
    winhttp_impl::head_location(url)
}

/// Streams `url` to `dest`, following redirects (each allow-listed), reporting
/// progress and honouring cancellation. Returns the number of bytes written.
#[cfg(windows)]
pub fn download_to_file(
    url: &str,
    dest: &Path,
    progress: ProgressFn<'_>,
) -> Result<u64, HttpError> {
    if let Some(host) = url_host(url) {
        if !host_allowed(host) {
            return Err(HttpError::HostNotAllowed(host.to_string()));
        }
    }
    winhttp_impl::download_to_file(url, dest, progress)
}

// ---------------------------------------------------------------------------
// Non-Windows stubs so `cargo check`/`cargo test` still build off Windows.
// ---------------------------------------------------------------------------

/// Non-Windows stub: the updater is Windows-only, so this reports a network
/// error rather than pretending to work.
#[cfg(not(windows))]
pub fn head_location(_url: &str) -> Result<HeadResult, HttpError> {
    Err(HttpError::Network(
        "tính năng cập nhật chỉ chạy trên Windows".into(),
    ))
}

/// Non-Windows stub.
#[cfg(not(windows))]
pub fn download_to_file(
    _url: &str,
    _dest: &Path,
    _progress: ProgressFn<'_>,
) -> Result<u64, HttpError> {
    Err(HttpError::Network(
        "tính năng cập nhật chỉ chạy trên Windows".into(),
    ))
}

// ---------------------------------------------------------------------------
// The real WinHTTP implementation.
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub mod winhttp_impl {
    use super::{HeadResult, HttpError, ProgressFn};
    use crate::update::host_allowed;
    use std::io::Write;
    use std::path::Path;
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::*;

    /// Converts a Rust string to a NUL-terminated UTF-16 buffer.
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Splits `https://host/path?query` into `(host, path_and_query)`.
    fn split_url(url: &str) -> Option<(String, String)> {
        let rest = url.strip_prefix("https://")?;
        let (host, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let host = host.split(':').next().unwrap_or(host);
        if host.is_empty() {
            return None;
        }
        Some((host.to_string(), path.to_string()))
    }

    /// Opens a session with automatic proxy detection.
    unsafe fn open_session() -> Result<*mut core::ffi::c_void, HttpError> {
        let agent = wide("Zalo-Rust/1.0");
        // AUTOMATIC_PROXY = use the Windows proxy settings (Win8.1+). Falls back
        // to DEFAULT_PROXY on older systems where it is unsupported.
        let h = WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR(std::ptr::null()),
            PCWSTR(std::ptr::null()),
            0,
        );
        if !h.is_null() {
            return Ok(h);
        }
        let agent = wide("Zalo-Rust/1.0");
        let h = WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR(std::ptr::null()),
            PCWSTR(std::ptr::null()),
            0,
        );
        if h.is_null() {
            Err(HttpError::Other(
                "không khởi tạo được WinHTTP".to_string(),
            ))
        } else {
            Ok(h)
        }
    }

    /// Disables automatic redirect following on a request handle.
    ///
    /// `WINHTTP_DISABLE_REDIRECTS` is a *feature* bit, not an open-request flag:
    /// passing it through `WinHttpOpenRequest`'s `dwFlags` makes the call fail
    /// (it returns null and the link reports error 87). It must instead be set
    /// with `WinHttpSetOption(WINHTTP_OPTION_DISABLE_FEATURE, ...)`.
    unsafe fn disable_redirects(request: *mut core::ffi::c_void) -> Result<(), HttpError> {
        let flag: u32 = WINHTTP_DISABLE_REDIRECTS;
        WinHttpSetOption(
            Some(request as *const core::ffi::c_void),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&flag.to_ne_bytes()),
        )
        .map_err(|e| HttpError::Other(format!("không tắt được chuyển hướng: {e}")))
    }

    /// Reads a numeric header (status code) or a string header from a request.
    unsafe fn query_string_header(
        request: *mut core::ffi::c_void,
        header: u32,
    ) -> Option<String> {
        let mut len: u32 = 0;
        // First call sizes the buffer; a failure with a length still tells us.
        let _ = WinHttpQueryHeaders(
            request,
            header,
            PCWSTR(std::ptr::null()),
            None,
            &mut len,
            std::ptr::null_mut(),
        );
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; (len as usize / 2) + 1];
        let mut len2 = (buf.len() * 2) as u32;
        WinHttpQueryHeaders(
            request,
            header,
            PCWSTR(std::ptr::null()),
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            &mut len2,
            std::ptr::null_mut(),
        )
        .ok()?;
        let used = (len2 as usize / 2).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..used]))
    }

    /// Reads the numeric status code.
    unsafe fn query_status(request: *mut core::ffi::c_void) -> u32 {
        let mut status: u32 = 0;
        let mut len = std::mem::size_of::<u32>() as u32;
        let ok = WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR(std::ptr::null()),
            Some(&mut status as *mut u32 as *mut core::ffi::c_void),
            &mut len,
            std::ptr::null_mut(),
        );
        if ok.is_ok() {
            status
        } else {
            0
        }
    }

    /// `HEAD` with redirects disabled: returns the `Location` header.
    pub fn head_location(url: &str) -> Result<HeadResult, HttpError> {
        let (host, path) = split_url(url)
            .ok_or_else(|| HttpError::Other("URL không hợp lệ".to_string()))?;
        unsafe {
            let session = open_session()?;
            let close_session = SessionGuard(session);

            let host_w = wide(&host);
            let connect = WinHttpConnect(
                close_session.0,
                PCWSTR(host_w.as_ptr()),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            );
            if connect.is_null() {
                return Err(HttpError::Network(format!("không kết nối được {host}")));
            }
            let _cg = HandleGuard(connect);

            // No AUTOREDIRECT: we want to read the first 302's Location.
            let verb = wide("HEAD");
            let object = wide(&path);
            let request = WinHttpOpenRequest(
                connect,
                PCWSTR(verb.as_ptr()),
                PCWSTR(object.as_ptr()),
                PCWSTR(std::ptr::null()),
                PCWSTR(std::ptr::null()),
                std::ptr::null(),
                // TLS on. Redirects are disabled separately with
                // `WinHttpSetOption` below (the feature bit is not a valid
                // open-request flag).
                WINHTTP_FLAG_SECURE,
            );
            if request.is_null() {
                return Err(HttpError::Other("không tạo được yêu cầu HTTP".to_string()));
            }
            let _rg = HandleGuard(request);
            // We need the raw first response: its `Location` carries the version.
            disable_redirects(request)?;

            WinHttpSendRequest(
                request,
                None,
                None,
                0,
                0,
                0,
            )
            .map_err(|e| HttpError::Network(format!("gửi yêu cầu thất bại: {e}")))?;
            WinHttpReceiveResponse(request, std::ptr::null_mut())
                .map_err(|e| HttpError::Network(format!("không nhận được phản hồi: {e}")))?;

            let status = query_status(request);
            let location = query_string_header(request, WINHTTP_QUERY_LOCATION);
            Ok(HeadResult { location, status })
        }
    }

    /// Streams the body to `dest`, following redirects **manually** so every
    /// hop's host can be checked against the official allow-list.
    ///
    /// WinHTTP's built-in redirect policy would hide the intermediate hosts, so
    /// redirects are disabled and the `Location` of each `3xx` is resolved by
    /// hand. A redirect to any host outside [`crate::update::ALLOWED_HOSTS`]
    /// aborts the download before a single body byte is written.
    pub fn download_to_file(
        url: &str,
        dest: &Path,
        progress: ProgressFn<'_>,
    ) -> Result<u64, HttpError> {
        /// Maximum redirect hops before giving up (a loop guard).
        const MAX_HOPS: usize = 6;

        // Resolve redirects to the final URL, checking each host.
        let mut current = url.to_string();
        let mut final_url = None;
        for _ in 0..MAX_HOPS {
            let (host, _) =
                split_url(&current).ok_or_else(|| HttpError::Other("URL không hợp lệ".to_string()))?;
            if !host_allowed(&host) {
                return Err(HttpError::HostNotAllowed(host));
            }
            match head_location(&current)? {
                HeadResult {
                    status,
                    location: Some(loc),
                } if (300..400).contains(&status) => {
                    // A relative `Location` is resolved against the current URL.
                    let next = if loc.starts_with("https://") {
                        loc
                    } else {
                        let base = current
                            .rsplit_once('/')
                            .map(|(b, _)| b)
                            .unwrap_or(current.as_str());
                        format!("{base}/{loc}")
                    };
                    let (h, _) = split_url(&next).ok_or_else(|| {
                        HttpError::Other("địa chỉ chuyển hướng không hợp lệ".to_string())
                    })?;
                    if !host_allowed(&h) {
                        return Err(HttpError::HostNotAllowed(h));
                    }
                    current = next;
                }
                _ => {
                    final_url = Some(current.clone());
                    break;
                }
            }
        }
        let url = final_url
            .ok_or_else(|| HttpError::Other("quá nhiều lần chuyển hướng".to_string()))?;
        let (host, path) =
            split_url(&url).ok_or_else(|| HttpError::Other("URL không hợp lệ".to_string()))?;

        unsafe {
            let session = open_session()?;
            let _sg = SessionGuard(session);

            let host_w = wide(&host);
            let connect = WinHttpConnect(
                session,
                PCWSTR(host_w.as_ptr()),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            );
            if connect.is_null() {
                return Err(HttpError::Network(format!("không kết nối được {host}")));
            }
            let _cg = HandleGuard(connect);

            let verb = wide("GET");
            let object = wide(&path);
            let request = WinHttpOpenRequest(
                connect,
                PCWSTR(verb.as_ptr()),
                PCWSTR(object.as_ptr()),
                PCWSTR(std::ptr::null()),
                PCWSTR(std::ptr::null()),
                std::ptr::null(),
                // Redirects are already resolved above; TLS stays on.
                WINHTTP_FLAG_SECURE,
            );
            if request.is_null() {
                return Err(HttpError::Other("không tạo được yêu cầu HTTP".to_string()));
            }
            let _rg = HandleGuard(request);
            // A redirect here would mean the manual resolver missed a hop; fail
            // instead of silently following it.
            disable_redirects(request)?;

            WinHttpSendRequest(request, None, None, 0, 0, 0)
                .map_err(|e| HttpError::Network(format!("gửi yêu cầu thất bại: {e}")))?;
            WinHttpReceiveResponse(request, std::ptr::null_mut())
                .map_err(|e| HttpError::Network(format!("không nhận được phản hồi: {e}")))?;

            let status = query_status(request);
            // The final hop must be a success; anything else is a real error.
            if !(200..300).contains(&status) {
                return Err(HttpError::Status(status));
            }

            let mut file = std::fs::File::create(dest)
                .map_err(|e| HttpError::Other(format!("không tạo được tệp tải: {e}")))?;
            let mut buf = vec![0u8; 128 * 1024];
            let mut total: u64 = 0;
            loop {
                let mut available: u32 = 0;
                WinHttpQueryDataAvailable(request, &mut available)
                    .map_err(|e| HttpError::Other(format!("lỗi đọc dữ liệu: {e}")))?;
                if available == 0 {
                    break;
                }
                let to_read = available.min(buf.len() as u32);
                let mut read: u32 = 0;
                WinHttpReadData(
                    request,
                    buf.as_mut_ptr() as *mut core::ffi::c_void,
                    to_read,
                    &mut read,
                )
                .map_err(|e| HttpError::Other(format!("lỗi đọc dữ liệu: {e}")))?;
                if read == 0 {
                    break;
                }
                file.write_all(&buf[..read as usize])
                    .map_err(|e| HttpError::Other(format!("lỗi ghi tệp: {e}")))?;
                total += read as u64;
                // The callback returns false to cancel.
                if !progress(read as u64) {
                    return Err(HttpError::Other("cancelled".to_string()));
                }
            }
            let _ = file.flush();
            Ok(total)
        }
    }

    /// Closes a WinHTTP handle on drop.
    struct HandleGuard(*mut core::ffi::c_void);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }

    /// Closes a WinHTTP session on drop.
    struct SessionGuard(*mut core::ffi::c_void);
    impl Drop for SessionGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_result_parses_x64_version_from_location() {
        let r = HeadResult {
            location: Some(
                "https://res-download-pc.zadn.vn/win/ZaloSetup-x64-26.11.20.exe".to_string(),
            ),
            status: 302,
        };
        assert_eq!(r.version().as_deref(), Some("26.11.20"));

        // The legacy x86 build must not be accepted.
        let x86 = HeadResult {
            location: Some("https://res-download-pc.zadn.vn/win/ZaloSetup-26.11.12.exe".to_string()),
            status: 302,
        };
        assert_eq!(x86.version(), None);
    }

    #[test]
    fn non_windows_stub_never_pretends_to_work() {
        #[cfg(not(windows))]
        {
            assert!(head_location("https://zalo.me/download/zalo-pc").is_err());
        }
    }
}
