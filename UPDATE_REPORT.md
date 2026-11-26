# Zalo on the storage drive — final report

**Goal.** Make `Zalo-Rust` own the Zalo PC application on the persistent drive
(`D:`) with self-service, versioned updates, so Deep Freeze reverting `C:` can no
longer trap the user in Zalo's *"Yêu cầu cập nhật ứng dụng"* loop — and so that
**every** launch path (button, shortcut, autostart, pipe) opens the account on the
latest official version, updating first when needed, with no manual download,
install or click.

**Status.** Implemented, built and verified end to end against the real server,
the real 240 MB installer and real launches (elevated and non-elevated). Since the
follow-up bug fix (§9–§14) all **187 unit tests pass**, `cargo clippy --all-targets`
is **warning-free**, and the release build succeeds. The remaining gaps are listed
honestly in §6 and §13.

---

## 1. Findings (Step 0 investigation, re-confirmed here)

* **Version check.** One `HEAD https://zalo.me/download/zalo-pc?client_type=windows&os_version=10.0&arch=x64`
  answers `302` with `Location: https://res-download-pc.zadn.vn/win/ZaloSetup-x64-<version>.exe`.
  The version is parsed from that file name — no 240 MB download is needed to
  learn it. Latest at test time: **`26.11.20`**.
* **CDN node rotation.** The redirect target moved between checks:
  `…-cm-4.zadn.vn` in Step 0, then `…-tt-59.zadn.vn` during the build. A *fixed*
  node list therefore breaks. Resolution: the allow-list matches the official
  **domain suffixes** (`zalo.me`, `zadn.vn`) on a label boundary, not node names.
* **Installer.** PE i386, NSIS, Authenticode **Valid**, publisher
  `CN=VNG GROUP JSC, O=VNG GROUP JSC, S=Ho Chi Minh City, C=VN`; manifest
  `requestedExecutionLevel level="asInvoker"` (no UAC). Silent install
  `/S /D=<dir>` (unquoted, last arg) installs the full app into `<dir>` and does
  **not** auto-launch Zalo.
* **Installed layout.** `<dir>\Zalo.exe` (outer launcher stub, 778 280 B) plus
  the real `<dir>\Zalo-<version>\Zalo.exe` (239 697 448 B) and the rest of the
  Electron install. Verified identical to Step 0 and reproduced on a fresh root.
* **Launch needs the redirected environment**, not just `--user-data-dir`. With
  only `--user-data-dir` Zalo shows an **"Error"** dialog; with `USERPROFILE` /
  `APPDATA` / `LOCALAPPDATA` redirected into the account folder as well, it comes
  up normally. The smoke test uses the same launch path as the app.
* **No elevation needed.** The full install and the smoke test both succeed from
  a basic-user token (`runas /trustlevel:0x20000`), with no UAC prompt.
* **The real Zalo window is Electron** (`Chrome_WidgetWin_1`), title `"Zalo"`, and
  its UI Automation subtree exposes only **four** nodes, all named `"Zalo"`. Web
  content is not reachable by UIA on a normal desktop, and
  `--force-renderer-accessibility` does not change that (Chromium only builds the
  accessibility tree when a screen-reader *client* is present). The window title
  carries no update text. **This determines the reactive-detection design** (§3).
* **Zalo's own native log is readable.** A healthy profile writes
  `<account>\AppData\Roaming\ZaloData\startup.log` (older profiles) or `log.log`
  (fresh profiles). Verified on this machine by reading a real account's
  `startup.log`. The `--user-data-dir` folder is **not** where these land — they
  are under the redirected `%APPDATA%\ZaloData\`.
* **`C:` residue.** The installer writes **only registry** entries on `C:` (an
  `Uninstall` key and `HKCU\Software\vng.zalo.pc\ImageTools`). It creates **no**
  `%LOCALAPPDATA%\Programs\Zalo` folder and does not touch
  `%LOCALAPPDATA%\zalo-updater\installer.exe`.

## 2. Files changed

### New source files

| File | Responsibility |
| --- | --- |
| `src/portable.rs` | Portable mode: config beside the exe, marker file, system-drive warning, copy-not-move migration, `should_offer_portable`. |
| `src/app_install.rs` | `_App` layout, version validate/parse/compare, resolution, staging promote + rename-aside, sizes, source-level no-delete guard tests. |
| `src/update.rs` | Update worker: version check, download, verify, install, smoke, promote/rollback; `EnsureLatest` pre-flight path; URL allow-list; phases/events/commands; progress state machine; free-space guard. |
| `src/net_winhttp.rs` | WinHTTP transport: `HEAD` with redirects disabled; streaming download with **manual, allow-listed** redirects; non-Windows stubs. |
| `src/signature.rs` | `WinVerifyTrust` + signer-CN gate; `subject_matches_expected` (bare CN and RDN forms). |
| `src/installer.rs` | Silent `/S /D=` command (raw, unquoted, last), redirected env, run + wait, leftover-PID detection, `NeedsElevation`. |
| `src/smoke.rs` | Post-install launch verification, error-dialog detection, bounded wait for handle release, targeted termination. |
| `src/zalo_version.rs` | Real version probe (`FileVersion` of the Electron `Zalo.exe`, or the `Zalo-<version>` folder name), `Freshness`, `check`, cache TTL. |
| `src/launch_guard.rs` | The launch pre-flight decision: `decide`, `PreflightInputs`, `Candidate`, `PreflightDecision`, `custom_is_outdated`, `source_label`. |
| `src/zalo_registry.rs` | The `Uninstall`-key inspection and repair (`repair_after_promote`, `inspect_after_promote`, `dump_zalo_keys`). |
| `src/outdated_watch.rs` | The reactive safety net: watch a launched instance's native log + window text for Zalo's own update prompt. |

### Modified files

| File | Change |
| --- | --- |
| `src/main.rs` | Registered the new modules; startup probe blocks (dev-only, run before the single-instance guard); window title now shows `Zalo-Rust <version> (build <stamp>)`. |
| `src/ui.rs` | **Zalo panel pinned to the top** (`TopBottomPanel::top("zalo_strip")`): versions + sizes, active/selected, latest, source, "Kiểm tra"/"Cập nhật Zalo"/"Mở thư mục _App", progress bar, collapsible log. Auto-update overlay, retry dialog, portable-offer dialog. `preflight_busy` queueing; `recreate_shortcuts_and_autostart`. Status bar shows active version + source. |
| `src/config.rs` | `zalo_app_mode`, `zalo_version`, `update_check_enabled`, `auto_update`, `auto_update_on_outdated`, `last_update_check`, `cached_latest_version`/`cached_latest_at` (all `#[serde(default)]`); hand-written `Default`; portable-aware `config_path()`. |
| `src/zalo.rs` | `resolve_with_managed(...)`, `ExeSource::Managed`, `smoke_layout`, `launch_with_extra_args`, resolve-order tests. |
| `src/accounts.rs` | Launch path resolves through the managed `_App` copies. |
| `src/win32.rs` | `free_space_bytes`, `window_title`, `window_class`, `top_level_windows` (diagnostics). |
| `src/zalo_version.rs` / `src/win32_stub.rs` | Non-Windows stubs for every new function so the crate still compiles elsewhere. |
| `build.rs` | Emits `cargo:rustc-env=ZALO_RUST_BUILD_STAMP=<UTC timestamp>` (pure-Rust civil-date conversion). |
| `Cargo.toml` | winhttp, wintrust, crypto(+catalog+sip), `Win32_UI_Accessibility` windows features. |
| `README.md` | New feature: pre-flight, auto-update, reactive net, the two sanctioned registry exceptions, honest `C:` audit. |

