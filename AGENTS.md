# PROJECT KNOWLEDGE BASE

**Release line:** v0.5.0 (package, Cargo and Tauri metadata all report `0.5.0`)
**Work branch:** `feat/self-hosted-pack` (off `main`)

## OVERVIEW

Windows-focused Tauri 2 desktop launcher for the Project Zomboid “13th Pandemic” modpack. Since v0.5.0 the launcher installs the pack itself from the server owner's static HTTPS site (signed channel → manifest → content-addressed zstd packs fetched with HTTP Range), into a launcher-owned **install root** that mirrors the old Workshop item layout, and updates itself with `tauri-plugin-updater`. The Steam Workshop item is only a migration source. The React 19/Vite frontend owns UI state and IPC calls; the Rust 2021 backend owns install-root trust, sync, Steam/PZ discovery, filesystem work, process launch and lifecycle events. `src-tauri/` is a Cargo workspace: the launcher plus `crates/pack-core` (format, no Tauri) and `crates/pz13p-publish` (owner CLI). Design and deviations: `docs/superpowers/specs/2026-11-10-self-hosted-pack-design.md`.

## STRUCTURE

```text
./
├── index.html                 # Vite/Tauri frontend document
├── src/
│   ├── main.tsx               # React.StrictMode bootstrap
│   ├── app.tsx                # App: state, IPC calls, event listeners, status maps, self-update
│   ├── native-errors.ts       # NATIVE_ERROR_CODES + parseNativeError ("[E_CODE] message")
│   ├── components/            # presentational: ActionButton, PathRow, SettingsPanel, SettingsSection,
│   │                          #   SettingsIcon, FirstRunPanel, SyncProgressPanel, LauncherUpdateBanner,
│   │                          #   PrimitiveShowcase (dev adapters)
│   ├── app.css                # launcher styles
│   ├── app.test.tsx, native-errors.test.ts # Vitest + Testing Library (mocked @tauri-apps + plugins)
│   └── setupTests.ts, types/  # jsdom setup and type shims
├── qa/preview.html, preview.tsx # dev-only browser preview with simulated IPC (?state=…, not shipped)
├── publisher/                 # owner kit: publish.bat (CRLF), publish.example.toml, Caddyfile.example
├── src-tauri/                 # Cargo workspace root (members = default-members = ".", crates/*)
│   ├── crates/pack-core/      # format types, path rules, limits, hashing, ed25519 signing, codec, plan
│   ├── crates/pz13p-publish/  # CLI: keygen, publish, launcher, prune, verify
│   ├── src/main.rs            # Tauri command wrappers, native_task, require_confirmation, plugins, builder
│   ├── src/ipc_error.rs       # ErrorCode, BackendError::code(), CommandError "[E_CODE] message"
│   ├── src/distribution.rs    # include_str!(distribution.json): base_url, channel, pack_public_keys (1-4)
│   ├── src/updater_config.rs  # updater/distribution consistency rules + staging-key denylist (also in build.rs)
│   ├── src/install/           # install-root commands: root validation, Workshop import, progress
│   │                          #   throttle, OperationSlot, prepare_self_update probe
│   ├── src/sync/              # sync engine: http, scan, fetch, commit, state (.pack/), estimate
│   ├── src/roots.rs           # trust boundary: trusted_pack/cleanup/maintenance_root, Anchors, open_path
│   ├── src/paths.rs           # PackRoot (sole owner of the pack layout), reparse-safe fs helpers, long paths
│   ├── src/discovery.rs       # Steam registry (cfg(windows)), libraries, Workshop and PZ discovery
│   ├── src/maintenance.rs     # Confirmed token; restore, Delete Data, Delete Everything orchestration
│   ├── src/lock/              # maintenance.lock, PZ-running guard, Delete Everything phase marker
│   ├── src/optimization/      # Apply, status, restore, pending recovery (manifest/owner/backups)
│   ├── src/cleanup.rs         # Data-folder clear plan and execution
│   ├── src/launch.rs          # Play gating (channel check, ensure_playable), session lease and watcher
│   ├── src/steam.rs           # launch argv, Steam bootstrap/spawn (no pack knowledge)
│   ├── src/archive.rs, archive_limits.rs # Launcher.xml ZIP validation/staging and parser guard
│   ├── src/settings.rs, error.rs # preferences v2 (+ installRoot); BackendError kinds
│   ├── src/safety_tests/, configuration_tests.rs # tempfile-only native tests
│   ├── tests/fixtures/error-codes.json # shared error-code list (Rust + Vitest)
│   ├── distribution.json      # update host, channel, pack public keys (staging values committed)
│   ├── build.rs               # fails the build on an inconsistent/insecure updater config or, in
│   │                          #   release builds, on the committed staging keys / http URLs
│   ├── tauri.conf.json        # dev/build/window/CSP/bundle (NSIS only)/plugins.updater
│   └── capabilities/default.json # core:default, dialog:allow-open, dialog:allow-confirm,
│                              #   updater:default, process:allow-restart
├── docs/                      # hosting-windows.md (setup + messages), publishing.md (owner jobs, keys,
│                              #   rotation, disaster runbook), qa/, audit, superpowers specs/plans
├── scripts/third_party_notices.py # regenerates THIRD_PARTY_NOTICES.md (Rust + JS licences)
├── THIRD_PARTY_NOTICES.md     # third-party packages and licences (launcher and publisher)
└── root tooling               # Bun, TypeScript, ESLint, Vite, Nix/direnv
```

## WHERE TO LOOK

