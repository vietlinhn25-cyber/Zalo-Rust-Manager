# Zalo-Rust — Zalo Multi-Account Manager (Rust)

A native Windows desktop application that runs **unlimited, fully-isolated Zalo PC
instances** concurrently and places their real Win32 windows neatly beside a
Zalo-styled control bar built with `eframe`/`egui`.

## Safety guarantees (enforced in code)

| Rule | Status |
| --- | --- |
| No file/folder deletion anywhere | `remove_file` / `remove_dir*` are never called |
| No junctions or symlinks | only `create_dir_all` (plain directories) is used |
| No "delete profile" button | UI offers only **"Mở thư mục"** (opens Explorer) |
| No hard-coded storage root | the user picks any folder on any drive |
| Strict path sandboxing | account names match `[a-zA-Z0-9_-]{1,40}` |
| Zero C/C++ dependencies | pure JSON config; no `rusqlite` or native libs |
| No admin rights required | everything runs under the current user's token |

### The single documented exception

There is exactly **one** place where this application removes something that
already exists, and it is not a file:

- `Tự mở khi khởi động Windows` registers the manager under
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\ZaloRust`.
- When the **last** account is un-flagged, the feature has nothing left to do, so
  the app deletes **only its own value** `ZaloRust` from that key.

Nothing else in that key or anywhere in the registry is read for writing, moved
or removed, and the key itself is left in place. No file is ever deleted, and
the account folders under the storage root are never removed.

## CLI flags

The manager accepts a small, strictly validated command line. It exists so a
Desktop shortcut or the Windows `Run` entry can open one exact account.

| Flag | Meaning |
| --- | --- |
| `--launch <account>` | Open exactly this account. The name must pass the same whitelist as the UI (`[a-zA-Z0-9_-]{1,40}`). If a manager is already running, the request is forwarded to it. |
| `--autostart` | Open every account whose `Tự mở khi khởi động Windows` box is ticked. Used by the `Run` entry. |
| `--minimized` | Only valid together with `--autostart`. Minimize the manager once every account has been opened (or a failure has been reported). |

Unknown flags, a missing flag value, or an invalid account name show a
Vietnamese error and exit **without creating any file or folder**.

## Features

- **Custom storage root** chosen via the native folder picker; remembered in
  `%LOCALAPPDATA%\Zalo-Rust\config.json`.
- **Official Zalo.exe auto-detection** — picks the largest `Zalo.exe` under the
  real `%LOCALAPPDATA%\Programs\Zalo` tree (skips the outer launcher stub, so
  auto-update keeps working). A custom path can be set manually.
- **Full data isolation** per account with `--user-data-dir` plus redirected
  `USERPROFILE` / `APPDATA` / `LOCALAPPDATA`, all pointing inside
  `<storage_root>\<name>`.
- **No reparenting** — every `Zalo.exe` window stays a normal top-level Windows
  window: **no `SetParent`, no chrome stripping**, so Minimize / Maximize /
  resize and the native Snap system all keep working. Zalo-Rust's own window is
  a standard desktop window and is never moved or resized by the manager.
- **A single `SetWindowPos` per switch** — selecting an account launches it (if
  needed) and raises its window. Nothing is moved per frame, so there is zero
  flicker and no cross-process message coupling.
- **Avatars** — auto-detects the cached Zalo avatar inside each profile, or the
  user can pick a custom image. Decoded once into an egui texture and drawn in
  the account card (never re-decoded per frame). This is read-only.
- **Smart folder filter** — internal folders (`Data`, `Local`, `Roaming`,
  `TaiLieu`, `ZaloData`, `AppData`, `Downloads`, `Documents`, `_App`) are ignored
  when scanning the storage root.
- **Zalo-styled UI** — a blue toolbar with Vietnamese system fonts and one card
  per account (avatar, status badge, controls).
- **Tạo shortcut (Desktop shortcut per account)** — writes
  `Zalo - <alias or name>.lnk` to the real Desktop. The link runs the manager
  with `--launch <account>`, so double-clicking it opens **exactly that account**.
  The shortcut is read back and verified after writing; a failure is reported
  instead of leaving a link that silently does nothing.
- **Tự mở khi khởi động Windows (per-account autostart)** — tick the box on the
  accounts that should come up after you sign in. Exactly the ticked accounts are
  opened, one after another, a few seconds apart. The window is minimized only
  after every account has been opened; if one fails, the window stays up so the
  problem is visible.
- **Zalo on the storage drive (`_App`)** — install, select and roll back official
  Zalo PC builds entirely on the same drive as your account data, so Deep Freeze
  reverting `C:` cannot trap you in Zalo's "Yêu cầu cập nhật ứng dụng" loop. See
  [Keeping Zalo on the storage drive](#keeping-zalo-on-the-storage-drive).
- **A card that never lies about the launch** — the status badge follows a real
  state machine (`Đang khởi động` → `Đang chạy` / `Đã thoát` / `Đang chạy nhưng
  chưa thấy cửa sổ`). A launch that dies shows **the exit code and the last Zalo
  log lines**; a tree that stays alive with no window (after 30 s) offers
  **“Hiện cửa sổ”** (finds the window even if it is hidden, minimized or off the
  screen, and brings it back to the primary monitor) and **“Dừng”**. **“Xong”**
  acknowledges a real exit so the card returns to `Đã dừng`. This is why the card
  can no longer sit on the yellow "Đang khởi động" forever. See
  [The launch log and the status states](#the-launch-log-and-the-status-states).
- **A launch log you can actually read** — every launch appends one block to
  `zalo-launch.log` (next to the config, or next to the exe in portable mode) with
  the exact `Zalo.exe` path, the arguments, the three environment redirections and
  the PID, plus one outcome block per terminal event with the reason and exit code.
  It rotates by **renaming** to `.1`, `.2`, … past 256 KB — nothing is ever deleted.
- **Install completeness check** — before launching, the manager verifies the
  managed copy actually has its Electron runtime (`icudtl.dat`, `resources.pak`,
  the `*.dll`s, `locales\`, `resources\app.asar`, …). A half-deleted copy is
  **refused with a clear reason** (and renamed aside) instead of crashing with no
  window, and the same check gates the "already up to date" fast path.
- **External exits are noticed** — the UI keeps a light poll while any account is
  tracked, so closing Zalo (or a crash) moves the card to `Đã thoát` within about a
  second, with the exit code.
- **Zalo outlives the manager** — accounts are launched **fully detached** (own
  process group, no pipes, no kill-capable handle). Closing Zalo-Rust leaves Zalo
  running; reopening it **re-discovers** the still-running processes by their
  `--user-data-dir` and shows `Đang chạy` again — no duplicate launch. **"Dừng"**
  still ends exactly one account's tree. A single opt-in setting,
  **"Đóng Zalo khi thoát Manager"**, restores "close everything on exit".
  See [Closing the manager and Zalo](#closing-the-manager-and-zalo).
- **A quiet, readable panel** — the Zalo panel is compact by default; all the
  technical detail (exe, args, env, PIDs, log lines) appears only when
  **"Hiện nhật ký chi tiết"** is ticked. The log records **transitions**, not
  polls, and collapses repeated identical lines with a `(xN)` counter.

## Keeping Zalo on the storage drive

### The problem this solves

Deep Freeze (and any restore-on-reboot setup) **reverts `C:` on every restart**.
A Zalo PC installed on `C:` loses its program files each reboot, and the next
launch shows *"Yêu cầu cập nhật ứng dụng"* — a loop you cannot escape. The fix is
to keep the Zalo **application** on the same persistent drive as your account
data, and to update it from the manager itself.

### What lives where

Everything the manager owns sits under your **storage root** (the folder you
picked, e.g. `D:\Zalo_Data`):

```
<storage root>\
  _App\                          <- managed Zalo, never scanned as an account
    Zalo-<version>\              <- one folder per installed version
      Zalo.exe                   <- outer launcher stub (small)
      Zalo-<version>\Zalo.exe    <- the real Zalo binary (~240 MB)
      resources\  locales\  plugins\  ...  (the rest of the install)
    _downloads\                  <- ZaloSetup-x64-<version>.exe (kept forever)
    _staging\<timestamp>\        <- work area during an install
    _failed_<timestamp>\         <- an install that failed verification (kept)
  <account folders>              <- your account data, never touched by updates