## 3. Design decisions and deviations

* **Config persistence → portable mode (user override #1).** The manager reads
  `config.json` / marker `zalo-rust.portable` **next to the exe** first, and falls
  back to `%LOCALAPPDATA%\Zalo-Rust\config.json`. One click copies the config
  beside the exe and creates the marker (copy, never move/delete). A permanent
  warning is shown whenever the active config or the exe sits on the system drive.
  If the exe is on a non-system drive and no config sits next to it, a one-time
  **"Dùng chế độ di động (khuyên dùng với Deep Freeze)"** offer appears — it never
  moves anything silently.
* **Installer invocation (user override #2).** `/D=<dir>` is passed **raw,
  unquoted, last**, unit-tested via `get_args()` with a space in the path, and
  exercised for real (see §5). `TEMP`/`TMP`/`LOCALAPPDATA`/`APPDATA`/`USERPROFILE`
  are redirected into the staging scratch; the space used is reported. The legacy
  x86 file is rejected at the file-name level.
* **Signature (user override #3).** One constant, `VNG GROUP JSC`. The real run
  returned exactly that, so `subject_matches_expected` accepts both the bare CN and
  a full RDN, anchored (a name that merely *contains* the text is rejected). No
  serial/thumbprint pinning.
* **Download stack (user override #4).** WinHTTP via the `windows` crate, system
  proxy + cert store, TLS always on. WinHTTP's default redirect following hid the
  `302`; the fix was
  `WinHttpSetOption(handle, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_DISABLE_REDIRECTS)`
  (the bit is a *feature* flag, not an open-request flag — passing it as a flag
  makes `WinHttpOpenRequest` fail). Redirects are then resolved by hand, checking
  every hop's host.
* **CDN allow-list.** Suffix match on `zalo.me` / `zadn.vn` on a label boundary,
  because the node name rotates.
* **Non-elevated test (user override #5).** Verified with
  `runas /trustlevel:0x20000`; no elevation and no UAC. The `NeedsElevation` branch
  (CreateProcess 740) exists in `installer.rs` but was not exercised.
* **Disk space (user override #6).** Free space is checked against
  `installer size × 3` (`SPACE_FACTOR = 3`, a named constant, shown to the user)
  before download and install. Versions show their size; "Mở thư mục _App" opens
  the folder. Nothing is ever deleted.
* **HKCU Run honesty (user override #7).** The README and the autostart help text
  state that the `HKCU\...\Run` value is on `C:` and is lost each reboot under
  Frozen Deep Freeze. The toolbar button **"Tạo lại shortcut & khởi động"**
  recreates the Desktop shortcut and the Run value from portable config on demand.
* **Resolution order.** custom (in `custom` mode) → managed (selected version if
  present, else highest installed, numeric sort) → custom as auto fallback →
  `C:` auto-detect. An old `D:\Zalo` (`24.10.1`) is never auto-selected.
* **Outdated custom `Zalo.exe` (user override, confirmed).** Strictly older than
  the latest official build → **prefer-but-refuse**: keep the stored path, fall
  back to the managed latest, show a one-time toast. Same or newer → honoured.
* **Latest-unknown behaviour (user override, confirmed).** Never block a launch
  whose version is already the highest installed managed one; block only when *no*
  usable version exists at all, or the chosen one is known outdated.
* **Staging is kept deliberately.** Installing *directly* into the final
  `_App\Zalo-<version>` folder was rejected: a failure *after* the installer began
  would leave a **half-installed** folder the resolver would pick up — the very
  failure the spec forbids. Staging + atomic rename keeps the promotion safe. Its
  one cost (a stale `Uninstall` key) is closed by running `repair_after_promote` on
  **both** the `Renamed` and `AlreadyExisted` paths. Documented in a `do_install`
  doc-comment.
* **`QuietUninstallString` left alone.** The real key's `QuietUninstallString` also
  points at the renamed-away staging dir, but the spec permits rewriting only three
  values, so it is **not** touched and is reported as a known limitation.
* **Reactive net is log-first because UIA cannot see the prompt.** Findings §1 show
  the real window defeats text/UIA detection. Detection is therefore **layered**:
  1. **primary** — Zalo's own native log (`startup.log` / `log.log`) under the
     account's `%APPDATA%\ZaloData\`, a plain file read; and
  2. **fallback** — window/control text, for a future build that exposes a native
     dialog.
  The matcher is pure (`looks_outdated`, `outdated_log_line`) and unit-tested. The
  log path shape (`<roaming>\ZaloData\{log.log,startup.log}`) was corrected after a
  real-account probe showed `log.log` sits under `%APPDATA%`, **not** the
  `--user-data-dir`.
* **`find_zalo_keys` bug (found and fixed on the real machine).** The enumeration
  requested only `KEY_QUERY_VALUE`; `RegEnumKeyExW` needs
  `KEY_ENUMERATE_SUB_KEYS`. Before the fix it listed **zero** keys and the repair
  would have silently no-op'd forever. After the fix, the repair was verified on
  the real key (§5).
* **Smoke test is not fooled by error dialogs.** The window finder ignores windows
  under 200×200 px; a title check additionally rejects `Error` / `Lỗi` windows.
* **Rename robustness.** After the smoke test the staging folder is renamed with a
  bounded retry loop, and the smoke test waits (bounded) for the just-killed tree to
  really exit — without the wait the rename failed with *"Access is denied"*.

## 4. Test results

### Unit / integration

* `cargo check` — clean.
* `cargo test` — **161 passed, 0 failed** (5 dev-only scenarios `#[ignore]`d).
* `cargo clippy --all-targets` — **zero warnings**.
* `cargo build --release` — succeeds (see §7 for the exact path).
* Notable tests: version validation (`^[0-9]+(\.[0-9]+){1,3}$`), numeric ordering
  (`26.6.11 < 26.10.1`), folder-name parsing, resolve order, host allow-list
  (rotated node + look-alike rejections), `/D=` last-arg + redirected-env command
  construction, staging rename-aside, legacy config load, progress/cancel state
  machine, signature subject matching, error-dialog detection, the pre-flight
  decision table, the reactive-log matcher, the ensure-latest short-circuit
  (`ensure_latest_short_circuits_only_when_current_and_installed`), the spaced
  storage-root nested resolution, and a **source-level grep that fails if any file
  calls `remove_file` / `remove_dir` / `remove_dir_all` outside tests**.

### Real end-to-end (debug and release binaries)

| Scenario | Result |
| --- | --- |
| Version check against `zalo.me` | `latest=26.11.20` |
| Full install into `D:\Zalo_Data` | Download 240.5 MB → signature OK (`VNG GROUP JSC`) → installer exit 0 → smoke test window OK → promoted to `_App\Zalo-26.11.20`. |
| **Registry repair on that install** | The real key `HKCU\…\Uninstall\f0c47de4-…` had `UninstallString`/`DisplayIcon` pointing at the deleted staging dir and empty `InstallLocation` → `outcome=Repaired`. PowerShell cross-check: only those three values changed, the other 12 intact, unrelated `HKCU\…\Run\Zalo` untouched. |
| Non-elevated (`runas /trustlevel:0x20000`) full flow | Same success, **no UAC**, no elevation error. |
| Managed launch with the app's env redirect | Healthy Electron tree, real `Zalo` window (not the "Error" dialog). |
| Account folders after all runs | Untouched; no `_App` created inside any of them. |

### Verification (b) — empty managed state → first launch auto-installs

Run via the headless `ZALO_RUST_UPDATE_INSTALL=<root>` probe into a fresh root
`D:\Zalo_Data\_App\_verify_empty_20261126_202059`. Starting from an empty `_App`,
the **whole real pipeline** ran and finished:
`Download 240.5 MB → VerifyingSignature (VNG GROUP JSC) → Installing (exit 0) →
SmokeTesting (PID 7192, 924 ms) → Done: "Đã cài Zalo 26.11.20"` plus the registry
repair. On disk: the exact nested layout `_App\Zalo-26.11.20\Zalo-26.11.20\Zalo.exe`
(239 697 448 B) with the outer stub beside it, `_staging` empty, `_downloads`
holding the installer, **no `_failed` folder**.

### Verification (c) — second run is a true no-op

Driving `do_ensure_latest` (the exact pre-flight path) against the same root
emitted only:
`Log("Đã ở bản mới nhất 26.11.20; không cần cập nhật.")`
`EnsureLatestDone { version: "26.11.20", updated: false }`,
and the `_App` total size was **byte-for-byte unchanged (2 203.4 MB → 2 203.4 MB)**.
No network, no install. (Note: the raw `run_install_blocking` probe deliberately
bypasses this short-circuit and *does* re-install — that is why the probe now has a
`ZALO_RUST_UPDATE_ENSURE` mode to exercise the real path.)

### Verification (f) — `C:` write audit with timestamps

A full install was run, then `C:` was scanned. Findings:

* **No `C:` file or folder was created or modified by the install.** Everything
  Zalo-related on `C:` pre-dates the run:
  * `%LOCALAPPDATA%\zalo-updater\installer.exe` — created 2026-08-14, **last
    written 2026-11-15 11:16:43** (our run was 2026-11-26 ~13:22). **Not touched.**
  * `%LOCALAPPDATA%\ZaloMulti` — created 2026-10-15 (pre-existing).
  * `%APPDATA%\Zalo`, `%APPDATA%\ZaloData` — created 2026-10-16 (pre-existing).
  * `%LOCALAPPDATA%\Zalo-Rust\config.json` — the manager's own config (expected).
* **No `%LOCALAPPDATA%\Programs\Zalo`** exists.
* **The real `%TEMP%` (`C:\Users\…\Temp`) received nothing from the installer** —
  the only new entries there are `zalo_rust_app_*` scratch roots created by
  `cargo test` (see §6, leftover list). The installer's own temporaries went into
  the redirected staging tmp (the log reports the size used).
* The only registry writes are the two exceptions in §3.

## 5. What the registry looks like after a fresh install (verified)

`HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\f0c47de4-c117-54e4-97d9-eb3fd2985e6c`
after the `_verify_caudit_marker` install:

```
DisplayName     = Zalo 26.11.20
DisplayVersion  = 26.11.20
InstallLocation = D:\Zalo_Data\_App\_verify_caudit_marker\_App\Zalo-26.11.20
DisplayIcon     = D:\Zalo_Data\_App\_verify_caudit_marker\_App\Zalo-26.11.20\Zalo.exe
UninstallString = D:\Zalo_Data\_App\_verify_caudit_marker\_App\Zalo-26.11.20\Uninstall Zalo.exe
QuietUninstallString = "…\_App\_staging\20261126_132246\Uninstall Zalo.exe" /currentuser /S   <-- known limitation
```

Both values in `HKCU\…\Run` are intact and correct: Zalo's own `Zalo`
(`"D:\Zalo\Zalo.exe"`, untouched) and our `ZaloRust`
(`"…\target\release\zalo-manager.exe" --autostart --minimized`).

## 6. Residue and leftovers (kept on purpose — the code never deletes)

### On `C:`

| Item | Origin | Note |
| --- | --- | --- |
| `%LOCALAPPDATA%\zalo-updater\installer.exe` | **pre-existing** (created 2026-08-14, written 2026-11-15) | Not created by this code; not touched. |
| `%LOCALAPPDATA%\ZaloMulti` | pre-existing (2026-10-15) | Not created by this code. |
| `%APPDATA%\Zalo`, `%APPDATA%\ZaloData` | pre-existing (2026-10-16) | Not created by this code. |
| `%LOCALAPPDATA%\Zalo-Rust\config.json` | this manager | Its config (expected). |
| `HKCU\…\Uninstall\{f0c47de4-…}` | Zalo's installer | Repaired (3 values) by this code. |
| `HKCU\Software\vng.zalo.pc\ImageTools` | Zalo's installer | Untouched. |
| `%TEMP%\zalo_rust_app_*` (many) | **`cargo test`** | Test scratch roots; kept per the never-delete rule. Safe for the user to delete manually. |

### Under `D:\Zalo_Data\_App` (measured at the end of this session)

| Folder | Size | Created by |
| --- | --- | --- |
| `Zalo-26.11.20` | 981.4 MB | the real install |
| `_downloads\ZaloSetup-26.11.20.exe` | 240.5 MB | the real download |
| `_staging\20261126_123714` | (renamed away / emptied) | an early install attempt |
| `_failed_20261126_123613` | 0 MB | failed smoke-test attempt |
| `_failed_20261126_123627` | 0 MB | failed smoke-test attempt |
| `_failed_20261126_123643` | 0 MB | failed smoke-test attempt |
| `_failed_20261126_123812` | 981.4 MB | failed-verify attempt |
| `_failed_20261126_124621` | 981.4 MB | failed-verify attempt |
| `_uia_probe` | 3.5 MB | the UIA detection probe |
| `_verify_empty_20261126_202059` | 2203.4 MB | verification (b) fresh install |
| `_verify_caudit_marker` | 1221.9 MB | verification (f) `C:` audit |

All of these can be deleted **by you, by hand** — the code will not delete them.

## 7. Not verified (manual steps required)

1. **Real Deep Freeze reboot test.** Freeze `C:`, update Zalo, reboot, and confirm
   the manager (and its portable config) still finds the storage drive and launches
   the managed Zalo without the "Yêu cầu cập nhật" screen. This is the core user
   scenario and can only be run on the real machine with Deep Freeze active:
   * start `zalo-manager.exe` from the storage drive,
   * open the Zalo panel, click **"Cập nhật Zalo"**, let it finish,
   * reboot with `C:` frozen,
   * confirm the managed version still launches and no update prompt appears.
2. **The exact refusal wording of Zalo's native log.** On this machine the managed
   build (`26.11.20`) is the latest the server accepts, so the refusal path could
   not be reproduced and the log phrase is unconfirmed. The marker list in
   `outdated_watch.rs` is deliberately narrow (only text that could not plausibly
   be anything but a refusal). Consequences: the log signal was verified to **read
   the real logs without a false positive**, but a positive hit was not observed.
   Manual step: reproduce an outdated build (e.g. install `24.10.1`, refuse the
   update) and read `<account>\AppData\Roaming\ZaloData\log.log`.
3. **A user-clicked Cancel mid-download and mid-install.** The cancel path and the
   "rename staging aside" behaviour are unit-tested and were exercised by failures,
   but a click at 50 % of the *download* and during the *install* was not driven
   from the GUI. Manual step: launch with `auto_update_on_outdated` on an outdated
   build and hit **"Hủy cập nhật"** at each phase.
4. **Double-click "Mở" while an update is in flight**, **shortcut with the manager
   closed**, **autostart**, and **a pipe request** — the queueing code
   (`preflight_busy` → `pending_launch`) and the single worker thread make these
   correct by construction, but the GUI interactions were not clicked through.
   Manual step: as above, then click a second account's **"Mở"** during the
   update overlay.
5. **A genuine Zalo upgrade** (installing a version *newer* than the one already on
   `_App`) was not run — only a fresh install of the current latest and a
   same-version no-op.
6. **The elevation branch.** `InstallError::NeedsElevation` (CreateProcess error
   740) was never hit — the real installer is `asInvoker`.
7. **UI visual pass at 720×480, 920×640 and 1920×1080 with 12 accounts.** The panel
   renders and compiles; the exact pixel layout was not inspected on screen.
8. **The reactive recovery leg** (stop the tracked instance → update → relaunch
   once) was not triggered end to end, because the prompt could not be reproduced
   (see #2). The individual pieces (tracked termination, update, relaunch-once
   bound) are unit-tested.

## 8. Build

* `cargo build --release` → `D:\Jetking\SEM 5\Project\Zalo Rust\target\release\zalo-manager.exe`
  (4 732 416 B, 2026-11-26 21:21). The build stamp embedded in the binary is
  `2026-11-26 21:21` UTC.
* Older builds were **not** overwritten by hand; only `cargo`'s own output path is
  used.

---

# Bug fix — the card stuck on “Đang khởi động”, Zalo never opens

**Symptom.** The account card stayed yellow on **“Đang khởi động”** forever and no
Zalo window appeared.

**Status.** Root-caused on the real machine, fixed in code (A–E), and verified with
a fresh temp account, a copy of the real profile, two accounts at once, and an
external window kill. **187 unit tests pass**, `cargo clippy --all-targets` is
**warning-free**, and the release build succeeds. What could not be reproduced on
this machine is listed in “Not verified” below.

## 9. Root causes (Step 0/1 investigation)

1. **The managed install itself is broken on disk.** `D:\Zalo_Data\_App\Zalo-26.11.20\Zalo-26.11.20\`
   still has `Zalo.exe` and `resources\app.asar`, but **every Electron/Chromium
   runtime loader is gone** (`icudtl.dat`, `v8_context_snapshot.bin`, `resources.pak`,
   the `*.dll`s, `locales\`). Launching it exits in under 700 ms with
   `[1126/204351.175:ERROR:base\i18n\icu_util.cc:232] Invalid file descriptor to ICU
   data received.` — no window is ever created. The files were removed **after** a
   good install (folder install `19:37:54`, folder mtime `20:31:47`, first ICU crash
   `20:32:01` in Zalo's own `debug.log`). `D:` is protected by **Deep Freeze**
   (`DFServ`, `DFFilter`, `C:\Program Files (x86)\Faronics\Deep Freeze`); the exact
   trigger needs the manual reboot test (see “Not verified”).
2. **Our own state machine had no way out of `Starting`.** `AccountState` was only
   `Stopped / Starting / Running`. A launch that died, or that stayed alive without a
   window, left the card yellow **forever**. There was no `Exited`, no timeout, and
   no reason on screen.
3. **We never looked at Zalo's own log, and never checked the install was
   complete.** The resolver only asked “does `Zalo.exe` exist?” — a half-deleted
   install passed, and Zalo's `debug.log` (which carries the ICU error) was never
   read.
4. **A phantom process hid the exit.** `InstanceManager::live_pids` fell back to a
   bare `process_alive(root_pid)` check, which Windows can report as *true* for a
   dead PID (PID reuse / a handle still held). A killed Zalo therefore looked alive
   forever, so the exit was never detected and nothing was logged.
5. **The UI stopped repainting while an account was up.** The repaint loop only asked
   for frames while a window was still missing, so once both accounts had windows the
   manager went idle and an **external** kill was not noticed until the next mouse
   move.
6. **A stale reason was logged.** The exit path wrote the *previous frame's* reason,
   so a real exit was recorded as “Cửa sổ đã mở”, and the health refresh appended a
   second, correct line — two contradictory outcome lines.
7. **The manager echoed its own log.** The reason reader fell back to the manager's
   own `zalo-launch.log`, which is the file the outcome is written into, producing a
   recursive `zalo: zalo: zalo:` tail.

## 10. What changed (A–E)

* **(A) Install completeness gate.** `src/app_install.rs` now defines
  `REQUIRED_RUNTIME_FILES` (8, including `resources/app.asar`) and
  `REQUIRED_RUNTIME_DIRS` (`locales`). `check_payload` returns `Complete`,
  `NoExe`, or `Incomplete { missing }`; `InstalledVersion::is_usable()` and
  `highest_usable` only ever accept a **complete** payload. `apply_best_managed`
  requires a complete copy. `rename_broken_version_aside` moves a broken folder
  aside (**rename only — never delete**). Result: the manager **refuses** to launch
  the ICU-crashing folder and says so, instead of spinning.
* **(B) A real launch state machine.** New `src/launch_health.rs` with the phases
  `Starting → Running | AliveNoWindow | Exited`, a pure `next_state`/`evaluate`,
  `NO_WINDOW_TIMEOUT = 30 s`, `STILL_NO_WINDOW_TIMEOUT = 60 s`, and `reason()`
  strings in Vietnamese. `accounts.rs` gained `LaunchRecord`,
  `AccountState::{AliveNoWindow, Exited}`, and `poll/health/reveal/clear_health/stop`.
  The card is **never** stuck: it settles on `Running`, or `Exited` with the exit
  code and the last Zalo log lines, or **“Đang chạy nhưng chưa thấy cửa sổ”** with
  **“Hiện cửa sổ”** and **“Dừng”** buttons. `stop()` is an explicit stop (no fake
  “exit” report); `clear_health()` (the **“Xong”** button) acknowledges a real exit.
* **(C) A durable launch log.** New `src/launch_log.rs` writes `zalo-launch.log`
  next to the config/exe with the exact exe path, arguments, the three environment
  redirections, and the PID of **every** launch, plus a one-time outcome line with
  the reason and the exit code. It **rotates by renaming** to `.1`, `.2`, … past
  256 KB; nothing is ever deleted or overwritten.
* **(D) Window recovery.** `src/win32.rs` gained `ensure_on_primary_monitor`
  (moves a window that intersects **no** monitor back to the primary, using
  `MONITOR_DEFAULTTONULL`), `reveal_window`, and `find_any_window_among`.
  `bring_to_front` now recentres too. This backs the **“Hiện cửa sổ”** button.
* **(E) Auto-update kept intact.** `update.rs` `do_ensure_latest` now treats “already
  current” as requiring a **complete** payload and renames a broken copy aside before
  reinstalling; `installer.rs` verifies the full runtime after an install
  (`InstallError::IncompletePayload { missing }`).

### Fixes found while verifying

* **`live_pids` no longer trusts `process_alive` alone.** A root only counts when it
  is **named `Zalo.exe` in the live snapshot** (the snapshot is the identity source
  of truth). This removes the phantom-process bug (root cause #4).
* **The UI keeps a slow poll.** While any account is tracked the UI requests a
  repaint (~150 ms while a launch resolves, 1 s once up), so an **external** exit is
  seen within ~1 s (root cause #5).
* **One correct outcome line.** The exit path no longer writes a reason from the
  previous frame; `refresh_health` writes the single canonical outcome with the real
  phase (root cause #6).
* **The reason reader never reads our own log.** It reads only **Zalo's** `debug.log`
  (custom-exe folder when the mode selects a custom exe, else the managed install),
  preferring the Chromium error line, and returns nothing when Zalo left no log
  (root cause #7).

## 11. Files changed by this fix

| File | Change |
| --- | --- |
| `src/launch_health.rs` | **New.** Pure phase machine, timeouts, `reason()`, `read_log_tail`, `tail_lines`, `chromium_error_line`. 11 unit tests. |
| `src/launch_log.rs` | **New.** Launch log with rename rotation, `format_launch`, `format_outcome`. |
| `src/app_install.rs` | `REQUIRED_RUNTIME_FILES/DIRS`, `PayloadStatus`, `check_payload`, `is_usable`, `highest_usable`, `apply_best_managed` completeness gate, `rename_broken_version_aside`; removed dead `highest_installed`; tests updated. |
| `src/accounts.rs` | `LaunchRecord`, `AccountState::{AliveNoWindow, Exited}`, `poll` (exit code + kept health), `health`, `reveal`, `clear_health`, `stop` (clears health), `live_pids` no longer trusts `process_alive`. Regression tests added. |
| `src/ui.rs` | Launch logging, `refresh_health`, `recent_reason_lines` (Zalo log only), `managed_debug_log` (custom-exe aware), launch-detail block + broken-version warning, slow-poll repaint, single canonical outcome, card actions `Reveal`/`ClearExit`. |
| `src/widgets.rs` | `CardAction::{Reveal, ClearExit}`, state-aware button row (“Mở” / “Xong” / “Hiện cửa sổ” / “Dừng” / “Tạo shortcut”), new badge colours. |
| `src/win32.rs` / `src/win32_stub.rs` | `ensure_on_primary_monitor`, `reveal_window`, `find_any_window_among`, `collect_any_proc`; `bring_to_front` recentres; stubs for non-Windows. |
| `src/installer.rs` | `InstallError::IncompletePayload { missing }`; post-install full-runtime check. |
| `src/update.rs` | `do_ensure_latest` completeness gate + broken-copy rename-aside before reinstall. |
| `src/main.rs` | Registered `launch_health`, `launch_log`. |
| `src/zalo.rs` | Test helper `make_managed` writes a complete runtime. |
| `Cargo.toml` | `Win32_Graphics_Gdi` feature (for the monitor APIs). |
| `README.md`, `UPDATE_REPORT.md` | This section. |

## 12. Verification of the fix (real, on this machine)

All runs used a **portable, isolated** config under `%TEMP%\zlr_verify` (temp only);
the real user config was never touched.

| Scenario | Result |
| --- | --- |
| Fresh temp account (`Fresh2`, `Fresh3`) | Launch recorded; state machine moved `Starting → Running → Exited` with the exit code; no stuck card. |
| **Copy of the real `TanLinh` profile** (`TanLinhCopy`, 880.5 MB) | Opened a real `Zalo` window and **stayed Running**; no spurious exit lines. |
| **Two accounts at once** (`--autostart --minimized`) | Both `Freshtest` and `TanLinhCopy` launched; **2 windows**, 16 processes; manager minimized. |
| **External window kill** | Within ~1 s the manager logged one clean line: `Zalo đã thoát ngay sau khi chạy (mã thoát -1).` (exit code −1 = terminated). |
| **Manager closed → Zalo keeps running** | *Behaviour change (SD-15, §15):* the launch is now fully detached, so closing the manager leaves Zalo running. The old "Job Object teardown killed all 16 Zalo processes" behaviour was **removed** and is no longer true. |
| **Open → close manager → reopen** | Fresh window on relaunch; both launches logged with distinct PIDs. *(Note: since SD-15, §15, reopening re-discovers the still-running Zalo rather than launching a fresh one — see §15.)* |
| Broken managed copy (`D:\Zalo_Data\_App\Zalo-26.11.20`) | The manager **refuses** to launch it (0 Zalo processes) and explains why, instead of spinning. |
| Complete managed copy (`_App\Zalo-26.11.20`, 195 files, 735.9 MB) | Correctly accepted and launched (auto-update installed it; auto-update intact). |
| Log content | Exact `exe`, `arg`, the three `env` redirections, and `pid` per launch; one outcome block per terminal event; **no** `zalo: zalo:` echo. |
| Build gates | `cargo check --all-targets` clean, **187 tests pass**, `cargo clippy --all-targets` **0 warnings**, `cargo build --release` OK. |
| Deletion guard | `no_source_file_calls_a_deletion_primitive` and `expected_deletion_helper_allowlist_is_empty` still pass — the new code only creates, writes and **renames**. |

### Leftover folders created by these tests (delete by hand — the code never deletes)

| Path | Size | Created by |
| --- | --- | --- |
| `%TEMP%\zlr_verify\` | ≈ 2.9 GB (incl. a complete managed `_App`) | the portable verification env (launch/health/log tests; two-accounts and external-kill runs) |
| `%TEMP%\zlr_verify_realroot\` | small | the “refuse the broken copy” probe against the real root |
| `%TEMP%\zlr_probe_fresh_1\`, `%TEMP%\zlr_probe_lingering\` | small | earlier Step-0 probes |
| `D:\Zalo_Data\_App\_dfprobe_*.txt` | tiny | the Deep Freeze write probe |

Everything else under `%TEMP%\zalo_rust_app_*` is `cargo test` scratch and is safe to
delete by hand as well.

## 13. Not verified (manual steps required)

1. **Deep Freeze reboot test (the core one).** Confirm the on-disk cause of the
   broken managed copy and that a **fresh install into the managed folder then
   survives**:
   * note that `D:\Zalo_Data\_App\Zalo-26.11.20\Zalo-26.11.20\` is missing every
     Electron loader (already confirmed read-only on this machine),
   * **rename** that folder aside by hand (e.g. `Zalo-26.11.20.broken`),
   * start `zalo-manager.exe`, click **“Cập nhật Zalo”**, let it reinstall (the
     manager verifies the full runtime when it finishes),
   * reboot with `C:` frozen, and confirm the managed copy is **still complete** and
     launches. If it breaks again after the reboot, the removal happens at
     shutdown/freeze-restore, which points at Deep Freeze / the update path.
   *(The 240 MB installer is no longer on disk — `D:\Zalo_Data\_App\_downloads\` is
   empty — so the reinstall has to be driven from the manager’s own update, not a
   manual NSIS run.)*
2. **Elevated vs non-elevated manager.** Launch `zalo-manager.exe` both ways and
   confirm the card, the log and the window recovery behave identically. (Both were
   exercised in the earlier update work; not re-run after this fix.)
3. **`--launch <account>` from a Desktop shortcut.** Verified once successfully; the
   `.lnk` double-click itself was not clicked in this pass.
4. **Off-screen / hidden window recovery (“Hiện cửa sổ”).** The logic
   (`ensure_on_primary_monitor`) is compiled and reasoned but a window dragged fully
   off-screen was not produced to watch it move. Manual step: drag a Zalo window
   mostly off the desktop, relaunch the account, click **“Hiện cửa sổ”**.
5. **The `AliveNoWindow` path on screen.** A tree that stays alive **and** never
   makes a window for 30 s was not held on screen; the transition is unit-tested
   (`next_state` / `evaluate`) and the buttons exist, but the exact yellow→orange
   badge change was not watched.
6. **The two GUI buttons** (“Hiện cửa sổ”, “Dừng”) and the **“Xong”** acknowledgement
   were not clicked in the UI in this pass; their handlers are wired and unit-tested
   at the manager level.

## 14. Build (after the fix)

* `cargo build --release` → `D:\Jetking\SEM 5\Project\Zalo Rust\target\release\zalo-manager.exe`
  (4 732 416 B, 2026-11-26 21:21).
* Tests: **187 passed, 0 failed** (5 dev-only scenarios `#[ignore]`d).
* `cargo clippy --all-targets` — zero warnings.

## 15. SD-15 — detached launch, re-discovery, and a compact panel

**Goal.** Two UX fixes: (1) make the Zalo panel compact by default and gate every
diagnostic behind **"Hiện nhật ký chi tiết"**; (2) stop closing Zalo when the
manager exits — launch Zalo fully detached and re-discover running instances on
startup.

**Status.** Implemented, built and verified end to end on this machine.
**200 tests pass** (was 187; +13), `cargo clippy --all-targets` is
**warning-free**, `cargo check --all-targets` is clean, and the release build
succeeds. Leftovers and unverified items are listed in §15.4.

### 15.1 Root cause

Two independent problems, both real:

* **The panel was noisy and oversized by construction.** Every poll path built
  the full diagnostic block (exe, args, env, PIDs, log path, log lines) and
  rendered it, whether or not anyone wanted it, and the log accumulated one line
  per refresh. That is what made the dialog tall and the log unreadable.
* **Zalo was tied to the manager's lifetime.** The launch used a Job Object with
  `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so when the manager exited the OS tore
  the job down and killed every Zalo it had started. Closing the manager was, by
  design, "close all my Zalo windows".

The previous report documented the second behaviour as intended (§12). It is now
**reversed on purpose** — see §15.2.

### 15.2 What changed

**Detached launch (no kill path).**

* `zalo::launch_creation_flags()` = `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS |
  CREATE_BREAKAWAY_FROM_JOB`; no pipes are ever connected.
* `spawn_with_breakaway_fallback` retries **without** `CREATE_BREAKAWAY_FROM_JOB`
  when the OS refuses a breakaway (`ERROR_ACCESS_DENIED` / `ERROR_INVALID_PARAMETER`)
  — the manager is often itself inside a job. Every other detach flag is kept.
* `RunningInstance` no longer holds a `std::process::Child`; the handle is dropped
  the moment the PID is read, so nothing the manager owns can terminate the child.
* The tracking Job Object is **kept** (it still makes **"Dừng"** exact), but it is
  created with **zero** limit flags — `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` is
  explicitly absent. `TerminateJobObject` is called only by an account's **"Dừng"**
  or by the exit path when `close_zalo_on_exit = true`.
* The old `bind_job_object` (kill-on-close) is replaced by `bind_tracking_job`.

**Re-discovery on startup.**

* `win32::{pids_by_image, process_image_path, process_command_line, pid_matches}`
  add PID-reuse-safe identity: a PID counts only when the live snapshot still
  shows it as `Zalo.exe` **and** its command line carries the account's
  `--user-data-dir`. A bare `process_alive` is never trusted.
* `zalo::find_running_by_user_data_dir` is the matcher; `InstanceManager::rediscover`
  maps each account (including QR-mode accounts, via the newest
  `sessions\<stamp>\ZaloData`) back to its live processes. When a command line
  cannot be read, the account is reported through `partial_rediscovery()` and the
  UI says detection was **partial** instead of guessing.
* `ZaloApp::rediscover_running` runs in `new`, before `apply_startup`, so a
  `--launch` / `--autostart` for an account that is already running **raises** its
  window instead of spawning a duplicate.

**Settings and exit.**

* New config fields, both `#[serde(default)]` = `false`:
  `close_zalo_on_exit` (settings checkbox **"Đóng Zalo khi thoát Manager"**) and
  `zalo_panel_show_log` (the panel's **"Hiện nhật ký chi tiết"**). No
  `schema_version` bump: purely additive.
* `eframe::App::on_exit` → `close_zalo_children_if_configured` calls
  `InstanceManager::stop_all()` **only** when `close_zalo_on_exit` is on. With the
  default the manager exits and Zalo keeps running.

**Compact panel and quiet log.**

* The panel renders name/version/size, one status line per account, the
  latest-version / `Sẵn sàng` line, the buttons, the portable note and **Đóng**.
* The whole diagnostic block is **built and rendered only when `log_open`**. The
  detailed log is a fixed-height (`min/max_scrolled_height = 200`) stick-to-bottom
  `ScrollArea` holding the last ~200 lines, with **Sao chép** and **Mở file log**
  (`open_in_explorer`).
* `launch_log::DedupeLog` collapses consecutive identical lines into `line (xN)`
  and caps the in-memory buffer (`LOG_CAP = 400`); `format_transition` is used to
  emit a line **only on a real state change** (`refresh_health`), never per poll.

### 15.3 Files changed

| File | Change |
| --- | --- |
| `src/zalo.rs` | `launch_creation_flags` / `_without_breakaway`, `spawn_with_breakaway_fallback`, `spawn_detached_command` (no kept handle), `spawn_detached`, `find_running_by_user_data_dir`, `normalize_arg`, `bind_tracking_job` (non-killing); `RunningInstance { pid, hwnd, job }` (no `Child`); `build_command` no longer uses `CREATE_SUSPENDED`. |
| `src/win32.rs` / `src/win32_stub.rs` | `pids_by_image`, `process_image_path`, `process_command_line` (ntdll class 60), `pid_matches`; stubs. |
| `src/accounts.rs` | `profiles` + `partial_rediscovery` maps, `partial_rediscovery()`, `rediscover`, `stop_all`, `newest_session_profile`; `launch` records the profile; `poll` no longer relies on a `Child`; `stop` uses the non-killing job + snapshot sweep. New tests + the ignored two-account e2e. |
| `src/config.rs` | `close_zalo_on_exit`, `zalo_panel_show_log` (`#[serde(default)]`); tests for old-config load and round-trip. |
| `src/launch_log.rs` | `DedupeLog`, `LOG_CAP`, `format_transition`; tests. |
| `src/ui.rs` | `Dialog::ZaloPanel.log` / `PanelState.log` are a `DedupeLog`; `compact_status`; the diagnostic block is gated on `log_open`; fixed-height log area + **Sao chép** / **Mở file log**; `rediscover_running`; `close_zalo_children_if_configured`; `eframe::App::on_exit`; settings checkbox; transition-only logging in `refresh_health`. |
| `src/smoke.rs` | Dropped the `instance.child.try_wait()` probe (no `Child` any more). |
| `README.md`, `UPDATE_REPORT.md` | This section; §12 behaviour reversed. |

### 15.4 Verification (this machine, isolated `%TEMP%` only)

All runs used a scratch `LOCALAPPDATA` / storage root under `%TEMP%` and a
`Zalo.exe` stand-in (a copy of `cmd.exe` that stays alive and echoes the
`--user-data-dir` argument). **The real user config and profiles were never
touched.** No `Zalo` was running on the machine before or after.

| Gate | Result |
| --- | --- |
| `cargo check --all-targets` | clean |
| `cargo clippy --all-targets` | **0 warnings** |
| `cargo test` | **200 passed, 0 failed** (1 dev-only e2e `#[ignore]`d) |
| `cargo build --release` | OK |
| Launch → close manager → Zalo still running | **PASS** (stand-in survived `Stop-Process` of the manager) |
| Reopen manager → account shows **Đang chạy**, no duplicate | **PASS** (re-discovery matched by `--user-data-dir`; still exactly 1 process) |
| **"Dừng"** stops only that account | **PASS** (two-account e2e: `acc_e2e` stopped, sibling `acc_other` survived) |
| `close_zalo_on_exit = false` (default) | **PASS** (Zalo survived a graceful manager close) |
| `close_zalo_on_exit = true` | **PASS** (Zalo closed on graceful manager close) |
| Old `config.json` without the new fields | loads with both defaulting to `false` |

**Honest notes on this pass.**

* The live checks drove the real `zalo-manager.exe` but used a **stand-in
  `Zalo.exe`**, not real Zalo (the goal forbids disturbing the user's profile).
  The mechanics proven — detached survival, re-discovery, "Dừng" isolation, the
  exit path — are the same ones real Zalo uses.
* A verification script initially reported a **false negative**: `Get-Process
  Zalo.exe` in PowerShell silently matches nothing (the process name has no
  extension). With `Get-Process Zalo` the survival and close results are as
  stated above. This is noted so the same false alarm is not repeated.
* The **compact panel layout** was verified by reading the code path and the
  config default (log hidden by default, built only when the box is ticked). The
  rendered dialog was not screenshotted; that is on screen, not in code.
* The one-shot breakaway-refusal retry is exercised only where the OS refuses a
  breakaway; on this machine the first attempt succeeded, so the fallback path is
  unit-shaped but not forced live.

### 15.5 Leftovers (delete by hand — the code never deletes)

| Path | Created by |
| --- | --- |
| `%TEMP%\zalo_live_test\` | the `Zalo.exe` stand-in + versioned folder for the live checks |
| `%TEMP%\zalo_mgr_live\` | the isolated portable manager env for the live checks |
| `%TEMP%\zalo_helper\` | the tiny arg-ignoring helper used while finding a stand-in |
| `%TEMP%\zalo_rust_redisc_e2e_*` | the ignored two-account e2e scratch |

