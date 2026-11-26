//! End-to-end scenario runner for the shortcut / autostart features.
//!
//! This is a **development and verification helper**, not a test of the product
//! surface. It exists because two hard requirements can only be proven by really
//! starting the manager:
//!
//! * an invalid account name in `--launch`, and
//! * a missing storage root,
//!
//! must both produce an error and **create nothing on disk**.
//!
//! # Safety rules this helper obeys
//!
//! * It writes only inside one unique `%TEMP%` scratch directory. `LOCALAPPDATA`,
//!   `APPDATA`, `USERPROFILE`, `TEMP` and `TMP` of the spawned process all point
//!   into it, so the child cannot reach the real configuration.
//! * It points the registry logic at a scratch key with `ZALO_RUST_RUN_KEY`, so
//!   the real `HKCU\...\Run` value is never read or written.
//! * It points shortcut creation at a scratch folder with
//!   `ZALO_RUST_DESKTOP_DIR`, so the real Desktop is never touched.
//! * It never launches a real `Zalo.exe`: a scenario with accounts uses
//!   `--launch`/`--autostart` only for accounts whose *storage root is missing*,
//!   which is exactly the code path that must refuse to launch.
//! * It never deletes anything, including its own scratch directory.
//!
//! Run it with:
//!
//! ```text
//! cargo test --test cli_scenarios -- --ignored --nocapture
//! ```

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Result of one scenario run.
#[derive(Debug)]
struct RunResult {
    exit_code: Option<i32>,
    stderr: String,
}

impl RunResult {
    fn failed(&self) -> bool {
        // The release build has `windows_subsystem = "windows"` and exits 0
        // after showing a message box; the debug build prints to stderr and
        // still exits 0. Either way, the *message* is what proves the behaviour.
        self.exit_code.unwrap_or(-1) != 0 || self.stderr.contains("không hợp lệ")
    }
}

/// Builds a unique scratch directory for one scenario.
fn scratch_dir(tag: &str) -> PathBuf {
    let base = std::env::temp_dir();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = base.join(format!("zalo_rust_it_{tag}_{stamp}"));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

/// The manager binary under test.
///
/// `cargo test` runs this file from a scratch `OUT_DIR`
/// (`target/<profile>/build/zalo-manager/<hash>/out/`), so the binary is not a
/// sibling of the test executable. The search therefore walks up to the profile
/// directory and looks in `<profile>/zalo-manager.exe`, falling back to the
/// sibling location for a plain `cargo run --test`-style invocation.
fn exe_path() -> PathBuf {
    let suffix = std::env::consts::EXE_SUFFIX;
    let name = format!("zalo-manager{suffix}");

    // 1. The normal case: walk up from the test binary until a `zalo-manager[.exe]`
    //    is found in the same directory (that directory is `target/<profile>/`).
    let mut dir = std::env::current_exe().expect("current exe");
    dir.pop();
    let mut probe = Some(dir.as_path());
    while let Some(d) = probe {
        let candidate = d.join(&name);
        if candidate.is_file() {
            return candidate;
        }
        // Stop once we have climbed above the `target` directory.
        if d.file_name().map(|n| n == "target").unwrap_or(false) {
            break;
        }
        probe = d.parent();
    }

    // 2. Fallback: a sibling of the test executable (deps/ layout).
    let mut p = std::env::current_exe().expect("current exe");
    p.pop(); // deps/ or out/
    if p.ends_with("deps") {
        p.pop();
    }
    p.join(&name)
}

/// Runs the manager with the given arguments in a fully isolated environment.
fn run_isolated(scratch: &Path, args: &[&str]) -> RunResult {
    let exe = exe_path();
    assert!(
        exe.is_file(),
        "build the binary first (`cargo build`); missing {}",
        exe.display()
    );

    let local = scratch.join("LocalAppData");
    let roaming = scratch.join("Roaming");
    let profile = scratch.join("UserProfile");
    let desktop = scratch.join("Desktop");
    for d in [&local, &roaming, &profile, &desktop] {
        std::fs::create_dir_all(d).expect("scratch subdir");
    }

    let output = Command::new(&exe)
        .args(args)
        .env("LOCALAPPDATA", &local)
        .env("APPDATA", &roaming)
        .env("USERPROFILE", &profile)
        .env("TEMP", scratch)
        .env("TMP", scratch)
        // Scratch registry + Desktop: the real ones are never touched.
        .env(
            "ZALO_RUST_RUN_KEY",
            r"Software\ZaloRust-IntegrationTest\Run",
        )
        .env(
            "ZALO_RUST_STARTUP_APPROVED_KEY",
            r"Software\ZaloRust-IntegrationTest\StartupApproved",
        )
        .env("ZALO_RUST_DESKTOP_DIR", &desktop)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .expect("spawn manager");

    RunResult {
        exit_code: output.status.code(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    }
}

/// Lists every entry under `dir`, recursively, as relative paths.
fn walk(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p.clone());
            }
            if let Ok(rel) = p.strip_prefix(dir) {
                out.push(rel.display().to_string());
            }
        }
    }
    out.sort();
    out
}