```

`_App` is on the internal ignore-list, so it is **never** mistaken for an account
folder. Per-account profile folders are never touched by an update.

### Update flow

1. The manager asks the official server for the latest x64 build with a single
   `HEAD` request to `https://zalo.me/download/zalo-pc?client_type=windows&os_version=10.0&arch=x64`.
   The version is read from the redirect's file name — **no 240 MB download is
   needed to learn the version**.
2. It checks free space on the storage drive (it wants the installer size × 3,
   stated in the UI) and downloads `ZaloSetup-x64-<version>.exe` into
   `_App\_downloads`, streaming to a `.part` file and renaming on completion.
3. It verifies the **Authenticode signature** and requires the publisher to be
   `VNG GROUP JSC`. A wrong or missing signature is refused outright.
4. It runs the installer **silently** (`/S /D=<staging>`) with `TEMP`, `TMP`,
   `LOCALAPPDATA`, `APPDATA` and `USERPROFILE` redirected into the staging
   scratch, so the installer's incidental writes land on the storage drive.
5. It **smoke-tests** the freshly installed `Zalo.exe` with a throwaway profile:
   the process tree must come up and show a real window (an error dialog fails
   the test). Only the processes it started are terminated.
6. Only after all checks pass is the staging folder renamed to `Zalo-<version>`,
   and the version becomes the one the manager launches. If any step fails, the
   new folder is renamed to `_failed_<timestamp>` and the previous version is
   kept.

