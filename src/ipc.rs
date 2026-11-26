//! Single-instance request forwarding over a per-user named pipe.
//!
//! A Desktop shortcut (and a duplicate `--launch`) must reach the *already
//! running* manager instead of starting a second one. That hand-over uses a
//! Windows named pipe — never a network socket:
//!
//! ```text
//! \\.\pipe\ZaloRust-<sanitised user name>
//! ```
//!
//! The name is per-user (the `USERNAME` environment variable, reduced to
//! `[A-Za-z0-9_]`), so two different Windows users can each run their own
//! manager without seeing each other's requests. The name is a *namespace only*:
//! the actual security boundary is the pipe DACL described below.
//!
//! ## Security
//!
//! The pipe is created with an explicit DACL **restricted to the current user's
//! SID** (never `Everyone`). That is what makes the hand-over work when the
//! manager runs elevated (for example from an Administrator terminal) while the
//! shortcut is started by the same user's normal, non-elevated token: the SID is
//! identical, so the client is allowed to connect. Because the DACL names one
//! SID, no other user on the machine can talk to the server at all.
//!
//! ## Protocol
//!
//! One UTF-8 line, nothing else. The only accepted message is
//! `LAUNCH <account>` where `<account>` passes
//! [`crate::paths::validate_account_name`]. Every other byte is ignored, so a
//! stray writer cannot make the manager open an arbitrary path.

use std::path::PathBuf;

/// Prefix of the only accepted message.
pub const LAUNCH_PREFIX: &str = "LAUNCH ";

/// The bare "show yourself" message a second argument-less instance sends.
pub const ACTIVATE_MESSAGE: &str = "ACTIVATE";

/// Builds the canonical launch message for an account.
pub fn launch_message(account: &str) -> String {
    format!("{LAUNCH_PREFIX}{account}")
}

/// Parses one received line.
///
/// Returns `Some(name)` only for exactly `LAUNCH <validated-name>`. Empty lines,
/// lower-case prefixes, trailing junk, extra arguments, traversal attempts and
/// reserved names are all rejected with `None`.
pub fn parse_launch_message(raw: &str) -> Option<String> {
    let line = raw.trim_end_matches(['\r', '\n']);
    let rest = line.strip_prefix(LAUNCH_PREFIX)?;
    crate::paths::validate_account_name(rest).ok()?;
    Some(rest.to_string())
}

/// Builds a pipe name that is unique per Windows user.
#[cfg(windows)]
fn pipe_name() -> String {
    format!(r"\\.\pipe\ZaloRust-{}", user_token())
}

/// Non-Windows placeholder (never actually used; the module is a no-op there).
#[cfg(not(windows))]
fn pipe_name() -> String {
    String::new()
}

/// A stable, filesystem-safe identifier for the current Windows user.
///
/// Uses the account name from the environment: it is only a *namespace*, not a
/// security boundary — the boundary is the pipe DACL, which is built from the
/// real token SID.
#[cfg(windows)]
fn user_token() -> String {
    let raw = std::env::var("USERNAME").unwrap_or_else(|_| "user".to_string());
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if cleaned.is_empty() {
        "user".to_string()
    } else {
        cleaned
    }
}

/// Messages handed from the pipe server thread to the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Open the named account (already validated).
    Launch(String),
    /// A second instance connected with no arguments: raise the existing
    /// window so the user sees that the manager is already running.
    Activate,
}

/// Sends `account` to an already-running manager.
///
/// Retries for up to [`CLIENT_TIMEOUT`] because the first instance may still be
/// starting up (and therefore not yet listening). Returns `Ok(())` as soon as
/// the server acknowledges, or an error describing the last failure.
#[cfg(windows)]
pub fn send_launch(account: &str) -> Result<(), String> {
    imp::send_message(&launch_message(account))
}

/// Non-Windows stub.
#[cfg(not(windows))]
pub fn send_launch(_account: &str) -> Result<(), String> {
    Err("Chuyển tiếp yêu cầu chỉ hoạt động trên Windows.".to_string())
}

/// Asked a running instance to bring itself to the front.
#[cfg(windows)]
pub fn send_activate() -> Result<(), String> {
    imp::send_message(ACTIVATE_MESSAGE)
}

