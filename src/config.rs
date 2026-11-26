//! Serde-backed application configuration, persisted as plain JSON.
//!
//! Storage location: `%LOCALAPPDATA%\Zalo-Rust\config.json`
//!
//! SAFETY: this module NEVER deletes files or directories. Saving rewrites the
//! single JSON file atomically (write-temp then rename over the target).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// One tracked Zalo account.
///
/// The account's on-disk folder is always `<storage_root>\<name>`. `alias` is a
/// purely cosmetic display label and is never used to build filesystem paths.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    /// Strict, filesystem-safe identifier. Matches `[a-zA-Z0-9_-]{1,40}`.
    pub name: String,
    /// Optional human-friendly display name.
    #[serde(default)]
    pub alias: Option<String>,
    /// When `true`, every launch uses a fresh timestamped session folder so Zalo
    /// always starts at the QR login screen (ephemeral login).
    #[serde(default)]
    pub require_qr_every_launch: bool,
    /// When `true`, this account is opened automatically right after the user
    /// signs in to Windows. Exactly the flagged accounts are opened: the single
    /// `HKCU\...\Run\ZaloRust` entry starts the manager with `--autostart`, and
    /// the manager then opens every account carrying this flag.
    #[serde(default)]
    pub autostart: bool,
}

impl Account {
    pub fn display(&self) -> &str {
        match &self.alias {
            Some(a) if !a.trim().is_empty() => a.trim(),
            _ => &self.name,
        }
    }
}

/// Root persisted configuration.
///
/// `Default` is written by hand rather than derived so that the in-code default
/// matches the serde default exactly: a brand-new config (no file on disk) must
/// have the same auto-update behaviour as one loaded from JSON. A derived
/// `Default` would set `false` where serde sets `true`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// User-chosen root folder that holds every account's isolated data.
    #[serde(default)]
    pub storage_root: Option<String>,
    /// Optional user-chosen path to a real `Zalo.exe`. When `None`, the app
    /// auto-detects the official system installation.
    #[serde(default)]
    pub zalo_exe_path: Option<String>,
    /// Tracked accounts.
    #[serde(default)]
    pub accounts: Vec<Account>,
    /// Schema version, reserved for future migrations.
    #[serde(default)]
    pub schema_version: u32,

    // ---- Managed Zalo application (the `_App` folder) ---------------------
    /// Which Zalo.exe the manager should run.
    ///
    /// * `auto` (default) — a managed copy under `<storage_root>\_App\Zalo-*`,
    ///   chosen by [`zalo_app_mode`]; falls back to `zalo_exe_path` and then to
    ///   the classic `%LOCALAPPDATA%\Programs\Zalo` auto-detection.
    /// * `custom` — always prefer `zalo_exe_path`, ignoring managed copies.
    ///
    /// Stored as a plain string so an unknown value from a newer build still
    /// loads; [`ZaloAppMode::parse`] tolerates anything.
    #[serde(default)]
    pub zalo_app_mode: Option<String>,
    /// The managed version the user explicitly selected (for rollback).
    ///
    /// `None` means "use the highest installed managed version". The value is
    /// validated against `^[0-9]+(\.[0-9]+){1,3}$` before it is ever used in a
    /// path.
    #[serde(default)]
    pub zalo_version: Option<String>,
    /// Whether the manager may check for a new Zalo version in the background
    /// (at most once every few hours). Default `true`.
    #[serde(default = "default_true")]
    pub update_check_enabled: bool,
    /// Whether a newly found version may be installed without a click, once the
    /// user has asked for it. Default `false`: an update always needs a click.
    #[serde(default)]
    pub auto_update: bool,
    /// When `true` (the default), a launch that would run an outdated Zalo is
    /// **automatically updated first** — no button, no installer window. This is
    /// what makes "click Mở and it just works on the newest build" true, even
    /// after Deep Freeze has wiped `C:`.
    ///
    /// Set to `false` to fall back to the manual "Cập nhật Zalo" button only.
    #[serde(default = "default_true")]
    pub auto_update_on_outdated: bool,
    /// RFC-3339-ish UTC timestamp of the last successful version check, so the
    /// background check runs at most once every few hours.
    #[serde(default)]
    pub last_update_check: Option<String>,
    /// Cached latest official version, so a launch does not hit the network on
    /// every click and still works offline for up to the cache window.
    #[serde(default)]
    pub cached_latest_version: Option<String>,
    /// Unix seconds when `cached_latest_version` was last refreshed.
    #[serde(default)]
    pub cached_latest_at: Option<u64>,

    // ---- Process-lifecycle behaviour --------------------------------------
    /// When `true`, closing the manager also terminates every managed Zalo
    /// process tree. Default `false`: the manager exits cleanly and leaves Zalo
    /// running, so closing the window (or a crash) never kills the user's chats.
    #[serde(default)]
    pub close_zalo_on_exit: bool,
    /// Whether the `Zalo — bản trên ổ đĩa lưu trữ` dialog shows its detailed,
    /// technical section (exe path, args, environment, PIDs, launch-log path and
    /// log tail). Default `false`: the dialog is compact and only the checkbox in
    /// the dialog turns the technical block on.
    #[serde(default)]
    pub zalo_panel_show_log: bool,
}