You can always go back: the **"Phiên bản Zalo"** dropdown lists every installed
version, and picking one makes the manager launch it.

### Automatic pre-flight before every launch

Every launch path — the **"Mở"** button, the `--launch` shortcut, autostart, and
a forwarded pipe request — first runs a **pre-flight** so the account always opens
on a current build:

1. Resolve the executable the launch *would* use (managed version, or your
   custom path).
2. Read its **real** version (the nested Electron `Zalo.exe`'s `FileVersion`, or
   the `Zalo-<version>` folder name).
3. Ask the official server for the latest version — a `HEAD` request, cached for
   one hour. If the network is down and a cached answer exists, the cache is used.

Then one of:

* **Up to date.** Launch immediately.
* **Outdated (or nothing managed yet).** Run the full update automatically (the
  same download → verify → install → smoke → promote flow above), showing a
  modal *"Đang cập nhật Zalo lên &lt;version&gt;…"* overlay with a **"Hủy cập nhật"**
  button, then open the account on the new version.
* **Update failed (offline, bad signature, install error…).** Block *that* launch
  with a clear Vietnamese reason and offer **"Thử lại"**. The fallback
  **"Mở bằng bản hiện có"** is offered **only** when the existing version is *not*
  known to be outdated.

The switch is the config field **`auto_update_on_outdated`** (default **`true`**).
Setting it to `false` makes an outdated launch **block** with a pointer to the
manual **"Cập nhật Zalo"** button instead of updating silently. The manual
"Kiểm tra" / "Cập nhật Zalo" buttons and the version dropdown remain available.

When the latest version **cannot be determined** (offline, no cache), the manager
never blocks a launch whose version is already the highest installed one — it only
blocks when *no* usable version exists at all, or the chosen one is known outdated.

### A custom `Zalo.exe` that is older than the latest official build