/// Non-Windows stub.
#[cfg(not(windows))]
pub fn send_activate() -> Result<(), String> {
    Err("Chuyển tiếp yêu cầu chỉ hoạt động trên Windows.".to_string())
}

/// How long a client keeps retrying, in total.
#[cfg(windows)]
const CLIENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Delay between client connection attempts.
#[cfg(windows)]
const CLIENT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(150);

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod imp {
    use super::{pipe_name, CLIENT_RETRY_DELAY, CLIENT_TIMEOUT};
    use std::io::Read;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_BROKEN_PIPE, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows::Win32::Security::{
        GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE,
        OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW,
        PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// Longest message we will read.
    const MAX_MESSAGE: usize = 512;

    /// Encodes a string as NUL-terminated UTF-16.
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    // -----------------------------------------------------------------------
    // Client
    // -----------------------------------------------------------------------

    /// Connects and writes `message`, retrying until the timeout expires.
    pub fn send_message(message: &str) -> Result<(), String> {
        let name = wide(&pipe_name());
        let deadline = std::time::Instant::now() + CLIENT_TIMEOUT;
        let mut last = String::from("không rõ");

        while std::time::Instant::now() < deadline {
            unsafe {
                // WaitNamedPipeW makes the retry loop cheap while the first
                // instance is still creating the very first pipe instance.
                let _ = WaitNamedPipeW(PCWSTR(name.as_ptr()), 250);

                let handle = CreateFileW(
                    PCWSTR(name.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                );

                match handle {
                    Ok(h) => {
                        let written = write_all(h, message.as_bytes());
                        let _ = FlushFileBuffers(h);
                        let _ = CloseHandle(h);
                        return written;
                    }
                    Err(e) => {
                        let code = e.code().0 as u32;
                        if code == ERROR_PIPE_BUSY.0 {
                            last = "máy chủ đang bận".to_string();
                        } else {
                            last = format!("{e}");
                        }
                    }
                }
            }

            std::thread::sleep(CLIENT_RETRY_DELAY);
        }

        Err(format!(
            "Không kết nối được cửa sổ Zalo-Rust đang chạy ({last})."
        ))
    }

    /// Writes the whole buffer and sends the terminating newline.
    unsafe fn write_all(handle: HANDLE, bytes: &[u8]) -> Result<(), String> {
        let mut payload = bytes.to_vec();
        payload.push(b'\n');

        let mut offset = 0usize;
        while offset < payload.len() {
            let chunk = &payload[offset..];
            let mut written: u32 = 0;
            // `WriteFile` also lives in `System::IO` in windows-rs 0.58.
            WriteFile(handle, Some(chunk), Some(&mut written), None)
                .map_err(|e| format!("Không gửi được yêu cầu: {e}"))?;
            if written == 0 {
                return Err("Không gửi được yêu cầu (0 byte).".to_string());
            }
            offset += written as usize;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Server
    // -----------------------------------------------------------------------

    /// One connected client, wrapped so it can be read with `std::io::Read`.
    struct PipeConnection(HANDLE);

    impl Drop for PipeConnection {
        fn drop(&mut self) {
            unsafe {
                let _ = FlushFileBuffers(self.0);
                let _ = DisconnectNamedPipe(self.0);
                let _ = CloseHandle(self.0);
            }
        }
    }

    impl Read for PipeConnection {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let mut got: u32 = 0;
            // `ReadFile` lives in `System::IO` in windows-rs 0.58.
            let result = unsafe { ReadFile(self.0, Some(buf), Some(&mut got), None) };
            match result {
                Ok(()) => Ok(got as usize),
                Err(e) => {
                    let code = e.code().0 as u32;
                    if code == ERROR_BROKEN_PIPE.0 {
                        Ok(0)
                    } else {
                        Err(std::io::Error::other(e.to_string()))
                    }
                }
            }
        }
    }

    /// Creates one pipe instance and waits for a client to connect.
    ///
    /// Returns `None` when the instance could not even be created (for example
    /// because the security descriptor is rejected); the caller stops serving.
    fn create_and_wait() -> Option<PipeConnection> {
        let name = wide(&pipe_name());

        unsafe {
            // A DACL granting the *current user* full access, and nothing else.
            // This is what lets a non-elevated shortcut talk to an elevated
            // manager started by the same user.
            let mut security = crate::win32::PipeSecurity::for_current_user()?;
            let sd = security.descriptor_mut();

            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: windows::Win32::Foundation::FALSE,
            };

            // NO `FILE_FLAG_FIRST_PIPE_INSTANCE` here on purpose: the flag makes
            // `CreateNamedPipeW` fail with ERROR_ACCESS_DENIED for *every*
            // instance after the first, which would break pipelining between
            // sequential requests. The single-instance mutex already guarantees
            // there is only one server.
            let handle = CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                4096,
                0,
                Some(&sa),
            );

            if handle == INVALID_HANDLE_VALUE {
                return None;
            }

            let connected = ConnectNamedPipe(handle, None);
            if let Err(e) = connected {
                // ERROR_PIPE_CONNECTED: the client won the race and is already
                // here, which is a normal success.
                if e.code().0 as u32 != windows::Win32::Foundation::ERROR_PIPE_CONNECTED.0 {
                    let _ = CloseHandle(handle);
                    return None;
                }
            }

            Some(PipeConnection(handle))
        }
    }

    /// Serves requests forever, calling `on_request` for each parsed message.
    ///
    /// Intended to run on a dedicated background thread. It blocks on
    /// `ConnectNamedPipe`, so it costs nothing while idle. Unparseable messages
    /// are dropped silently.
    pub fn serve<F>(mut on_request: F)
    where
        F: FnMut(super::Request) + Send + 'static,
    {
        loop {
            let Some(mut conn) = create_and_wait() else {
                // Could not create a pipe instance (e.g. another user's manager
                // owns the name, or the DACL was rejected). Nothing sensible
                // left to do on this thread.
                return;
            };

            let mut buf = [0u8; MAX_MESSAGE];
            let mut used = 0usize;
            loop {
                let n = match conn.read(&mut buf[used..]) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(_) => break,
                };
                used += n;
                if buf[..used].contains(&b'\n') || used == buf.len() {
                    break;
                }
            }

            if let Ok(text) = std::str::from_utf8(&buf[..used]) {
                if let Some(name) = super::parse_launch_message(text) {
                    on_request(super::Request::Launch(name));
                } else if text.trim() == super::ACTIVATE_MESSAGE {
                    on_request(super::Request::Activate);
                }
            }
            // `conn` is dropped here: flush, disconnect, close.
        }
    }

    /// Reads the current user's SID as a raw byte buffer (for building the
    /// pipe security descriptor).
    pub fn current_user_sid() -> Option<Vec<u8>> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;

            let mut size: u32 = 0;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
            if size == 0 {
                let _ = CloseHandle(token);
                return None;
            }

            let mut buf = vec![0u8; size as usize];
            let ok = GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                size,
                &mut size,
            )
            .is_ok();
            let _ = CloseHandle(token);
            if !ok {
                return None;
            }

            // `TOKEN_USER` starts with a `SID_AND_ATTRIBUTES` whose first field
            // is the SID pointer; copy the SID bytes themselves.
            let token_user = &*(buf.as_ptr() as *const TOKEN_USER);
            let sid = token_user.User.Sid;
            if sid.is_invalid() {
                return None;
            }
            let sid_len = windows::Win32::Security::GetLengthSid(sid) as usize;
            let mut out = vec![0u8; sid_len];
            std::ptr::copy_nonoverlapping(sid.0 as *const u8, out.as_mut_ptr(), sid_len);
            Some(out)
        }
    }

    /// Marker so the `OwnedHandle` import is meaningful for callers that want a
    /// std handle view of a pipe (used by tests).
    #[allow(dead_code)]
    pub fn to_owned(handle: HANDLE) -> OwnedHandle {
        unsafe { OwnedHandle::from_raw_handle(handle.0) }
    }

    /// `true` when the error is a normal "nothing connected" outcome.
    #[allow(dead_code)]
    pub fn is_benign_pipe_error(code: u32) -> bool {
        code == ERROR_PIPE_BUSY.0 || code == ERROR_BROKEN_PIPE.0
    }
}