| Task | Location | Notes |
| --- | --- | --- |
| Change UI states or controls | `src/app.tsx`, `src/components/` | Status is `not_installed`, `checking`, `needs_update`, `needs_repair`, `updating`, `ready`, `playing`, or `waiting` (after `found: false`, until the real `found: true` end; the main button is natively disabled while waiting). Status starts as `checking`; while the install state is unknown the main button reads `Checking...`, after a failed `get_install_state` `Unavailable` (with Refresh and the alert), never `Install`. All frontend logic (state, IPC, listeners) is in `app.tsx`; `src/components/` holds presentational components only. |
| Change frontend/native IPC | `src/app.tsx`, `src-tauri/src/main.rs`, native modules | Keep command names, payload fields, event names and error codes synchronized. |
| Install root, import, self-update probe | `src-tauri/src/install/`, `roots.rs`, `settings.rs` | `root.rs` holds the shape/forbidden-root rules (`windows_shape` is host-independent and unit-tested on Linux). |
| Sync engine | `src-tauri/src/sync/` | Only touches paths listed in an old/interrupted/target manifest. |
| Release format, publisher | `src-tauri/crates/pack-core/`, `crates/pz13p-publish/`, `publisher/` | The launcher and publisher share `pack-core`; never fork the format. |
| Update host / keys / updater | `src-tauri/distribution.json`, `tauri.conf.json` `plugins.updater`, `updater_config.rs`, `build.rs` | `build.rs` refuses a mismatch, and in release builds the staging keys/URLs (`STAGING_PACK_PUBLIC_KEYS`, `STAGING_UPDATER_KEY_LINES`). Handover table: `docs/publishing.md` §6a. |
| Detect Steam/Workshop or PZ | `src-tauri/src/discovery.rs`, `src-tauri/src/roots.rs` | Registry lookup is `cfg(windows)` with a non-Windows stub. The Workshop item is now only a migration source. |
| Change pack paths | `src-tauri/src/paths.rs` (`PackRoot`) | The only non-test launcher file that spells `mods/13thPandemic/...`. |
| Change launch behavior | `src-tauri/src/launch.rs`, `src-tauri/src/steam.rs` | Channel check → `prepare_play_session` (lock, guards, `ensure_playable`, settings, recovery, cachedir) → `steam::launch` → watcher. |
| Change optimization/cleanup | `src-tauri/src/optimization/`, `maintenance.rs`, `cleanup.rs`, `lock/` | All use the manifest-owned safety contract below. |
| Change Tauri permissions/CSP | `src-tauri/capabilities/default.json`, `src-tauri/tauri.conf.json` | `updater_config` tests pin the five capabilities and the CSP. |
| Change dev/build integration | `vite.config.ts`, `src-tauri/tauri.conf.json` | Vite port is fixed at `1420`; Tauri expects `../dist`. |
| Add or update tests | `src/app.test.tsx`, `src/native-errors.test.ts`, `src-tauri/src/safety_tests/`, `src-tauri/src/sync/tests.rs`, `src-tauri/src/install/tests.rs`, `src-tauri/crates/pz13p-publish/src/tests.rs`, unit `mod tests` | Frontend tests mock Tauri APIs/events/plugins; native tests use temporary fixtures, a local `tiny_http` range server and (TLS tests in `sync/http.rs`) a loopback rustls server with a throwaway `rcgen` CA only. `sync::tests::publisher_output_syncs_byte_exact_through_the_launcher_engine` runs the real publisher (dev-dependency) into the launcher's sync engine. |
| Owner/player docs | `README.md`, `docs/hosting-windows.md`, `docs/publishing.md`, `THIRD_PARTY_NOTICES.md` | Update with any user-visible change; regenerate the notices when dependencies change. |
| Manual Windows QA | `docs/qa/windows-smoke-checklist.md`; numbers in `docs/qa/v0.5.0-e2e-evidence.md` | What automated Linux runs cannot prove. |

## CODE MAP

Symbol | Location | Role
--- | --- | ---
`App` | `src/app.tsx` | Launcher state, controls, IPC calls, event listeners, launcher self-update banner.
`get_install_state`, `choose_install_root` | `main.rs` → `install/` | Install-root state; choose/validate/create/store the root.
`check_pack_update` | `main.rs` → `install` → `sync::check_update` | Read-only channel check + download estimate (10 s, no retries); never an error when offline; a corrupt `installed.json` reads as no release + `needsRepair`.
`sync_pack`, `verify_pack`, `cancel_sync` | `main.rs` → `install::run_sync` → `sync::sync` | Install/update, full-rehash repair, cancel (one `OperationSlot` per process).
`import_workshop` | `main.rs` → `install/import.rs` | One-time copy of the Workshop item into the install root.
`prepare_self_update` | `main.rs` → `install::prepare_self_update` | Native busy/game probe called right before the updater's `install()`.
`auto_detect`, `open_workshop`, `open_path`, `resolve_game_root` | `main.rs` → `discovery.rs`, `roots.rs` | Detection and opening folders (canonical roots only). The UI no longer calls `auto_detect` or `open_workshop`.
`play` | `main.rs` → `launch::play` | Channel check → `prepare_play_session` → `steam::launch` → `pz-session-launched` → watcher → `pz-session-ended`.
`apply_optimizations`, `get_optimization_status` | `main.rs` → `optimization/` | Archive Apply and status.
`restore_optimizations` | `main.rs` → `maintenance.rs` | Rollback boundary Delete Everything uses; the UI calls it directly only for the old Workshop copy ("Restore original game files on the old Workshop copy").
`delete_data`, `delete_everything` | `main.rs` → `maintenance.rs` | Native confirmation produces `Confirmed`, then `*_at_path` runs on `spawn_blocking`.
`get_launcher_settings`, `set_launcher_settings` | `main.rs` → `settings.rs` | Per-root preferences under the maintenance lock.
`PackRoot` | `paths.rs` | `pack_dir`, `data_root`, `archive_path`, `launcher_root`, `backup_root`, `sync_state_root`, `manifest_file`, `settings_key`.
`MaintenanceLock`, `ensure_no_interrupted_delete_locked` | `lock/mod.rs` | Per-root OS lock and the single interrupted-delete guard.
`Bundle` | `archive.rs` | Snapshot, validate and stage `Launcher.xml`.
`ErrorCode`, `CommandError` | `ipc_error.rs` | The IPC error contract.