If you have pointed the manager at your own `Zalo.exe` and it is **strictly older**
than the latest official build, the manager does **not** launch it. It keeps your
stored path, falls back to the newest managed version, and shows a one-time toast
explaining why. A custom path that is **the same as or newer than** the latest is
honoured as-is. An old `D:\Zalo` (for example `24.10.1`) is never auto-selected.

### Reactive safety net (Zalo's own update prompt)

Even after launching, the manager watches the new Zalo process for ~20 s. If Zalo
itself shows its *"Yêu cầu cập nhật ứng dụng"* prompt, the manager stops **only**
that tracked instance, runs the update, and relaunches the same account **once**.
If the prompt appears again the launch fails with a clear reason. The manager
**never** clicks Zalo's *"Tải bản mới"* and never lets Zalo's own updater run.

> **Detection, honestly stated.** The real Zalo window is Electron
> (`Chrome_WidgetWin_1`); its web content is **not** exposed to UI Automation on a
> normal desktop, and the window title is just `"Zalo"`. So detection is layered:
> the **primary** signal is Zalo's own **native log**
> (`<account>\AppData\Roaming\ZaloData\log.log` / `startup.log`), read as a plain
> file; the window/control text match is a secondary fallback. See
> `UPDATE_REPORT.md` for the measurements and the one phrase that stays
> *unverified*.

### The launch log and the status states

Every launch is recorded, and the card shows the true state instead of guessing.

**Status states.**

| Badge | Meaning | What you can do |
| --- | --- | --- |
| `Đang khởi động` | The process is up but no window yet (first 30 s). | wait |
| `Đang chạy` | A window exists. | `Dừng`, or switch to it |
| `Đang chạy nhưng chưa thấy cửa sổ` | The process tree is alive but no window appeared after 30 s. | **`Hiện cửa sổ`**, `Dừng` |
| `Đã thoát` | The process exited on its own (or was killed). | read the exit code / reason, **`Xong`** to acknowledge |

* **`Mở`** is only enabled when nothing is running for that account.
* **`Dừng`** ends **every** Zalo process of that account and returns the card to
  `Đã dừng` — it is an explicit stop, so it is **not** reported as an "exit".
* **`Xong`** dismisses an `Đã thoát` notice (the run is over; the card goes back to
  `Đã dừng`).
* **`Hiện cửa sổ`** searches for the account's Zalo window — including hidden,
  minimized or **off-screen** ones — restores it, and moves it onto the primary
  monitor if it intersects no monitor at all.

**The "Zalo" panel is compact by default.** It shows the app name, version and
size, one short status line per account, the latest-version / "Sẵn sàng" line, the
action buttons, the portable note and **Đóng** — nothing else. Everything
technical (the resolved `Zalo.exe` path, arguments, environment redirections,
PIDs, the `zalo-launch.log` path and its recent lines) is hidden behind the
**"Hiện nhật ký chi tiết"** checkbox and only *built* when that box is on, so there
is no per-frame diagnostic work when it is off. The checkbox state is saved to
`config.json` (`zalo_panel_show_log`). With it on, the last ~200 log lines appear
in a fixed-height, scroll-to-bottom area with **Sao chép** and **Mở file log**
buttons. The panel never grows taller than the window.

**The launch log.** One block is appended per launch to `zalo-launch.log`:

* next to `config.json` when the manager runs normally
  (`%LOCALAPPDATA%\Zalo-Rust\zalo-launch.log`), or
* next to `zalo-manager.exe` in portable mode.

Each launch block records the **exact `Zalo.exe` path**, the **arguments**
(e.g. `--user-data-dir=…`), the **environment redirections**
(`USERPROFILE` / `APPDATA` / `LOCALAPPDATA`) and the **PID**. When a launch ends,
one outcome block is appended with the reason and the exit code (for example
`Zalo đã thoát ngay sau khi chạy (mã thoát -1).`). The same detail — exe, args,
PIDs, exit code and the last Zalo log lines — is shown in the card's **“Chi tiết”**
panel and the status bar.