/// Reads the current user's SID bytes from the process token.
///
/// Used to build the per-user pipe DACL in [`crate::win32::PipeSecurity`]. The
/// pipe name itself only needs a human-readable namespace; the *security*
/// boundary is this SID.
#[cfg(windows)]
pub fn current_user_sid() -> Option<Vec<u8>> {
    imp::current_user_sid()
}

/// Non-Windows stub.
#[cfg(not(windows))]
pub fn current_user_sid() -> Option<Vec<u8>> {
    None
}

// ---------------------------------------------------------------------------
// Platform-neutral surface used by `main.rs` and the UI
// ---------------------------------------------------------------------------

/// Starts the pipe server on a background thread.
///
/// Every parsed request is pushed to `tx`. `wake` is called first so the UI
/// thread repaints immediately instead of waiting for its next scheduled frame.
#[cfg(windows)]
pub fn spawn_server<F>(tx: std::sync::mpsc::Sender<Request>, wake: F) -> std::io::Result<()>
where
    F: Fn() + Send + 'static,
{
    std::thread::Builder::new()
        .name("zalo-rust-ipc".to_string())
        .spawn(move || {
            imp::serve(move |req| {
                if tx.send(req).is_ok() {
                    wake();
                }
            });
        })
        .map(|_| ())
}