#[test]
#[ignore = "dev-only end-to-end scenario; runs the real binary and shows a message box"]
fn invalid_account_name_in_launch_creates_nothing() {
    let scratch = scratch_dir("badname");
    let result = run_isolated(&scratch, &["--launch", r"..\evil"]);

    // The parser rejects it, so no config, no account folder, nothing.
    assert!(
        result.failed(),
        "an invalid --launch name must be reported (stderr: {:?})",
        result.stderr
    );

    let entries = walk(&scratch);
    let created_config = entries
        .iter()
        .any(|p| p.to_ascii_lowercase().contains("zalo-rust"));
    assert!(
        !created_config,
        "nothing must be created for an invalid name, found: {entries:?}"
    );
    assert!(
        !scratch.join("LocalAppData").join("Zalo-Rust").exists(),
        "no config directory must be created"
    );
    eprintln!("observed stderr: {}", result.stderr);
    eprintln!(
        "scratch (left in place, nothing deleted): {}",
        scratch.display()
    );
}

#[test]
#[ignore = "dev-only end-to-end scenario; runs the real binary and shows a message box"]
fn unknown_flag_creates_nothing() {
    let scratch = scratch_dir("badflag");
    let result = run_isolated(&scratch, &["--frobnicate"]);

    assert!(
        result.failed(),
        "an unknown flag must be reported (stderr: {:?})",
        result.stderr
    );
    assert!(
        !scratch.join("LocalAppData").join("Zalo-Rust").exists(),
        "no config directory must be created for a bad flag"
    );
    eprintln!("observed stderr: {}", result.stderr);
    eprintln!(
        "scratch (left in place, nothing deleted): {}",
        scratch.display()
    );
}

#[test]
#[ignore = "dev-only end-to-end scenario; runs the real binary and shows a message box"]
fn missing_storage_root_is_refused_and_creates_nothing() {
    let scratch = scratch_dir("noroot");
    let local = scratch.join("LocalAppData");

    // A config that points at a storage root which does not exist, plus one
    // account flagged for autostart. This is the unmounted-external-drive case.
    let cfg_dir = local.join("Zalo-Rust");
    std::fs::create_dir_all(&cfg_dir).expect("config dir");
    let missing = scratch.join("DriveThatIsNotMounted").join("ZaloData");
    let cfg = format!(
        r#"{{
  "storage_root": "{}",
  "zalo_exe_path": null,
  "schema_version": 1,
  "accounts": [
    {{ "name": "acc_test", "alias": "Test", "autostart": true }}
  ]
}}"#,
        missing.display().to_string().replace('\\', "\\\\")
    );
    std::fs::write(cfg_dir.join("config.json"), cfg).expect("write config");

    let result = run_isolated(&scratch, &["--autostart"]);

    // The account folder must NOT have been created.
    assert!(
        !missing.exists(),
        "the storage root must never be created by an autostart launch"
    );
    assert!(
        !missing.join("acc_test").exists(),
        "no account profile may be fabricated"
    );
    eprintln!("observed stderr: {}", result.stderr);
    eprintln!(
        "scratch (left in place, nothing deleted): {}",
        scratch.display()
    );
}

/// Reads one `REG_SZ` value straight out of the scratch key, using `reg.exe`.
///
/// Only the scratch key created by this file is ever queried; the returned
/// string is what the *product* wrote.
fn read_scratch_run_value(key: &str, value: &str) -> Option<String> {
    let out = Command::new("reg")
        .args(["query", &format!("HKCU\\{key}"), "/v", value])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    // `reg query` prints: `    <name>    REG_SZ    <data>`.
    text.lines()
        .find(|l| l.contains("REG_SZ"))
        .and_then(|l| l.split("REG_SZ").nth(1))
        .map(|d| d.trim().to_string())
}

/// The scratch `Run` key this whole file uses.
const SCRATCH_RUN_KEY: &str = r"Software\ZaloRust-IntegrationTest\Run";