**The log records transitions, not polls.** A line is written when an account's
state actually changes (`Đang khởi động → Đang chạy`, `→ Đã thoát`, an error, an
update step), never on a periodic refresh. Consecutive identical lines are
collapsed into one entry with a `(xN)` counter, and the in-memory panel buffer is
capped, so the visible log stays signal rather than noise.

The file is rotated by **renaming** to `zalo-launch.log.1`, `.2`, … once it passes
256 KB, so the history is bounded but **nothing is ever deleted**.

> **Why the manager now refuses a half-deleted Zalo.** Before launching, it checks
> that the managed copy actually has its Electron runtime (below). If not, it says
> so (and renames the broken folder aside) instead of launching something that dies
> with no window.

### Install completeness check

A managed copy (`_App\Zalo-<version>\…`) is only treated as usable when the
Electron runtime is present: `Zalo.exe`, `icudtl.dat`, `v8_context_snapshot.bin`,
`resources.pak`, the Chromium DLLs, the `locales\` folder and `resources\app.asar`.
If any of those is missing — the exact state observed on this machine, where the
loaders were removed **after** a good install — the manager **refuses** that copy
with a clear reason and renames it aside (a rename, never a delete) before trying
anything else. The check also gates the "already up to date" fast path, so an
incomplete install is repaired rather than trusted.

### Config persistence across a Deep Freeze reboot

Under Deep Freeze, `%LOCALAPPDATA%\Zalo-Rust\config.json` on `C:` is wiped each
reboot — and with it the knowledge of where your storage root is. Two ways out:

* **Portable mode (recommended).** Put a `config.json` (or an empty marker file
  named `zalo-rust.portable`) **next to `zalo-manager.exe`**. When present, *all*
  state lives beside the executable. The toolbar button
  **"Chuyển cấu hình sang cạnh ứng dụng"** copies the current config next to the
  exe and creates the marker for you. It **copies** — it never moves or deletes.
* Otherwise the manager falls back to `%LOCALAPPDATA%\Zalo-Rust\config.json`, so
  existing installs keep working unchanged.

The manager shows a **persistent warning** whenever the active config path or the
executable itself is on the system drive (`C:`): under Frozen Deep Freeze both
are lost on reboot, so keep `zalo-manager.exe` **and** its `config.json` on the
persistent drive.

> The per-account **autostart** value is stored in
> `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, which is on `C:`. Under
> Frozen Deep Freeze that value is lost on every reboot. Re-enable the checkbox,
> or put a shortcut to the manager in your Startup folder on the persistent drive.

### Old versions and installers are never deleted

The manager **never** deletes a file or folder. Installed versions, downloaded
installers, and even failed staging folders are all kept. To reclaim space,
remove old `_App\Zalo-*` folders yourself — the toolbar's **"Mở thư mục _App"**
button opens the folder for you. Deleting a folder the manager is not currently
using is safe; the next version check simply reports a newer build as available.

### What the installer writes to `C:`

Zalo's own installer records two things in your user registry, regardless of
where the program files go:

* an entry under `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall`
  (shown as `Zalo <version>` in *Apps & features*), and
* `HKCU\Software\vng.zalo.pc\ImageTools`.

The manager does not create these and cannot remove them without deleting
registry data, which it will not do. Under Frozen Deep Freeze they are wiped on
reboot anyway; the program files on the storage drive are unaffected.

**Everything else the manager does lands on the storage drive.** A full update
with a `C:` audit confirmed the installer writes **no** `C:` files: `TEMP`, `TMP`,
`LOCALAPPDATA`, `APPDATA` and `USERPROFILE` are all redirected into the staging
scratch, so its temporary files appear under
`_App\_staging\<stamp>\tmp` (the size used is logged). No
`%LOCALAPPDATA%\Programs\Zalo` folder is created, and the pre-existing
`%LOCALAPPDATA%\zalo-updater\installer.exe` is never touched.