/// `true` — the default for [`Config::update_check_enabled`].
fn default_true() -> bool {
    true
}

impl Default for Config {
    /// Mirrors the serde defaults exactly. In particular the two
    /// `default_true` fields must be `true` here as well, so a first run (no
    /// config file yet) behaves like a migrated one.
    fn default() -> Self {
        Self {
            storage_root: None,
            zalo_exe_path: None,
            accounts: Vec::new(),
            schema_version: 0,
            zalo_app_mode: None,
            zalo_version: None,
            update_check_enabled: true,
            auto_update: false,
            auto_update_on_outdated: true,
            last_update_check: None,
            cached_latest_version: None,
            cached_latest_at: None,
            close_zalo_on_exit: false,
            zalo_panel_show_log: false,
        }
    }
}

/// Which Zalo.exe the manager prefers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZaloAppMode {
    /// A managed copy under `_App`, with fallbacks.
    Auto,
    /// Always the user's explicit `zalo_exe_path`.
    Custom,
}

impl ZaloAppMode {
    /// Parses the persisted string, tolerating anything unknown as `Auto`.
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("custom") => ZaloAppMode::Custom,
            _ => ZaloAppMode::Auto,
        }
    }

    /// The string written back to `config.json`.
    pub fn as_str(&self) -> &'static str {
        match self {
            ZaloAppMode::Auto => "auto",
            ZaloAppMode::Custom => "custom",
        }
    }
}