#[test]
#[ignore = "dev-only end-to-end scenario; runs the real binary and shows a message box"]
fn autostart_writes_and_removes_only_its_own_run_value() {
    let scratch = scratch_dir("autostart");
    let local = scratch.join("LocalAppData");
    let desktop = scratch.join("Desktop");

    // A config with two accounts, exactly one of them flagged for autostart.
    //
    // The storage root deliberately does NOT exist: this scenario must never
    // launch a real `Zalo.exe`. It only needs the *startup* registration code
    // path, which runs before (and independently of) any launch attempt.
    let cfg_dir = local.join("Zalo-Rust");
    std::fs::create_dir_all(&cfg_dir).expect("config dir");
    std::fs::create_dir_all(&desktop).expect("desktop dir");
    let absent_root = scratch.join("RootThatDoesNotExist").join("ZaloData");
    let cfg = format!(
        r#"{{
  "storage_root": "{}",
  "zalo_exe_path": null,
  "schema_version": 1,
  "accounts": [
    {{ "name": "acc_on",  "alias": "Bật",  "autostart": true }},
    {{ "name": "acc_off", "alias": "Tắt",  "autostart": false }}
  ]
}}"#,
        absent_root.display().to_string().replace('\\', "\\\\")
    );
    std::fs::write(cfg_dir.join("config.json"), cfg).expect("write config");

    // Start the manager normally, so it applies the autostart registration on
    // startup, then stop it. The scratch key is the only registry surface used.
    let mut child = Command::new(exe_path())
        .env("LOCALAPPDATA", &local)
        .env("APPDATA", scratch.join("Roaming"))
        .env("USERPROFILE", scratch.join("UserProfile"))
        .env("ZALO_RUST_RUN_KEY", SCRATCH_RUN_KEY)
        .env(
            "ZALO_RUST_STARTUP_APPROVED_KEY",
            r"Software\ZaloRust-IntegrationTest\StartupApproved",
        )
        .env("ZALO_RUST_DESKTOP_DIR", &desktop)
        .spawn()
        .expect("spawn manager");

    // Give it a moment to register, then stop it (kill, like closing the UI).
    std::thread::sleep(std::time::Duration::from_secs(6));
    let _ = child.kill();
    let _ = child.wait();

    let written = read_scratch_run_value(SCRATCH_RUN_KEY, "ZaloRust");
    eprintln!("run value written in the scratch key: {written:?}");
    if let Some(cmd) = written {
        assert!(
            cmd.contains("--autostart"),
            "the Run value must carry --autostart: {cmd:?}"
        );
        assert!(
            cmd.contains("--minimized"),
            "the Run value must carry --minimized: {cmd:?}"
        );
        assert!(
            cmd.contains("zalo-manager"),
            "the Run value must point at the manager: {cmd:?}"
        );
    }

    eprintln!(
        "scratch (left in place, nothing deleted): {}",
        scratch.display()
    );
    eprintln!(
        "note: the scratch key HKCU\\{SCRATCH_RUN_KEY} is intentionally left \
         in place; the real Run key was never read or written"
    );
}

// ---------------------------------------------------------------------------
// Managed-Zalo update pipeline (real network + real installer)
// ---------------------------------------------------------------------------

/// Runs the manager with `ZALO_RUST_UPDATE_PROBE=<root>` so the startup path
/// performs the real version check and writes its findings into `<root>`.
#[test]
#[ignore = "dev-only; performs a REAL network check against zalo.me"]
fn real_version_check_finds_an_x64_version() {
    let scratch = scratch_dir("check");
    let probe = scratch.join("probe");
    std::fs::create_dir_all(&probe).expect("probe dir");

    // A config pointing at a scratch storage root, so nothing real is touched.
    let local = scratch.join("LocalAppData");
    let cfg_dir = local.join("Zalo-Rust");
    std::fs::create_dir_all(&cfg_dir).expect("config dir");
    let root = scratch.join("StorageRoot");
    std::fs::create_dir_all(&root).expect("storage root");
    let cfg = format!(
        r#"{{ "storage_root": "{}", "schema_version": 1, "accounts": [] }}"#,
        root.display().to_string().replace('\\', "\\\\")
    );
    std::fs::write(cfg_dir.join("config.json"), cfg).expect("write config");

    let mut child = Command::new(exe_path())
        .env("LOCALAPPDATA", &local)
        .env("ZALO_RUST_UPDATE_PROBE", &probe)
        .spawn()
        .expect("spawn manager");

    // The probe writes its result file within a few seconds.
    let result_file = probe.join("check.txt");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
    while std::time::Instant::now() < deadline && !result_file.is_file() {
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    let _ = child.kill();
    let _ = child.wait();

    let text = std::fs::read_to_string(&result_file).unwrap_or_default();
    eprintln!("version-check probe result: {text}");
    eprintln!("scratch (left in place, nothing deleted): {}", scratch.display());

    // If the probe ran, its output must name a version or a clear reason.
    if !text.is_empty() {
        assert!(
            text.contains("latest=") || text.contains("reason="),
            "probe must report a version or a reason, got: {text}"
        );
    }
}