### The two sanctioned registry exceptions

The manager contains exactly **two** deliberate registry writes, both narrow and
documented in code:

1. **Its own autostart value** `HKCU\...\Run\ZaloRust` (plus the ability to remove
   *only that value*). It never touches Zalo's own `Zalo` Run value.
2. **A repair of Zalo's `Uninstall` key.** After a staging install is promoted,
   Zalo's installer has left `UninstallString`, `InstallLocation` and `DisplayIcon`
   pointing at the *staging* folder, which is renamed away and no longer exists.
   The manager rewrites **only those three values** to the final
   `_App\Zalo-<version>` path — and **only** when the current values already point
   inside your storage root's `_App`. Every other value in that key is left
   untouched.

A known limitation: Zalo's `QuietUninstallString` also points at the deleted
staging folder, but the specification permits rewriting only those three values,
so it is **left as-is** and noted here rather than silently changed.

### Troubleshooting

| Symptom | What to do |
| --- | --- |
| Version check fails ("Không kết nối được…") | You are offline or a proxy blocks `zalo.me`. The manager keeps working with the version you already have. |
| Download is refused as "không nằm trong danh sách chính thức" | A redirect left the official `zalo.me` / `zadn.vn` domains. Retry; if it persists, VNG changed its CDN — use **"Dùng file ZaloSetup có sẵn"**. |
| Signature check fails | The file is not signed by `VNG GROUP JSC`. Delete the downloaded `.exe` yourself and retry, or use a file you downloaded from `zalo.me` directly. |
| "Không đủ dung lượng…" | Free space on the storage drive; the UI states how much is needed. |
| The installer demands elevation | The app reports it and, as a last resort, re-launches it through UAC. Note the redirected environment may be lost in that case. |
| Zalo shows *"Yêu cầu cập nhật ứng dụng"* | The manager already updates before launching and reacts if Zalo still complains. If it persists, use **"Kiểm tra"** then **"Cập nhật Zalo"** in the Zalo panel, and check the panel log. |
| Update finished but a running account still uses the old version | Expected: the manager never swaps files under a running account. Close and reopen that account. |
| Card says **"Đang chạy nhưng chưa thấy cửa sổ"** | The Zalo process is alive but made no window after 30 s. Click **"Hiện cửa sổ"** to find and restore it (even hidden/off-screen), or **"Dừng"** and update Zalo. |
| Card says **"Đã thoát"** | Zalo exited on its own right after launch. The exit code and the last Zalo log lines are in the card's **"Chi tiết"**; check `zalo-launch.log`. A missing/half-deleted managed copy is refused with its own message — reinstall through **"Cập nhật Zalo"**. |
| Zalo keeps running after I close Zalo-Rust | Intended. The manager launches Zalo detached and does not own it. To make closing the manager close Zalo too, enable **"Đóng Zalo khi thoát Manager"** in **Cài đặt**. |
| Reopening the manager shows an account as **"Đang chạy"** without me starting it | Intended. The manager re-discovered the Zalo still running from the previous session by its `--user-data-dir`. Use **"Dừng"** on that account to end it. |
| The Zalo panel says detection was **partial** | A running Zalo's command line could not be read (it is elevated or protected), so the manager matched it by exe path only and says so instead of guessing. |
| A managed version is refused as incomplete | The manager found missing Electron runtime files in that `_App\Zalo-<version>` folder (the state Deep Freeze / a partial delete leaves). It is renamed aside; run **"Cập nhật Zalo"** to reinstall it. |


## Closing the manager and Zalo

