//! Command-line parsing for shortcut and autostart launches.
//!
//! Zalo-Rust is normally started by double-clicking its icon, but a Desktop
//! shortcut created by the app (and the Windows `Run` autostart entry) start it
//! with arguments:
//!
//! ```text
//! zalo-manager.exe --launch <account>
//! zalo-manager.exe --autostart [--minimized]
//! ```
//!
//! This module is deliberately **pure**: it only inspects strings. It never
//! touches the filesystem, the registry, or a window, so it is fully unit
//! testable and can never create a folder for a bad argument.
//!
//! SAFETY: an unknown flag, a missing value, or an account name that fails
//! [`crate::paths::validate_account_name`] produces an error. No argument is
//! ever used to build a path before it has been validated.

use crate::paths;

/// What the command line asked the manager to do at startup.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cli {
    /// `--launch <account>`: open exactly this (already validated) account.
    pub launch: Option<String>,
    /// `--autostart`: open every account flagged `autostart = true`.
    pub autostart: bool,
    /// `--minimized`: start the manager window minimized. Only meaningful
    /// together with `--autostart`.
    pub minimized: bool,
}

impl Cli {
    /// `true` when no argument was given: the normal interactive start.
    ///
    /// Used by tests to pin "an empty command line means no forwarding at all".
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.launch.is_none() && !self.autostart
    }
}

/// Parses the arguments *after* the executable name.
///
/// Errors are end-user messages in Vietnamese, ready to be shown in a toast or
/// a message box.
pub fn parse<I, S>(args: I) -> Result<Cli, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();

    let mut cli = Cli::default();
    let mut i = 0usize;

    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--launch" => {
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| "Thiếu tên tài khoản sau --launch.".to_string())?;
                // Whatever we were handed must pass the very same whitelist the
                // UI uses, so `..\x`, `a/b`, `con` or anything non-ASCII is
                // refused before it can reach the filesystem.
                if let Err(e) = paths::validate_account_name(value) {
                    return Err(format!("Tên tài khoản không hợp lệ: {e}"));
                }
                cli.launch = Some(value.clone());
                i += 2;
            }
            "--autostart" => {
                cli.autostart = true;
                i += 1;
            }
            "--minimized" => {
                cli.minimized = true;
                i += 1;
            }
            other => {
                return Err(format!("Tham số không được hỗ trợ: {other}"));
            }
        }
    }

    // `--minimized` on its own does nothing: the manager window is only ever
    // auto-minimized by the autostart flow.
    if cli.minimized && !cli.autostart {
        cli.minimized = false;
    }

    Ok(cli)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_arguments_mean_a_normal_start() {
        let cli = parse(Vec::<String>::new()).unwrap();
        assert!(cli.is_empty());
        assert!(!cli.autostart);
        assert!(!cli.minimized);
    }

    #[test]
    fn launch_accepts_a_valid_account_name() {
        let cli = parse(["--launch", "acc_work-1"]).unwrap();
        assert_eq!(cli.launch.as_deref(), Some("acc_work-1"));
        assert!(!cli.is_empty());
    }

    #[test]
    fn launch_requires_a_value() {
        let err = parse(["--launch"]).unwrap_err();
        assert!(err.contains("--launch"), "unexpected message: {err}");
    }

    #[test]
    fn launch_rejects_traversal_names() {
        for bad in [
            r"..\x",
            "../x",
            "a/b",
            "..",
            "con",
            "NUL",
            "ünïcode",
            "",
            " ",
        ] {
            assert!(
                parse(["--launch", bad]).is_err(),
                "--launch {bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn unknown_flags_are_rejected() {
        for bad in ["--force", "-launch", "--Launch", "launch", "--"] {
            let err = parse([bad]).unwrap_err();
            assert!(err.contains(bad), "message should quote {bad:?}: {err}");
        }
    }

    #[test]
    fn autostart_parses_with_and_without_minimized() {
        let cli = parse(["--autostart"]).unwrap();
        assert!(cli.autostart);
        assert!(!cli.minimized);
        assert!(cli.launch.is_none());

        let cli = parse(["--autostart", "--minimized"]).unwrap();
        assert!(cli.autostart);
        assert!(cli.minimized);
    }

    #[test]
    fn minimized_alone_is_ignored() {
        let cli = parse(["--minimized"]).unwrap();
        assert!(cli.is_empty(), "a bare --minimized must not start a launch");
        assert!(!cli.minimized);
    }

    #[test]
    fn autostart_and_launch_can_coexist() {
        let cli = parse(["--launch", "acc1", "--autostart", "--minimized"]).unwrap();
        assert_eq!(cli.launch.as_deref(), Some("acc1"));
        assert!(cli.autostart);
        assert!(cli.minimized);
    }

    #[test]
    fn argument_order_does_not_matter() {
        let a = parse(["--launch", "acc1", "--minimized", "--autostart"]).unwrap();
        let b = parse(["--autostart", "--minimized", "--launch", "acc1"]).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn a_bad_value_after_a_good_flag_still_fails() {
        assert!(parse(["--autostart", "--launch", "..\\evil"]).is_err());
    }
}