## SAFETY CONTRACT

Paths below use `<root>` for the configured install root (default `%LOCALAPPDATA%\\13thPandemic`). The layout under it is the old Workshop item's layout plus `<root>\\.pack\\`.

- One configurable release: `play` argv is `-applaunch`, `108600`, optional `-agentlib:zbNative`, `--`, then `-cachedir=<root>\\mods\\13thPandemic\\Zomboid`, `-connect=13thpandemic.mywire.org`, `-port=16261`. Omit both agent tokens when disabled (default). Play reads the saved agent flag natively.
- **Trust anchor.** The configured install root (settings key `installRoot`) replaces the detected Workshop item. The IPC field stays `workshopPath` and carries the install root. `roots.rs`: `trusted_pack_root` (configured root only) for Apply, get/set settings and Play; `trusted_cleanup_root` for Delete Data and Delete Everything (configured root; if the settings file is unreadable with `InvalidSettings` only, `defaultInstallRoot` when it holds `.pack\\installed.json`); `trusted_maintenance_root` for `get_optimization_status` and `restore_optimizations` (the same plus the detected Workshop copy). The Workshop copy is trusted **only** for status and restore; Delete Data / Delete Everything never accept it (they would wipe the saves the import carries). `open_path` accepts only the canonical Game, install, or Data root. Sync, import and Apply fail closed on unreadable settings.
- **Install root rules** (`install/root.rs`): absolute, local fixed drive (`GetDriveTypeW == DRIVE_FIXED`; UNC, device, removable and network refused), not a drive root, no `.`/`..`, no links/junctions on the chain (re-checked after creation; canonical result must equal the resolved path), Windows-safe names (no trailing dot/space, `<>:"/\|?*`, control chars, reserved device names incl. superscript-digit `COM¹`-style, `COM0`/`LPT0`, `CONIN$`/`CONOUT$`; no empty components in `\\?\` paths), no overlap either way with any Steam library, the Game root or the Workshop item, not under Program Files, `SystemRoot`/`windir`, OneDrive or cloud-sync folders (`OneDrive*`, `Dropbox`, `Google Drive`, `My Drive`, `iCloudDrive`). A candidate must be empty, an existing launcher install, or the configured root. The configured root can be replaced only while missing or empty (empty folders and a bare `Launcher\\maintenance.lock` allowed). `sync` never creates a root: the command layer validates, creates, re-validates, then syncs; a deleted configured root is recreated that way.
- Required ZIP source: `<root>\\mods\\13thPandemic\\Launcher.xml` (shipped in the pack). No legacy source fallback for Apply. `archive.rs` snapshots and validates all entries, maps `Launcher/ProjectZomboid/**` to Game root, the selected `Launcher/Allocation/<N>GB/ProjectZomboid64.json` to Game root JSON, and other regular non-preset files relative to `Launcher/`. Exclude unselected presets. Reject unsafe paths, links, reparse attributes, duplicate destinations, malformed presets and file/directory conflicts. Stored/Deflate only; 100,000-entry and 32-GiB compressed/expanded limits.
- Backups are outside the Data Folder at `<root>\\mods\\13thPandemic\\Launcher\\backup\\ProjectZomboid`.
- The manifest is `<root>\\mods\\13thPandemic\\Launcher\\optimizations.json`; it records normalized relative paths, source hashes, destination identity, and whether each file was created or overwritten.
- The integrity sidecar `<root>\\mods\\13thPandemic\\Launcher\\optimizations.owner` holds the SHA-256 of the exact serialized manifest bytes written by Apply plus an independent copy of the full manifest. Missing, unsafe, or mismatched sidecars fail closed. This is corruption/tamper detection, not protection against a privileged attacker able to rewrite both files.
- Reserved launcher state under `Launcher\\` (never user data, never touched by cleanup or sync; manifests may not list `mods/13thPandemic/Launcher/**`): `maintenance.lock`, `optimizations.json`, `optimizations.owner`, `optimizations.pending.json` / `optimizations.pending.tmp` and owner temps, `delete-everything.json` / `delete-everything.tmp`, and `backup\\`. Sync state lives in `<root>\\.pack\\` (`installed.json`, `index.json`, `manifests\\`, `staging\\`, `journal.log`, `import\\`).
- Every maintenance entry point, preference read/write, sync, verify, import and Play takes the per-root `maintenance.lock` (opened without following reparse points); contention is `MaintenanceBusy` (`E_BUSY`). Each acquisition refuses with `GameRunning` while `ProjectZomboid64.exe` runs; Play reports the same condition as `GameAlreadyRunning`. Play holds the lock from cachedir setup until the session ends (kept after `found: false`). Sync rechecks `GameRunning` right before its commit. Apply, import and `prepare_self_update` also take the detected Workshop copy's lock first (order: Workshop, then install root), which creates `<workshop>\\mods\\13thPandemic\\Launcher\\maintenance.lock` in the Workshop copy. The settings store takes its own `launcher-settings.lock` in the app config directory (no reparse following), waiting up to 5 s (`SETTINGS_LOCK_WAIT`) before `MaintenanceBusy`.
- Delete Everything durably records `clearing_data` / `data_cleared` in `delete-everything.json`. While it exists, Apply, status, settings writes, Play, sync, `restore_optimizations` and Delete Data refuse; only retrying Delete Everything resumes. A v0.4 marker on the **Workshop** copy cannot be resumed by v0.5.0 (Delete Everything no longer accepts it): Apply and import refuse with `E_WORKSHOP_DELETE_INTERRUPTED` naming the marker; recovery is finishing it with v0.4.x or deleting the marker, after which applied optimizations are reported for restore.
- NS-1 fail-closed rule: a pending manifest without its owner sidecar, while backups exist, is never discarded. Status, Apply, Play, restore and both Delete commands refuse with a message naming the kept backup folder, the pending manifest and the manual recovery: Steam “Verify integrity” (restores overwritten files only), then delete the files the pending manifest lists as `created`, then delete the pending manifest and the backup folder, then Refresh. Pending state with no backups is discarded (files it created stay orphaned; same as earlier releases).
- Apply is idempotent for an unchanged source. If archive bytes or the selected allocation change while a manifest exists, Apply refuses (`SourceChanged`) until Delete Everything's automatic restore. Apply on the install root refuses while the Workshop copy has applied, pending or half-cleaned optimization state (`E_WORKSHOP_OPTIMIZED`) or is reached through a link (`E_WORKSHOP_LINKED`), so two roots never own the same Game files.
- Delete Everything's full restore restores every manifest-owned overwritten file from its verified backup and removes every manifest-owned file that Apply created. It never removes unrelated Game-folder files; after success, remove the manifest and backup set so the next Apply creates a fresh snapshot.
- `delete_data` clears the Data Folder contents except the complete `Lua` folder, complete `Mods` folder, and `options.ini`, matched case-insensitively. The Data Folder root remains. It resolves the Game root only when pending recovery needs it.
- `delete_everything` clears all Data Folder contents, then performs the same full optimization undo in the Game Folder. It never deletes unrelated Game-folder files or install-root contents outside Data. Both cleaners preserve the required top-level Launcher.xml outside Data. Old nested archives inside Data are still deleted; cleanup scope is not broadened.
- **needsRepair.** When `installed.json` exists, both Delete commands set `needsRepair` in it **before** deleting anything (crash-safe), under the maintenance lock; Delete Everything does so before writing its phase marker, so a failure there never leaves a marker behind. `get_install_state` and `check_pack_update` report it; Play refuses with `E_NEEDS_REPAIR` online and offline; only a finished `sync_pack`/`verify_pack` commit (or the up-to-date path) clears it. Nothing is created when nothing is installed.
- **Corrupt install state.** An unparsable, wrong-format or oversized `.pack\\installed.json` is `Refused(E_STATE_CORRUPT)` from the strict reader (Play: the message names the file and the recovery: Verify files/Install, else rename or delete the file, then Verify files). Status (`get_install_state`, `check_pack_update`) reads it as "no known release, `needsRepair: true`" (the UI offers Install), `mark_needs_repair_locked` treats it as already needing repair (both Deletes still run), and `sync_pack`/`verify_pack` rebuild it: no installed manifest (so no deletes), mode forced to Verify (full re-hash), the bad file copied to `installed.json.corrupt`, the commit writes a fresh state. I/O errors still fail.
- `Delete Data`, `Delete Everything` and `restore_optimizations` are confirmed inside their native command boundary with `tauri-plugin-dialog` before mutation. Every destructive native entry point requires a `maintenance::Confirmed` value, which production code obtains only from `require_confirmation`'s dialog answer (`for_test()` is `cfg(test)`). `maintenance::confirm(bool)` is `pub(crate)`, so this is a convention enforced by review, not by the compiler: never call `confirm` anywhere except on a dialog result. Cancellation or dialog errors perform no mutation. The capability keeps `dialog:allow-open` and `dialog:allow-confirm`.
- Game and install/Workshop roots must not overlap; root choice, Apply, restore, recovery and status all reject overlap.
- Settings: `get_launcher_settings({ workshopPath })` and `set_launcher_settings({ workshopPath, useAgent, allocationGb })` return `{ useAgent, allocationGb }`. Persist in Tauri app config `launcher-settings.json` (`{ version: 2, installRoot?, installations }`; a v1 file is upgraded on the next save), guarded by `launcher-settings.lock` (normally both in `%APPDATA%\\com.administrator.tauri-app`), keyed by `PackRoot::settings_key()` (canonical identity, lower-cased on Windows), outside cleanup. Unknown version, v1 with `installRoot`, empty/relative `installRoot`, unknown fields, corrupt JSON and `allocationGb: 0` fail closed for reads and writes (file untouched). Import copies the Workshop key's entry to the root key unless one exists. Agent defaults off; RAM defaults null. RAM dropdown has no Automatic option, uses valid archive presets, clears stale choices, and blocks Apply until selected. Play and Apply payloads stay unchanged; native code reads saved settings.
- Optimization status adds `available_allocations: number[]`. New manifests add optional archive hash/allocation identity without invalidating v0.3.0 manifests or owner proofs; restore never depends on source existence.
- Missing or malformed optional archives clear RAM and disable Apply, but must not block Play or saving the agent preference. Corrupt preference storage still fails closed for preferences but never blocks cleanup on the trusted cleanup root. ZIP/ZIP64 directory counts are bounded before parser index allocation.
- `archive_limits.rs` guards the pinned ZIP parser's candidate seeks, poisons the reader after any unchecked end-record attempt, and checks parsed directory identity/count. Reuse verified metadata during staging; never add an unrestricted second parser. Bound central metadata to 64 MiB and ZIP64 extensions to 64 KiB. Keep fallback/comment/ZIP64 and limit-boundary regression tests as dependency-upgrade gates.
- Safety command payloads are exactly `{ workshopPath }`: `get_optimization_status`, `restore_optimizations`, `delete_data`, and `delete_everything`.
- Validate trusted roots and normalized relative paths; reject traversal, absolute manifest paths, and reparse points/junctions. Do not use shell-based filesystem mutation. Install-root mutations go through the `paths.rs` reparse-safe helpers (ensure → act → ensure); Windows paths are built component by component as verbatim `\\?\` long paths. Residual: a parent swapped for a junction between two `create_dir` steps can get one empty folder at the junction target before the next check refuses. Residual: `paths::long_path` converts through `to_string_lossy`, so a path with unpaired UTF-16 surrogates would be rewritten (U+FFFD) and fail as not found; unreachable in practice because roots are validated and canonical and pack paths are printable ASCII.
- Production CSP (`tauri.conf.json`) is `'self'`-only with `connect-src ipc: http://ipc.localhost`; there is no inline script/style. The updater and sync talk to the host natively, so the CSP needs no new origin. With `devUrl`, Vite serves the dev page, so Tauri never injects `devCsp`; do not reintroduce it.

## PACK DISTRIBUTION CONTRACT

- **IPC (exact).** All commands return `Result<T, string>`; errors are `[E_CODE] message` (`ipc_error.rs`; codes in `src-tauri/tests/fixtures/error-codes.json`, mirrored by `NATIVE_ERROR_CODES`; `ErrorCode`, `as_str` and the list come from one macro). Never rename a code; add one. The UI decides on codes only and strips the prefix.
  - `get_install_state()` → `{ installRoot: string|null, defaultInstallRoot, installedRelease: string|null, inProgress, legacyWorkshopPath: string|null, needsRepair }`. `inProgress` means an update started and did not finish (not "running now"). A corrupt `installed.json` reads as `installedRelease: null, needsRepair: true` (see SAFETY CONTRACT).
  - `choose_install_root({ path })` → same shape. Refused while a pack operation runs.
  - `check_pack_update()` → `{ channelRelease, installedRelease, upToDate, offline, downloadBytes, channelOlder, needsRepair }`. Offline is a result, not an error; signature/integrity failures are errors. `downloadBytes` is an estimate (no scan).
  - `sync_pack()` / `verify_pack()` → `{ release, downloadedBytes, files }` (`files` = placed). `cancel_sync()` → void. `import_workshop()` → `{ copiedFiles, copiedBytes, skippedLinks }`. `prepare_self_update()` → void.
  - Event `pack-sync-progress`: `{ phase: "checking"|"scanning"|"downloading"|"installing"|"done"|"import", doneBytes, totalBytes, doneFiles, totalFiles }`, ≤ 10/s plus a final event.
- **Trust chain.** Compiled-in ed25519 `pack_public_keys` (`distribution.json`, 1 to 4 distinct keys; the legacy single `pack_public_key` is still read, both together are refused; a channel signed by **any** listed key is accepted, which is how the pack key is rotated without an outage) → `channel/<channel>.json` signature (canonical JSON without `signature`) → `manifest_sha256` → per-file SHA-256. Any verification failure aborts before mutating the install root. The stored installed manifest is re-verified on every load. Downgrades (channel `published_at` older than installed/in-progress) are refused (`E_DOWNGRADE`).
- **File modes.** `managed`: replaced when the hash differs. `seed` (publisher default `Zomboid/options.ini`, `Zomboid/Lua/**`): written only when missing, re-checked as missing right before its rename. Files dropped by a release are deleted only while byte-identical to an old/interrupted manifest (always re-hashed, never trusted from the index). Paths in no installed manifest are never touched. Folders emptied by those deletes are pruned; empty source folders are not part of the format, so a fresh install does not recreate them.
- **Commit and resume.** Maintenance lock for the whole run. Staged blobs are flushed in one pass before the commit; `installed.json.in_progress` is written before the first mutation; deletes → prune → shared-content copies flushed → renames → `index.json` → `installed.json` last. Resume is by **re-plan**, not journal replay: the channel release is planned against the installed manifest plus every interrupted target (`in_progress` + `interrupted`, capped to the newest **8**; forgotten ones keep their files). `journal.log` is diagnostic only. An interrupted manifest that is 404/unverifiable is dropped (files kept); a transient failure fails the sync.
- **HTTP.** ureq + rustls with the OS certificate verifier (`platform-verifier` feature, `RootCerts::PlatformVerifier`: the Windows certificate store, so AV HTTPS scanning and corporate inspection roots work, matching the updater); certificate errors are fatal, never retried. Proxy: `HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY` and the Windows (WinINet) system proxy (`win-system-proxy` feature: `ProxyEnable`/`ProxyServer`/`ProxyOverride`); PAC/WPAD and per-scheme `http=…;https=…` lists are unsupported. No gzip; same-origin redirects only; 206 must match `Content-Range` exactly, 200 only for a whole pack; `Content-Length` must equal the request; trailing bytes are fatal; 5xx/408/429/connection/short bodies retried (5 retries, backoff 0.5–30 s, budget reset on progress); stall watchdog 16 KiB per 60 s; 4 concurrent ranges, gaps ≤ 1 MiB merged. The zstd decoder caps the window at 2^25; the publisher encodes with window_log 2^23 (also for the streaming encoder; tested against the capped decoder). `base_url` must be https (plain http only to loopback in debug builds); `channel` matches `[a-z0-9-]{1,32}`. Release builds refuse the committed staging pack key.
- **Play gating.** After `trusted_pack_root`, a channel check with a 5 s total deadline (network failure = offline; integrity failure refuses Play), then under the lease: corrupt `installed.json` → `E_STATE_CORRUPT`; not installed → `E_NOT_INSTALLED`; in-progress/interrupted → `E_UPDATE_INTERRUPTED` (also offline); `needsRepair` → `E_NEEDS_REPAIR` (also offline); reachable channel with a different manifest and not older → `E_BEHIND`; offline with a complete install or a channel older than the install → allowed. Refusals happen before cachedir creation.
- **Downgrade/rollback state.** While the channel is older than the install, `sync_pack` refuses (`E_DOWNGRADE`) and `verify_pack` repairs against the **installed** manifest without changing the release.
- **Import.** Requires a detected Workshop item and a root without `installed.json`. Refuses on Workshop optimization state, link, or v0.4 Delete Everything marker. Copies `mods/13thPandemic/**` except top-level `Launcher/`; skips (and counts) links; copies into `.pack\\import\\<pid>-<n>.part` temporaries, flushes each batch (256 files or 256 MiB, in parallel via `sync::flush_files`) and only then renames them into place (a cancelled import still flushes and places its current batch); keeps source mtime; resumes by size+mtime (FAT/exFAT mtime rounding makes resume re-copy, which is only slower). Never writes `installed.json`, so the next sync hashes everything once and downloads only differences. Unsubscribing from the Workshop item deletes that copy's saves; after a successful import the main panel shows a notice saying so (and the `skippedLinks` count first when > 0).
- **Durability.** Staged blobs, commit copies and import copies are fsynced before they are renamed into the tree; `installed.json`, `index.json` and stored manifests use temp + fsync + rename. Windows sharing violations (5/32/33) are retried with bounded backoff on rename/remove/flush opens.
- **Self-update.** `tauri-plugin-updater` (`~2.14`, rustls, system-proxy, platform verifier) + `tauri-plugin-process`; capabilities `updater:default`, `process:allow-restart` only. Endpoint exactly `<base_url>/launcher/latest.json`, `windows.installMode: "passive"`, `bundle.createUpdaterArtifacts: true`; `build.rs` (via `updater_config.rs`) fails the build otherwise, and a release build (no debug assertions) fails with the committed staging values: `http://`/loopback URLs, the staging pack public key and the staging updater pubkey (key id `982DF172212A042F`); `distribution::parse` refuses the staging pack key at runtime too. Staging Windows builds use `bun run tauri build --debug`. **Every `tauri build` needs `TAURI_SIGNING_PRIVATE_KEY` (+ `_PASSWORD`).** The UI checks once at startup (10 s), shows a non-blocking banner, refuses while a session or pack operation is active, then `download()` → `invoke("prepare_self_update")` → `install()` → `relaunch()`. `prepare_self_update` refuses `E_BUSY` for a running `OperationSlot` or a held Workshop/install-root lock (including the Play lease; own session: "A game session started by this launcher is still active") and `E_GAME_RUNNING`; with unreadable settings it probes the default install root. The probe and `install()` are not atomic (another launcher process can start a pack operation in between). The updater signature does not bind the version (tauri-cli 2.12 limitation): downgrade protection is "must be newer".
- **Publisher** (`pz13p-publish`): packs/manifests first, `channel/stable.json` last by atomic rename; site lock `.publisher/publish.lock`; release ids lower case, never reused (compared ignoring case); exit 0 / 1 / 2 (`LiveButIncomplete`: release live, bookkeeping failed) / 101 panic; reused live packs are SHA-256 re-checked before a real publish; files of 32 MiB or more are encoded from disk in chunks and the rest in parallel batches of 128 MiB raw; the signing key is refused inside the site or the pack folder, key files (`*.key`/`*.pem`/`*.p12`/`*.pfx`) are refused in the site and in the pack (listed); a live channel that does not verify with the signing key is refused unless it verifies with `--previous-public-key` (`previous_public_key` in `publish.toml`; key rotation, documented in `docs/publishing.md` §7a); prune counts only releases in `.publisher/history.json`, deletes nothing while the history is incomplete until a two-step `--accept-history`, and refuses while two manifests share a lower-case id. Owner docs: `docs/hosting-windows.md`, `docs/publishing.md`.

## CONVENTIONS

- Bun is the primary JavaScript package manager/runtime (`bun.lock`); npm is the documented fallback.
- Frontend logic (state, IPC, event listeners) intentionally stays concentrated in `src/app.tsx`; `src/components/` holds only presentational components that receive props. Do not invent a component/service/state hierarchy for small changes.
- Use the typed status union and `Record<Status, ...>` / `Record<MessageKey, ...>` maps for UI labels/messages.
- Frontend/native contracts use Tauri `invoke`/`listen`; preserve current payload shapes. Match native errors by code (`parseNativeError`), never by message text.
- The frontend does not call `confirm` for destructive actions. It invokes `delete_data`, `delete_everything` and the Workshop-copy `restore_optimizations` once each, keeps the operation lock through IPC settlement, and refreshes state afterwards. `E_CANCELLED` is logged only, not shown as an error; other failures show one `role="alert"` (one at a time, also inside Settings).
- Focus never falls to `<body>` when a focused control unmounts (`armFocusRescue`): controls in the first-run panel, the progress panel and the launcher update banner (Later) rescue to the main button; controls inside Settings (the Workshop-copy restore, the progress panel shown there) rescue to Settings' Close button.
- While Settings is open, the running pack task's progress bar and Cancel render inside Settings (Modpack section) instead of the main panel (at ≤ 1200 px, i.e. the 800 px production window, the main panel is hidden behind Settings). A Cancel pressed before native registered the task is re-sent (`cancel_sync` is idempotent) once per progress phase.
- Tests use colocated `*.test.ts(x)`, Vitest, jsdom, React Testing Library, and mocked `@tauri-apps` APIs and plugins. Assertions target rendered behavior and exact IPC payloads.
- Native tests use `tempfile` fixtures, a loopback `tiny_http` server and a loopback rustls server with a throwaway `rcgen` CA, and must never mutate a real Steam, Workshop, install, Data, or Game folder or contact a real host. They run on Linux; Windows-only cases (junctions, drive/verbatim paths, real processes) are `cfg(windows)`. Real-data drivers and benchmarks are `#[ignore]`.
- Windows-only code stays behind `cfg(windows)` with non-Windows stubs so every gate runs on the Linux dev host.
- Native code is Windows-oriented: registry-based Steam discovery, `steam.exe`, Windows path conversion, `winreg`, `sysinfo` and kernel32 FFI (`GetDriveTypeW`) are intentional.
- Long-running native work runs in `spawn_blocking` (`native_task`); sync/import progress goes through the throttled emitter, never one event per file.
- The production target is Windows, while `flake.nix`/`.envrc` provide an optional Linux-oriented Tauri development shell (no `flake.lock` is committed, so it is unpinned).
- TypeScript is strict, no-emit, bundler-mode, and rejects unused locals/parameters and switch fallthrough. ESLint uses the flat `typescript-eslint` configuration.
- Tauri, its plugins and their JS packages are pinned to a minor (`~x.y` in Cargo, exact in `package.json`) and must match each other; `zip` is exact-pinned (`=8.6.0`, behind the `archive_limits` gates). Other crates (`ureq`, `ed25519-dalek`, `clap`, `rayon`, `anyhow`, `toml`, `globset`, …) use caret requirements and are held by the committed `Cargo.lock`; always build with the lockfile (`cargo check --locked`).
- React inspection tooling is package-free by default. If an optional module is later available, load it only through a guarded `import.meta.env.DEV` dynamic import exposing `installReactDevTools(): void | Promise<void>`; never ship it in production.

## ANTI-PATTERNS (THIS PROJECT)

- Do not reintroduce the removed mod-folder move, restore, junction, or linkage flow, or make the Workshop item a source of truth again: it is a migration source only.
- Do not change the canonical cachedir from `<root>\\mods\\13thPandemic\\Zomboid`, or spell pack paths outside `PackRoot` (launcher) / `pack-core` path rules (format).
- Do not accept anything not verified through the trust chain, or mutate the install root before verification finishes. Do not add a second manifest parser or bypass `pack-core` limits.
- Do not let sync touch files outside the installed/interrupted/target manifests, `Launcher\\` state, or the Game folder.
- Do not trust the Workshop copy for anything but optimization status and restore; never let Delete Data / Delete Everything run on it.
- Do not change the required top-level Launcher.xml archive layout or flattening rules without coordinated changes and tests.
- Do not treat the backup, manifest, owner proof, lock, phase marker or `.pack\\` state as user data.
- Do not make Delete Everything's automatic restore partial, and do not broaden `delete_data` or `delete_everything` beyond the scopes above.
- Do not discard pending optimization state whose backups could be the only copy of original Game files (NS-1).
- Do not treat a missing or incomplete install as playable. If PZ is not installed, `auto_detect` must not launch Steam or open the Workshop page.
- Do not rename or silently reshape the core commands, the four safety commands, the two preference commands, the pack commands, `pack-sync-progress`, or the `pz-session-launched` / `pz-session-ended` events. Do not rename an error code.
- Do not assume the runtime is cross-platform; Steam registry lookup and `steam.exe` are supported production assumptions, and Linux builds exist only for development and tests.
- Do not change the bundle identifier `com.administrator.tauri-app` or the package names.
- Do not set `bundle.publisher` or change `productName` or `bundle.windows.nsis.installMode` without a migration plan: the NSIS installer finds and removes an earlier MSI install only when its `DisplayName`/`Publisher` match `productName`/the manufacturer (publisher, defaulting to `administrator` from the identifier), earlier NSIS installs upgrade in place only under the same `productName` and install mode, and the updater's passive install relies on the same per-user mode.
- Do not commit private keys (pack-signing, updater or TLS), put them in the site or the pack folder, weaken `build.rs`'s updater checks or remove a key from the staging denylist; never add `dangerous*` updater options or extra endpoints. Production `distribution.json`/updater values are set only for a release build.
- Do not rely on CI or release automation: none exists. Signing is local (`TAURI_SIGNING_PRIVATE_KEY`), and publishing is `pz13p-publish launcher` run by hand (`docs/publishing.md`).

## COMMANDS

```bash
export PATH=$HOME/.bun/bin:$PATH
bun install
bun run dev                 # Vite only; open /qa/preview.html?state=… for browser QA
bun run tauri dev
bun run build
bun run tauri build         # signed NSIS installer + .sig; needs TAURI_SIGNING_PRIVATE_KEY(+_PASSWORD) and production https values
bun run tauri build --debug # staging installer against http://127.0.0.1 (still needs the signing key)
bun run lint
bun run test:run            # one-shot Vitest (same as bun x vitest run)
bun run test                # Vitest watch mode
cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check
cargo metadata --manifest-path src-tauri/Cargo.toml --no-deps
cargo test --manifest-path src-tauri/Cargo.toml --workspace
cargo check --manifest-path src-tauri/Cargo.toml --workspace
cargo clippy --manifest-path src-tauri/Cargo.toml --workspace --all-targets
# Windows cross-check from Linux (needs cargo-xwin and llvm-21):
PATH=/usr/lib/llvm-21/bin:$PATH cargo xwin check --manifest-path src-tauri/Cargo.toml --target x86_64-pc-windows-msvc --workspace --all-targets
PATH=/usr/lib/llvm-21/bin:$PATH cargo xwin clippy --manifest-path src-tauri/Cargo.toml --target x86_64-pc-windows-msvc --workspace --all-targets
# Publisher exe for the owner:
PATH=/usr/lib/llvm-21/bin:$PATH cargo xwin build --release --manifest-path src-tauri/Cargo.toml -p pz13p-publish --target x86_64-pc-windows-msvc
```

Every change runs lint, one-shot Vitest, build, fmt, manifest-scoped metadata, cargo test, clippy (0 warnings) and the xwin check/clippy, all workspace-wide. `cargo check --release` / `cargo test --release` fail by design while the staging values are committed (build.rs); real-data harnesses run in release mode with `CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true` (see `docs/qa/v0.5.0-e2e-evidence.md`). The xwin check compiles `cfg(windows)` code but does not run it; Windows-only tests, NTFS/Defender behaviour, the installer, the updater and GUI behaviour need the manual checklist.

## NOTES

- Tauri runs `bun run dev` before development and `bun run build` before packaging; Vite uses strict port `1420`, optional HMR port `1421`, and ignores `src-tauri` while watching.
- Keep `package.json`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json` (and the `Cargo.lock` entry) versions synchronized; a launcher update must have a higher version than the published one.
- The bundle is NSIS only, per-user (`bundle.windows.nsis.installMode: "currentUser"`, pinned to the bundler default). `bundle.publisher` is deliberately unset, so the manufacturer is Tauri's default `administrator`, matching the earlier MSI. Consequences, from the Tauri 2.12 NSIS template (confirm on Windows via the smoke checklist): earlier `setup.exe` installs upgrade in place; earlier MSI installs are found and uninstalled automatically by the NSIS setup; portable-exe users switch manually; v0.4.x launchers have no updater, so v0.5.0 is installed by hand once. The uninstaller's "Delete application data" checkbox removes `%APPDATA%\\com.administrator.tauri-app`, including saved preferences and the remembered `installRoot` (not the install root itself).
- Downgrading to v0.4.x after v0.5.0 wrote settings v2 makes the old launcher fail closed on preferences (documented; never blocks cleanup).
- Release procedure (launcher): production `distribution.json` (https `base_url`, `stable`, owner's `pack_public_keys`) and `plugins.updater` (endpoint, production updater pubkey); bump versions; `bun run tauri build` with the signing key in the environment; Windows smoke checklist; `pz13p-publish launcher --bundle … --site … --version x.y.z --base-url https://… --notes …` (writes `launcher/latest.json` last). Pack releases: owner runs `publish.bat`. Details: `docs/publishing.md`.
- Known measured costs (Linux, `docs/qa/v0.5.0-e2e-evidence.md`): full pack 179,801 files / 10.9 GiB → 227 packs / 7.2 GiB; fresh sync 139 s (79 s local install work, 568 MiB peak), no-op 4.6 s, Verify 43.6 s; import 208 s; first full publish 19 min and 1.21 GiB peak RSS (v0.5.0 streaming encoder; 1.79 GiB before it). NTFS/Defender numbers are owed by the checklist.
- Third-party licences: all permissive; `THIRD_PARTY_NOTICES.md` lists every shipped crate and bundled JS package (regenerate with `python3 scripts/third_party_notices.py`). Known advisories (all pre-existing, recorded in `docs/qa/v0.5.0-e2e-evidence.md`): `zip 8.6.0` RUSTSEC-2026-0367/0368/0369/0429 affect `extract()`, which the launcher never calls; `tokio` RUSTSEC-2026-0386 (Unix `AsyncFd`, not used on Windows); `minimatch` (bun) is dev-only.
- There are no coverage thresholds, CI workflows, or deployment scripts.
- Keep this root file as the sole scoped guidance; preserve the native module boundaries under `src-tauri/src/`, the workspace crates, and the colocated frontend test structure unless a domain gains independent module ownership.

## RELEASE GATE

Preserve `.codex/`, internal recovery refs, and all prior version tags. Commit both lockfiles. Run four independent read-only post-implementation reviews against the same completed diff: native safety (incl. sync/install/trust chain); frontend/IPC/accessibility; requirements/tests/docs; dependencies/versioning/packaging/provenance (incl. updater config and keys). Reconcile findings, fix confirmed defects, rerun gates, and rebuild after source changes. Do not publish while material safety or required behavior is unresolved, or with staging `distribution.json`/updater values in a release build. Record `docs/qa/windows-smoke-checklist.md` results (browser 375/768/1280px, WebView2/CSP, native dialogs, native Windows tests, install/sync/import on NTFS, self-update, hosting/publishing) separately from automated tests. Never mutate real Game/Data/install folders or the production site for QA; private keys never enter the repository.