Zalo is started **fully detached** from Zalo-Rust: a separate process group with
no inherited pipes, no console, and no handle from the manager that can take it
down. Each managed tree is still tracked with a Windows **Job Object**, but that
job deliberately has **no** `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so closing the
job handle can never end a process.

The consequence is the opposite of the old behaviour:

> **Closing Zalo-Rust leaves Zalo running.** The manager is a launcher and a
> monitor, not the owner of your chats.

When you reopen the manager it *re-discovers* the Zalo processes that are already
running by matching each account's `--user-data-dir`, so their cards show
**`Đang chạy`** immediately and no account is started twice. (Accounts left in QR
mode are matched through their newest ephemeral session directory.) If a command
line cannot be read for some process, the manager says detection was *partial*
rather than guessing.

**"Dừng"** on one account still ends exactly that account's whole process tree —
and nothing else. Other accounts keep running.

### "Đóng Zalo khi thoát Manager"

If you *do* want the manager to close Zalo when it exits, turn on
**"Đóng Zalo khi thoát Manager"** in **Cài đặt**. It is **off by default**, and it
is the only setting that makes the manager terminate Zalo on exit. The choice is
saved to `config.json` (`close_zalo_on_exit`).

### Elevation

Managed `Zalo.exe` instances inherit the manager's elevation level. If you start
Zalo-Rust as Administrator, every Zalo window it opens is elevated too. For
day-to-day use, start it normally. The single-instance channel is secured with a
per-user descriptor, so a shortcut started at the user's normal level can still
reach an elevated manager run by the same user — and no other account on the
machine can talk to it at all.

## Build

```powershell
# one-time: Rust toolchain
winget install Rustlang.Rustup

# release binary + standalone installer (auto-installs Inno Setup 6 if missing)
.\build_installer.ps1
```

The build needs a linker and a resource compiler, both supplied by the same
toolchain:

- **MSVC** (recommended): `rustup default stable-x86_64-pc-windows-msvc` plus
  Visual Studio Build Tools with the C++ workload. `rc.exe` comes from the
  Windows SDK.
- **GNU**: a complete `mingw-w64` binutils. A self-contained Rust toolchain whose
  bundled `dlltool`/`windres` is incomplete cannot link, so use a full install.

Outputs:

- `target\release\zalo-manager.exe` — the application
- `dist\Zalo-Rust-Setup.exe` — the standalone installer

## Layout

```
src/
  main.rs          entry point, CLI parsing, single-instance forwarding, icon
  cli.rs           strict command-line parser (+ tests)
  config.rs        JSON configuration (accounts, storage root, autostart, managed Zalo)
  portable.rs      portable mode: config beside the exe, system-drive warning
  app_install.rs   _App layout, version parse/compare, staging promote/rename-aside,
                   install completeness check (Electron runtime files)
  update.rs        update worker: version check, download, install, smoke, rollback
  launch_health.rs pure launch state machine (Starting/Running/AliveNoWindow/Exited)
  launch_log.rs    zalo-launch.log (exe/args/env/PID + outcome), rename rotation,
                   DedupeLog (consecutive-duplicate collapsing for the panel)
  net_winhttp.rs   WinHTTP (HEAD + streaming download), allow-listed redirects
  signature.rs     Authenticode verification, publisher-CN gate
  installer.rs     silent `/S /D=` invocation, redirected env, leftover cleanup
  smoke.rs         post-install launch verification
  paths.rs         whitelist validation, safe directory creation, folder filtering
  shortcut.rs      Desktop .lnk creation/verification, filename sanitizer
  autostart.rs     HKCU\...\Run value, Task Manager ("StartupApproved") state
  autostart_plan.rs delayed, retrying, one-at-a-time startup plan (worker thread)
  ipc.rs           per-user named pipe: forwarding a launch to the running manager
  avatar.rs        pure-Rust avatar decoding + cached egui textures
  wdir.rs          read-only working-directory helpers
  zalo.rs          Zalo.exe resolution (custom / managed / auto), detached isolated
                   launching, re-discovery by --user-data-dir, tracking Job Object
  win32.rs         HWND discovery, window raising/recovery, single-instance mutex, pipe DACL,
                   process image/command-line queries, PID-reuse-safe tree matching
  win32_stub.rs    non-Windows stubs so `cargo check` works off Windows
  accounts.rs      account lifecycle, instance tracking, launch policy, health, tiling
  ui.rs            eframe/egui application
  ui_theme.rs      colors + Vietnamese fonts
  widgets.rs       account cards (avatar, status badge, controls)