impl Config {
    /// Absolute directory of the config file.
    ///
    /// * **Portable mode** (a `zalo-rust.portable` marker next to the
    ///   executable): the executable's own folder.
    /// * Otherwise: `%LOCALAPPDATA%\Zalo-Rust` — the classic location, kept so
    ///   existing installations keep working unchanged.
    pub fn config_dir() -> Option<PathBuf> {
        if let Some(dir) = crate::portable::portable_dir().filter(|_d| crate::portable::is_portable())
        {
            return Some(dir);
        }
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("Zalo-Rust"))
    }

    /// Absolute path of the JSON config file.
    pub fn config_path() -> Option<PathBuf> {
        Self::config_dir().map(|d| d.join("config.json"))
    }

    /// `true` when the active configuration lives next to the executable.
    pub fn is_portable() -> bool {
        crate::portable::is_portable()
    }

    /// Loads the config from disk.
    ///
    /// * A missing or unreadable file yields a fresh default configuration.
    /// * Older documents that carried extra fields (an integrity tag, PIN data)
    ///   still parse cleanly: unknown fields are ignored by serde.
    /// * A leading UTF-8 BOM is tolerated, because Notepad and PowerShell's
    ///   `Set-Content -Encoding UTF8` both add one.
    /// * A file that exists but does not parse is copied to
    ///   `config.json.unreadable` before a default is returned, so the next
    ///   `save()` cannot silently destroy the user's accounts.
    pub fn load() -> Self {
        let path = match Self::config_path() {
            Some(p) => p,
            None => return Self::default(),
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(_) => {
                return Config {
                    schema_version: 1,
                    ..Config::default()
                }
            }
        };

        // A UTF-8 BOM (EF BB BF) is invisible but makes `serde_json` reject the
        // whole document. Files edited by Notepad or written by PowerShell's
        // `Set-Content -Encoding UTF8` carry one, so it is stripped here rather
        // than silently discarding the user's accounts.
        match Self::parse(text.as_str()) {
            Some(cfg) => cfg,
            None => {
                // The file exists but does not parse. Returning an empty config
                // would make the very next `save()` overwrite the user's
                // accounts with nothing, so the unreadable original is preserved
                // first. Nothing is ever deleted: the copy is additive.
                Self::preserve_unreadable(&path);
                Config {
                    schema_version: 1,
                    ..Config::default()
                }
            }
        }
    }

    /// Parses config text that has already been read from disk.
    ///
    /// Returns `None` when the document is not valid JSON, so the caller can
    /// decide how to protect the original file. A UTF-8 BOM is tolerated here.
    fn parse(text: &str) -> Option<Config> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        match serde_json::from_str::<Config>(text) {
            Ok(mut cfg) => {
                if cfg.schema_version == 0 {
                    cfg.schema_version = 1;
                }
                Some(cfg)
            }
            Err(_) => None,
        }
    }

    /// Copies an unparseable `config.json` aside so a later `save()` cannot
    /// destroy it. Best-effort: a failure here still lets the app start.
    ///
    /// The copy is named `config.json.unreadable`. No file is removed or
    /// renamed, so the original stays exactly where it was.
    fn preserve_unreadable(path: &std::path::Path) {
        let backup = path.with_extension("json.unreadable");
        if backup.exists() {
            // Keep the first rescued copy; never clobber an earlier one.
            return;
        }
        let _ = std::fs::copy(path, &backup);
    }

    /// Persists the config as plain, pretty-printed JSON.
    ///
    /// Writes to a sibling temp file, then renames it over the real file so a
    /// crash mid-write cannot corrupt the existing configuration. No file is
    /// ever removed.
    pub fn save(&self) -> std::io::Result<()> {
        let dir = Self::config_dir()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no LOCALAPPDATA"))?;
        std::fs::create_dir_all(&dir)?;

        let final_path = dir.join("config.json");
        let tmp_path = dir.join("config.json.tmp");

        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(&tmp_path, text.as_bytes())?;

        // `rename` replaces the destination atomically on the same volume; fall
        // back to a direct overwrite so no removal is ever required.
        if std::fs::rename(&tmp_path, &final_path).is_err() {
            std::fs::write(&final_path, text.as_bytes())?;
        }
        Ok(())
    }

    /// Returns the storage root as a `Path`, if configured.
    pub fn storage_root_path(&self) -> Option<PathBuf> {
        self.storage_root
            .as_ref()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
    }

    /// The effective Zalo-app mode, tolerating an unknown persisted value.
    pub fn app_mode(&self) -> ZaloAppMode {
        ZaloAppMode::parse(self.zalo_app_mode.as_deref())
    }

    /// Sets the app mode and persists the canonical string.
    pub fn set_app_mode(&mut self, mode: ZaloAppMode) {
        self.zalo_app_mode = Some(mode.as_str().to_string());
    }

    /// The user-selected managed version, if it is well-formed.
    pub fn selected_version(&self) -> Option<&str> {
        self.zalo_version
            .as_deref()
            .filter(|v| crate::app_install::validate_version(v).is_ok())
    }

    /// The cached latest version, if it is well-formed.
    pub fn cached_latest(&self) -> Option<&str> {
        self.cached_latest_version
            .as_deref()
            .filter(|v| crate::app_install::validate_version(v).is_ok())
    }

    /// Records a freshly discovered latest version together with `now_secs`.
    pub fn remember_latest(&mut self, version: &str, now_secs: u64) {
        self.cached_latest_version = Some(version.to_string());
        self.cached_latest_at = Some(now_secs);
    }

    /// `true` when the cached latest version is still fresh enough to reuse
    /// instead of hitting the network again.
    ///
    /// The window is `crate::update::LATEST_CACHE_SECS` (1 hour). A clock that
    /// jumped backwards (`now < cached`) is treated as stale, never as fresh.
    pub fn latest_cache_is_fresh(&self, now_secs: u64) -> bool {
        match (self.cached_latest(), self.cached_latest_at) {
            (Some(_), Some(at)) => now_secs >= at && now_secs - at <= crate::update::LATEST_CACHE_SECS,
            _ => false,
        }
    }

    /// Finds an account by its unique `name`.
    pub fn find(&self, name: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.name == name)
    }

    /// `true` when this account name is already tracked.
    pub fn has_account(&self, name: &str) -> bool {
        self.accounts.iter().any(|a| a.name == name)
    }

    /// Path to an account's data folder inside the storage root.
    #[allow(dead_code)]
    pub fn account_dir(&self, name: &str) -> Option<PathBuf> {
        self.storage_root_path().map(|r| r.join(name))
    }

    /// Every account whose autostart checkbox is ticked, in stable name order.
    ///
    /// Drives `--autostart`: exactly these accounts are opened after sign-in.
    pub fn autostart_accounts(&self) -> Vec<Account> {
        let mut out: Vec<Account> = self
            .accounts
            .iter()
            .filter(|a| a.autostart)
            .cloned()
            .collect();
        out.sort_by_key(|a| a.name.to_ascii_lowercase());
        out
    }

    /// Mutable access to one account, for the UI's checkbox handling.
    pub fn account_mut(&mut self, name: &str) -> Option<&mut Account> {
        self.accounts.iter_mut().find(|a| a.name == name)
    }
}