/// Non-Windows stub: there is no pipe to serve.
#[cfg(not(windows))]
pub fn spawn_server<F>(_tx: std::sync::mpsc::Sender<Request>, _wake: F) -> std::io::Result<()>
where
    F: Fn() + Send + 'static,
{
    Ok(())
}

/// `true` when a Zalo-Rust instance is listening on the pipe right now.
///
/// Diagnostics helper: an end-to-end scenario uses it to wait for the first
/// instance to become reachable before forwarding.
#[cfg(windows)]
#[allow(dead_code)]
pub fn has_running_server() -> bool {
    imp::send_message(ACTIVATE_MESSAGE).is_ok()
}

/// Non-Windows stub.
#[cfg(not(windows))]
#[allow(dead_code)]
pub fn has_running_server() -> bool {
    false
}

/// Consumes every pending request. Never blocks.
pub fn drain(rx: &std::sync::mpsc::Receiver<Request>) -> Vec<Request> {
    let mut out = Vec::new();
    while let Ok(req) = rx.try_recv() {
        out.push(req);
    }
    out
}

/// The path form of the pipe name, for display in diagnostics.
#[allow(dead_code)]
pub fn pipe_path() -> PathBuf {
    PathBuf::from(pipe_name())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_a_well_formed_launch_message() {
        assert_eq!(
            parse_launch_message("LAUNCH acc_work"),
            Some("acc_work".to_string())
        );
        assert_eq!(
            parse_launch_message("LAUNCH acc-1\n"),
            Some("acc-1".to_string())
        );
        assert_eq!(
            parse_launch_message("LAUNCH acc-1\r\n"),
            Some("acc-1".to_string())
        );
    }

    #[test]
    fn rejects_everything_else() {
        for bad in [
            "",
            "\n",
            "LAUNCH",
            "LAUNCH ",
            "launch acc1",
            "Launch acc1",
            "ACTIVATE",
            "LAUNCH  acc1",
            " LAUNCH acc1",
            "LAUNCH acc1 extra",
            r"LAUNCH ..\evil",
            "LAUNCH ../evil",
            "LAUNCH con",
            "LAUNCH acc1; rm -rf",
            "LAUNCH ünïcode",
            "launch",
        ] {
            assert_eq!(parse_launch_message(bad), None, "{bad:?} must be rejected");
        }
    }

    #[test]
    fn message_round_trips() {
        let msg = launch_message("acc_work");
        assert_eq!(msg, "LAUNCH acc_work");
        assert_eq!(parse_launch_message(&msg), Some("acc_work".to_string()));
    }

    #[test]
    fn a_very_long_name_is_rejected() {
        let long = "a".repeat(41);
        assert_eq!(parse_launch_message(&launch_message(&long)), None);
    }

    #[test]
    fn drain_never_blocks() {
        let (tx, rx) = std::sync::mpsc::channel();
        assert!(drain(&rx).is_empty());
        tx.send(Request::Launch("acc1".into())).unwrap();
        tx.send(Request::Activate).unwrap();
        assert_eq!(
            drain(&rx),
            vec![Request::Launch("acc1".into()), Request::Activate]
        );
        assert!(drain(&rx).is_empty());
    }
}