tests/
  cli_scenarios.rs dev-only, #[ignore]d end-to-end scenarios (scratch-only)
installer/
  zalo_rust.iss    Inno Setup 6 script
build_installer.ps1
```

## Configuration file

`%LOCALAPPDATA%\Zalo-Rust\config.json` (or, in **portable mode**, `config.json`
next to `zalo-manager.exe`):

```json
{
  "storage_root": "E:\\ZaloData",
  "zalo_exe_path": null,
  "zalo_app_mode": "auto",
  "zalo_version": null,
  "update_check_enabled": true,
  "auto_update": false,
  "last_update_check": null,
  "close_zalo_on_exit": false,
  "zalo_panel_show_log": false,
  "accounts": [
    {
      "name": "acc_work",
      "alias": "Công việc",
      "require_qr_every_launch": false,
      "autostart": true
    }
  ],
  "schema_version": 1
}
```

Every field added for the managed-Zalo feature is `#[serde(default)]`, so a
configuration written by an earlier build loads unchanged:

* `zalo_app_mode` — `"auto"` (prefer a managed `_App` copy, fall back to a custom
  path, then auto-detect) or `"custom"` (always use `zalo_exe_path`).
* `zalo_version` — the selected installed version, e.g. `"26.11.20"`.
* `update_check_enabled` — run the background version check (default `true`).
* `auto_update` — install a newer build automatically (default `false`; never
  runs while accounts are open).
* `last_update_check` — Unix seconds of the last successful check.
* `close_zalo_on_exit` — close every Zalo the manager started when the manager
  exits (default `false`; Zalo otherwise keeps running).
* `zalo_panel_show_log` — whether the Zalo panel shows the detailed log
  (default `false`; the compact panel is the default view).

`autostart` defaults to `false`, so a configuration written by an earlier build
loads unchanged.

### If the file is damaged

A `config.json` that exists but cannot be parsed is **copied to
`config.json.unreadable` before anything else happens**, and the app then starts
with a fresh, empty configuration. The copy is additive — the original is never
removed or renamed — so a hand-edited mistake can always be recovered by hand.

A leading UTF-8 BOM is tolerated on purpose: Notepad and PowerShell's
`Set-Content -Encoding UTF8` both add one, and without this the accounts would be
silently discarded.

## Development-only escape hatches

Three environment variables exist **only** so the automated scenarios in
`tests/cli_scenarios.rs` can run without touching the real machine. They are not
part of the supported interface:

| Variable | Effect |
| --- | --- |
| `ZALO_RUST_DESKTOP_DIR` | Write shortcuts into this folder instead of the real Desktop. |
| `ZALO_RUST_RUN_KEY` | Use this `HKCU` sub-key instead of `...\CurrentVersion\Run`. |
| `ZALO_RUST_STARTUP_APPROVED_KEY` | Use this sub-key instead of `...\StartupApproved\Run`. |
| `ZALO_RUST_UPDATE_PROBE` | Run the real version check headlessly, write `check.txt` into this folder, and exit. Used to verify the network path. |
| `ZALO_RUST_UPDATE_INSTALL` | Drive the whole real install pipeline headlessly into this storage root, then exit. Used to verify the install path. |

Run those scenarios with:

```powershell
cargo test --test cli_scenarios -- --ignored --nocapture
```

They write only into a unique `%TEMP%` scratch directory, never touch the real
`Run` key or the real Desktop, never launch a real `Zalo.exe`, and delete
nothing — not even their own scratch directory.