/// Convenience helper used by the UI to display a shortened path.
pub fn short_path(p: &Path) -> String {
    let s = p.display().to_string();
    // Strip the `\\?\` verbatim prefix if any tooling added it.
    s.strip_prefix(r"\\?\").map(|x| x.to_string()).unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_json_roundtrip_preserves_accounts() {
        let cfg = Config {
            schema_version: 1,
            storage_root: Some(r"D:\Zalo_Data".to_string()),
            accounts: vec![
                Account {
                    name: "alpha".to_string(),
                    alias: Some("Alpha".to_string()),
                    require_qr_every_launch: true,
                    autostart: true,
                },
                Account {
                    name: "beta".to_string(),
                    alias: None,
                    require_qr_every_launch: false,
                    autostart: false,
                },
            ],
            ..Config::default()
        };

        let text = serde_json::to_string_pretty(&cfg).unwrap();
        let parsed: Config = serde_json::from_str(&text).unwrap();

        assert_eq!(parsed.storage_root.as_deref(), Some(r"D:\Zalo_Data"));
        assert_eq!(parsed.accounts.len(), 2);
        assert_eq!(parsed.find("alpha").unwrap().display(), "Alpha");
        assert!(parsed.find("alpha").unwrap().require_qr_every_launch);
        assert!(parsed.find("alpha").unwrap().autostart);
        assert_eq!(parsed.find("beta").unwrap().display(), "beta");
        assert!(!parsed.find("beta").unwrap().require_qr_every_launch);
        assert!(!parsed.find("beta").unwrap().autostart);
        assert_eq!(parsed.schema_version, 1);
    }

    #[test]
    fn legacy_extra_fields_are_ignored() {
        // A document written by an older build (with an integrity tag and
        // per-account PIN data) must still load, ignoring the dead fields.
        let legacy = r#"{
            "integrity": "deadbeef",
            "schema_version": 1,
            "storage_root": "D:\\Zalo_Data",
            "accounts": [
                { "name": "old", "pin_hash": "abc", "avatar_path": "x.png" }
            ]
        }"#;
        let parsed: Config = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.accounts.len(), 1);
        assert_eq!(parsed.find("old").unwrap().name, "old");
        assert!(parsed.find("old").unwrap().alias.is_none());
        // The new field is defaulted, so a pre-autostart config still loads and
        // the schema version does not change.
        assert!(!parsed.find("old").unwrap().autostart);
        assert_eq!(parsed.schema_version, 1);
    }

    #[test]
    fn a_config_without_the_autostart_field_still_parses() {
        let text = r#"{
            "storage_root": "D:\\Zalo_Data",
            "accounts": [
                { "name": "a1", "alias": "Một", "require_qr_every_launch": true }
            ],
            "schema_version": 1
        }"#;
        let parsed: Config = serde_json::from_str(text).unwrap();
        assert_eq!(parsed.accounts.len(), 1);
        assert!(!parsed.accounts[0].autostart, "must default to false");
        assert!(parsed.autostart_accounts().is_empty());
    }

    #[test]
    fn auto_update_on_outdated_defaults_to_true() {
        // The whole point of the feature: a config written before it existed
        // must still auto-update before launching, so Deep Freeze cannot trap a
        // user on an old build.
        let text = r#"{
            "storage_root": "D:\\Zalo_Data",
            "accounts": [],
            "schema_version": 1
        }"#;
        let parsed: Config = serde_json::from_str(text).unwrap();
        assert!(parsed.auto_update_on_outdated);
        assert!(Config::default().auto_update_on_outdated);
    }

    #[test]
    fn latest_cache_is_fresh_within_the_window_only() {
        let mut cfg = Config::default();
        assert!(!cfg.latest_cache_is_fresh(1_000), "empty cache is not fresh");

        cfg.remember_latest("26.11.20", 1_000);
        assert!(cfg.latest_cache_is_fresh(1_000));
        assert!(cfg.latest_cache_is_fresh(
            1_000 + crate::update::LATEST_CACHE_SECS
        ));
        // One second past the window → stale.
        assert!(!cfg.latest_cache_is_fresh(
            1_001 + crate::update::LATEST_CACHE_SECS
        ));
        // A clock that jumped backwards is stale, never fresh.
        assert!(!cfg.latest_cache_is_fresh(999));
    }

    #[test]
    fn cached_latest_rejects_a_malformed_version() {
        let mut cfg = Config {
            cached_latest_version: Some("not-a-version".to_string()),
            ..Config::default()
        };
        assert!(cfg.cached_latest().is_none());
        cfg.cached_latest_version = Some("26.11.20".to_string());
        assert_eq!(cfg.cached_latest(), Some("26.11.20"));
    }

    #[test]
    fn autostart_accounts_are_filtered_and_sorted() {
        let mut cfg = Config {
            schema_version: 1,
            accounts: vec![
                Account {
                    name: "zulu".into(),
                    alias: None,
                    require_qr_every_launch: false,
                    autostart: true,
                },
                Account {
                    name: "alpha".into(),
                    alias: None,
                    require_qr_every_launch: false,
                    autostart: true,
                },
                Account {
                    name: "mike".into(),
                    alias: None,
                    require_qr_every_launch: false,
                    autostart: false,
                },
            ],
            ..Config::default()
        };
        let names: Vec<String> = cfg
            .autostart_accounts()
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, vec!["alpha".to_string(), "zulu".to_string()]);

        // Toggling through the mutable accessor takes effect immediately.
        cfg.account_mut("mike").unwrap().autostart = true;
        assert_eq!(cfg.autostart_accounts().len(), 3);
        assert!(cfg.account_mut("nope").is_none());
    }

    #[test]
    fn display_falls_back_to_name_for_blank_alias() {
        let a = Account {
            name: "user1".to_string(),
            alias: Some("   ".to_string()),
            require_qr_every_launch: false,
            autostart: false,
        };
        assert_eq!(a.display(), "user1");
    }

    #[test]
    fn a_utf8_bom_does_not_discard_the_accounts() {
        // Regression: a config saved by Notepad or `Set-Content -Encoding UTF8`
        // starts with a BOM. `serde_json` rejects it, and the old loader then
        // returned an empty config, which the next `save()` wrote back over the
        // user's real accounts.
        let body = r#"{
            "storage_root": "D:\\Zalo_Data",
            "accounts": [ { "name": "kept", "alias": "Giữ" } ],
            "schema_version": 1
        }"#;
        let with_bom = format!("\u{feff}{body}");

        let cfg = Config::parse(&with_bom).expect("a BOM-prefixed config must still parse");
        assert_eq!(cfg.accounts.len(), 1);
        assert_eq!(cfg.accounts[0].name, "kept");
        assert_eq!(cfg.accounts[0].alias.as_deref(), Some("Giữ"));

        // The same document without a BOM parses identically.
        let plain = Config::parse(body).expect("plain config parses");
        assert_eq!(plain.accounts.len(), cfg.accounts.len());
    }

    #[test]
    fn garbled_text_is_reported_as_unparseable_rather_than_empty() {
        // `None` (not `Some(default)`) is what lets the loader protect the
        // original file instead of overwriting it with an empty account list.
        assert!(Config::parse("{ this is not json").is_none());
        assert!(Config::parse("").is_none());
        // A BOM in front of a broken body is still reported as broken.
        assert!(Config::parse("\u{feff}{ nope").is_none());
    }

    #[test]
    fn managed_app_fields_default_and_roundtrip() {
        // A document without any of the new fields still loads, with the
        // documented defaults: check enabled, auto-update off, mode auto.
        let legacy = r#"{ "storage_root": "D:\\Zalo_Data", "accounts": [] }"#;
        let cfg = Config::parse(legacy).unwrap();
        assert!(cfg.update_check_enabled, "checking defaults to ON");
        assert!(!cfg.auto_update, "auto-update defaults to OFF");
        assert_eq!(cfg.app_mode(), ZaloAppMode::Auto);
        assert!(cfg.selected_version().is_none());

        // Explicit values round-trip.
        let mut cfg = cfg;
        cfg.set_app_mode(ZaloAppMode::Custom);
        cfg.zalo_version = Some("26.11.20".to_string());
        cfg.auto_update = true;
        let text = serde_json::to_string(&cfg).unwrap();
        let back = Config::parse(&text).unwrap();
        assert_eq!(back.app_mode(), ZaloAppMode::Custom);
        assert_eq!(back.selected_version(), Some("26.11.20"));
        assert!(back.auto_update);
    }

    #[test]
    fn unknown_app_mode_and_bad_version_are_tolerated() {
        // A newer build might write a mode we do not know; it must not break.
        let text = r#"{
            "storage_root": "D:\\Zalo_Data",
            "zalo_app_mode": "something-new",
            "zalo_version": "../evil",
            "accounts": []
        }"#;
        let cfg = Config::parse(text).unwrap();
        assert_eq!(cfg.app_mode(), ZaloAppMode::Auto, "unknown mode → auto");
        // A hostile version string is never returned, so it can never be a path.
        assert!(cfg.selected_version().is_none());
    }

    #[test]
    fn app_mode_string_forms_are_stable() {
        assert_eq!(ZaloAppMode::Auto.as_str(), "auto");
        assert_eq!(ZaloAppMode::Custom.as_str(), "custom");
        assert_eq!(ZaloAppMode::parse(Some("CUSTOM")), ZaloAppMode::Custom);
        assert_eq!(ZaloAppMode::parse(Some(" auto ")), ZaloAppMode::Auto);
        assert_eq!(ZaloAppMode::parse(None), ZaloAppMode::Auto);
    }

    /// An old `config.json` written before the two new fields existed must still
    /// load, and both must default to `false`:
    ///
    /// * `close_zalo_on_exit = false` — closing the manager must leave Zalo
    ///   running, which is the whole point of the change.
    /// * `zalo_panel_show_log = false` — the "Zalo on disk" dialog is compact by
    ///   default.
    ///
    /// No schema bump is needed for purely additive, `serde(default)` fields, so
    /// the parsed document keeps its original `schema_version`.
    #[test]
    fn process_lifecycle_fields_default_to_false_for_an_old_config() {
        let old = r#"{
            "storage_root": "D:\\Zalo_Data",
            "accounts": [ { "name": "a1" } ],
            "schema_version": 1
        }"#;
        let cfg = Config::parse(old).expect("an old config must still load");
        assert!(!cfg.close_zalo_on_exit, "must default to false: leave Zalo running");
        assert!(!cfg.zalo_panel_show_log, "must default to false: compact dialog");
        assert_eq!(cfg.schema_version, 1, "additive fields must not bump the schema");
        // The hand-written in-code default must agree with the serde default.
        assert!(!Config::default().close_zalo_on_exit);
        assert!(!Config::default().zalo_panel_show_log);
    }

    #[test]
    fn process_lifecycle_fields_roundtrip_when_set() {
        let cfg = Config {
            close_zalo_on_exit: true,
            zalo_panel_show_log: true,
            ..Config::default()
        };
        let text = serde_json::to_string(&cfg).unwrap();
        let back = Config::parse(&text).unwrap();
        assert!(back.close_zalo_on_exit);
        assert!(back.zalo_panel_show_log);
    }
}
