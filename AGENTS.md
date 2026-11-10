# PROJECT KNOWLEDGE BASE

**Release line:** v0.4.2 (package, Cargo and Tauri metadata all report `0.4.2`)
**Work branch:** `feat/self-hosted-pack` (off `main`)

## OVERVIEW

Windows-focused Tauri 2 desktop launcher for the Project Zomboid “13th Pandemic” Workshop modpack. The React 19/Vite frontend owns UI state and IPC calls; the Rust 2021 backend owns Steam discovery, filesystem work, process launch, and lifecycle events. The self-hosted pack design under `docs/superpowers/` is planned work, not implemented: today the pack is still the Steam Workshop item and `Launcher.xml` is the optimization source.

## STRUCTURE

```text
./
├── index.html                 # Vite/Tauri frontend document
├── src/
│   ├── main.tsx               # React.StrictMode bootstrap
│   ├── app.tsx                # App: state, IPC calls, event listeners, status maps
│   ├── components/            # presentational pieces: ActionButton, PathRow, SettingsPanel,
│   │                          #   SettingsSection, SettingsIcon, PrimitiveShowcase (dev adapters)
│   ├── app.css                # launcher styles
│   ├── app.test.tsx           # Vitest + Testing Library suite (mocked @tauri-apps)
│   └── setupTests.ts, types/  # jsdom setup and type shims
├── qa/preview.html, preview.tsx # dev-only browser preview with simulated IPC (not shipped)
├── src-tauri/
│   ├── src/main.rs            # Tauri command wrappers, native_task, require_confirmation, builder
│   ├── src/roots.rs           # trust boundary: trusted_pack_root, Workshop/Game root resolution
│   ├── src/paths.rs           # PackRoot (sole owner of the pack layout), reparse/identity helpers
│   ├── src/discovery.rs       # Steam registry (cfg(windows)), libraries, Workshop and PZ discovery
│   ├── src/maintenance.rs     # Confirmed token; restore, Delete Data, Delete Everything orchestration
│   ├── src/lock/              # maintenance.lock, PZ-running guard, Delete Everything phase marker
│   ├── src/optimization/      # Apply, status, restore, pending recovery (manifest/owner/backups)
│   ├── src/cleanup.rs         # Data-folder clear plan and execution
│   ├── src/launch.rs          # prepare_session, play pipeline, session lease and watcher
│   ├── src/steam.rs           # launch argv, Steam bootstrap/spawn (no Workshop knowledge)
│   ├── src/archive.rs, archive_limits.rs # Launcher.xml ZIP validation/staging and parser guard
│   ├── src/settings.rs, error.rs # persisted preferences; BackendError kinds
│   ├── src/safety_tests/, configuration_tests.rs # tempfile-only native tests
│   ├── tauri.conf.json        # dev/build/window/CSP/bundle (NSIS only)
│   └── capabilities/default.json # core:default, dialog:allow-open, dialog:allow-confirm
├── docs/                      # audit, QA checklists, superpowers specs/plans
└── root tooling               # Bun, TypeScript, ESLint, Vite, Nix/direnv
```

## WHERE TO LOOK

| Task | Location | Notes |
| --- | --- | --- |
| Change UI states or controls | `src/app.tsx`, `src/components/` | Status is `not_found`, `ready`, `playing`, or `waiting` (after `found: false`, until the real `found: true` end; the main button is natively disabled while waiting). All frontend logic (state, IPC, listeners) is in `app.tsx`; `src/components/` holds presentational components only. |
| Change frontend/native IPC | `src/app.tsx`, `src-tauri/src/main.rs`, native modules | Keep command names, payload fields, and event names synchronized. |
| Detect Steam/Workshop or PZ | `src-tauri/src/discovery.rs`, `src-tauri/src/roots.rs` | Registry lookup, Steam library parsing and exact Workshop layouts. Registry lookup is `cfg(windows)` with a non-Windows stub; `roots.rs` validates what the UI sends. |
| Change pack paths | `src-tauri/src/paths.rs` (`PackRoot`) | The only non-test file that spells `mods/13thPandemic/...`. |
| Change launch behavior | `src-tauri/src/launch.rs`, `src-tauri/src/steam.rs` | `prepare_session` (lock, guards, settings, recovery, cachedir) then `steam::launch`, then the session watcher. |
| Change optimization/cleanup | `src-tauri/src/optimization/`, `maintenance.rs`, `cleanup.rs`, `lock/` | All use the manifest-owned safety contract below. |
| Change Tauri permissions/CSP | `src-tauri/capabilities/default.json`, `src-tauri/tauri.conf.json` | Update deliberately with native API changes. |
| Change dev/build integration | `vite.config.ts`, `src-tauri/tauri.conf.json` | Vite port is fixed at `1420`; Tauri expects `../dist`. |
| Add or update tests | `src/app.test.tsx`, `src-tauri/src/safety_tests/`, `configuration_tests.rs`, unit `mod tests` | Frontend tests mock Tauri APIs/events; native tests use temporary fixtures only. |
| Manual Windows QA | `docs/qa/windows-smoke-checklist.md` | What automated Linux runs cannot prove. |

## CODE MAP

Symbol | Location | Role
--- | --- | ---
`App` | `src/app.tsx` | Launcher state, controls, IPC calls, event listeners.
`auto_detect`, `open_workshop`, `open_path`, `resolve_game_root` | `main.rs` → `discovery.rs`, `roots.rs` | Detection, opening Steam/folders (canonical roots only).
`play` | `main.rs` → `launch::play` | `prepare_session` → `steam::launch` → `pz-session-launched` → watcher → `pz-session-ended`.
`apply_optimizations`, `get_optimization_status` | `main.rs` → `optimization/` | Archive Apply and status.
`restore_optimizations` | `main.rs` → `maintenance.rs` | Internal compatibility path: the rollback boundary Delete Everything uses. Settings does not expose a separate restore action.
`delete_data`, `delete_everything` | `main.rs` → `maintenance.rs` | Native confirmation produces `Confirmed`, then `*_at_path` runs on `spawn_blocking`.
`get_launcher_settings`, `set_launcher_settings` | `main.rs` → `settings.rs` | Per-pack preferences under the maintenance lock.
`PackRoot` | `paths.rs` | `data_root`, `archive_path`, `launcher_root`, `backup_root`, `settings_key`.
`MaintenanceLock`, `ensure_no_interrupted_delete_locked` | `lock/mod.rs` | Per-pack OS lock and the single interrupted-delete guard.
`Bundle` | `archive.rs` | Snapshot, validate and stage `Launcher.xml`.

## SAFETY CONTRACT

- One configurable release: `play` argv is `-applaunch`, `108600`, optional `-agentlib:zbNative`, `--`, then `-cachedir=<workshop>\\mods\\13thPandemic\\Zomboid`, `-connect=pz.13thpandemic.net`, `-port=16261`. Omit both agent tokens when disabled (default). Play reads the saved agent flag natively in `prepare_session`.
- Required ZIP source: `<workshop>\\mods\\13thPandemic\\Launcher.xml`. No legacy source fallback for Apply. `archive.rs` snapshots and validates all entries, maps `Launcher/ProjectZomboid/**` to Game root, the selected `Launcher/Allocation/<N>GB/ProjectZomboid64.json` to Game root JSON, and other regular non-preset files relative to `Launcher/`. Exclude unselected presets. Reject unsafe paths, links, reparse attributes, duplicate destinations, malformed presets and file/directory conflicts. Stored/Deflate only; 100,000-entry and 32-GiB compressed/expanded limits.
- Backups are outside the Data Folder at `<workshop>\\mods\\13thPandemic\\Launcher\\backup\\ProjectZomboid`.
- The manifest is `<workshop>\\mods\\13thPandemic\\Launcher\\optimizations.json`; it records normalized relative paths, source hashes, destination identity, and whether each file was created or overwritten.
- The integrity sidecar `<workshop>\\mods\\13thPandemic\\Launcher\\optimizations.owner` holds the SHA-256 of the exact serialized manifest bytes written by Apply plus an independent copy of the full manifest. Missing, unsafe, or mismatched sidecars fail closed. This is corruption/tamper detection, not protection against a privileged attacker able to rewrite both files.
- Reserved launcher state under `Launcher\\` (never user data, never touched by cleanup): `maintenance.lock`, `optimizations.json`, `optimizations.owner`, `optimizations.pending.json` / `optimizations.pending.tmp` and owner temps, `delete-everything.json` / `delete-everything.tmp`, and `backup\\`.
- Every maintenance entry point, preference read/write and Play takes the per-pack `maintenance.lock` (opened without following reparse points); contention is `MaintenanceBusy`. Each acquisition refuses with `GameRunning` while `ProjectZomboid64.exe` runs; Play reports the same condition as `GameAlreadyRunning` ("Project Zomboid is already running. Close it before launching again."). Play holds the lock from cachedir setup until the session ends (kept after `found: false`). The settings store additionally takes its own `launcher-settings.lock` in the app config directory, also opened without following reparse points.
- Delete Everything durably records `clearing_data` / `data_cleared` in `delete-everything.json`. While it exists, Apply, status, settings writes, Play, `restore_optimizations` and Delete Data refuse; only retrying Delete Everything resumes.
- NS-1 fail-closed rule: a pending manifest without its owner sidecar, while backups exist, is never discarded. Status, Apply, Play, restore and both Delete commands refuse with a message naming the kept backup folder, the pending manifest and the manual recovery: Steam “Verify integrity” (restores overwritten files only), then delete the files the pending manifest lists as `created`, then delete the pending manifest and the backup folder, then Refresh. Pending state with no backups is discarded (files it created stay orphaned; same as earlier releases).
- Apply is idempotent for an unchanged source. If archive bytes or the selected allocation change while a manifest exists, Apply refuses (`SourceChanged`) until Delete Everything's automatic restore.
- Delete Everything's full restore restores every manifest-owned overwritten file from its verified backup and removes every manifest-owned file that Apply created. It never removes unrelated Game-folder files; after success, remove the manifest and backup set so the next Apply creates a fresh snapshot.
- `delete_data` clears the Data Folder contents except the complete `Lua` folder, complete `Mods` folder, and `options.ini`, matched case-insensitively. The Data Folder root remains. It resolves the Game root only when pending recovery needs it.
- `delete_everything` clears all Data Folder contents, then performs the same full optimization undo in the Game Folder. It never deletes unrelated Game-folder files or Workshop contents outside Data. Both cleaners preserve the required top-level Launcher.xml outside Data. Old nested archives inside Data/Workshop are still deleted; cleanup scope is not broadened.
- `Delete Data`, `Delete Everything` and `restore_optimizations` are confirmed inside their native command boundary with `tauri-plugin-dialog` before mutation. Every destructive native entry point requires a `maintenance::Confirmed` value, which production code obtains only from `require_confirmation`'s dialog answer (`for_test()` is `cfg(test)`). `maintenance::confirm(bool)` is `pub(crate)`, so this is a convention enforced by review, not by the compiler: never call `confirm` anywhere except on a dialog result. Cancellation or dialog errors perform no mutation. The capability keeps `dialog:allow-open` and `dialog:allow-confirm`.
- Game and Workshop roots must not overlap; Apply, restore, recovery and status all reject overlap.
- Settings: `get_launcher_settings({ workshopPath })` and `set_launcher_settings({ workshopPath, useAgent, allocationGb })` return `{ useAgent, allocationGb }`. Persist in Tauri app config `launcher-settings.json`, guarded by `launcher-settings.lock` (normally both in `%APPDATA%\\com.administrator.tauri-app`), keyed by `PackRoot::settings_key()` (canonical identity, lower-cased on Windows), outside cleanup. Agent defaults off; RAM defaults null. RAM dropdown has no Automatic option, uses valid archive presets, clears stale choices, and blocks Apply until selected. Play and Apply payloads stay unchanged; native code reads saved settings.
- Optimization status adds `available_allocations: number[]`. New manifests add optional archive hash/allocation identity without invalidating v0.3.0 manifests or owner proofs; restore never depends on source existence.
- Missing or malformed optional archives clear RAM and disable Apply, but must not block Play or saving the agent preference. Corrupt preference storage still fails closed for preferences but never blocks cleanup. ZIP/ZIP64 directory counts are bounded before parser index allocation.
- `archive_limits.rs` guards the pinned ZIP parser's candidate seeks, poisons the reader after any unchecked end-record attempt, and checks parsed directory identity/count. Reuse verified metadata during staging; never add an unrestricted second parser. Bound central metadata to 64 MiB and ZIP64 extensions to 64 KiB. Keep fallback/comment/ZIP64 and limit-boundary regression tests as dependency-upgrade gates.
- Safety command payloads are exactly `{ workshopPath }`: `get_optimization_status`, `restore_optimizations`, `delete_data`, and `delete_everything`.
- Validate trusted roots and normalized relative paths; reject traversal, absolute manifest paths, and reparse points/junctions. Do not use shell-based filesystem mutation.
- Production CSP (`tauri.conf.json`) is `'self'`-only with `connect-src ipc: http://ipc.localhost`; there is no inline script/style. With `devUrl`, Vite serves the dev page, so Tauri never injects `devCsp`; do not reintroduce it.

## CONVENTIONS

- Bun is the primary JavaScript package manager/runtime (`bun.lock`); npm is the documented fallback.
- Frontend logic (state, IPC, event listeners) intentionally stays concentrated in `src/app.tsx`; `src/components/` holds only presentational components that receive props. Do not invent a component/service/state hierarchy for small changes.
- Use the typed status union and `Record<Status, ...>` / `Record<MessageKey, ...>` maps for UI labels/messages.
- Frontend/native contracts use Tauri `invoke`/`listen`; preserve current payload shapes.
- The frontend does not call `confirm` for destructive actions. It invokes `delete_data` and `delete_everything` once each, keeps the operation lock through IPC settlement, and refreshes optimization status afterwards. A native cancellation (`Operation cancelled; no files were changed`) is logged only, not shown as an error; other failures show one `role="alert"`.
- Tests use colocated `*.test.tsx`, Vitest, jsdom, React Testing Library, and mocked `@tauri-apps` APIs. Assertions target rendered behavior and exact IPC payloads.
- Native tests use `tempfile` fixtures and must never mutate a real Steam, Workshop, Data, or Game folder. They run on Linux; Windows-only cases (junctions, drive paths, real processes) are `cfg(windows)`.
- Windows-only code stays behind `cfg(windows)` with non-Windows stubs so every gate runs on the Linux dev host.
- Native code is Windows-oriented: registry-based Steam discovery, `steam.exe`, Windows path conversion, `winreg`, and `sysinfo` are intentional.
- The production target is Windows, while `flake.nix`/`.envrc` provide an optional Linux-oriented Tauri development shell (no `flake.lock` is committed, so it is unpinned).
- TypeScript is strict, no-emit, bundler-mode, and rejects unused locals/parameters and switch fallthrough. ESLint uses the flat `typescript-eslint` configuration.
- React inspection tooling is package-free by default. If an optional module is later available, load it only through a guarded `import.meta.env.DEV` dynamic import exposing `installReactDevTools(): void | Promise<void>`; never ship it in production.

## ANTI-PATTERNS (THIS PROJECT)

- Do not reintroduce the removed mod-folder move, restore, junction, or linkage flow. The current model reads Workshop files and launches with a cachedir.
- Do not change the canonical cachedir from `<workshop>\\mods\\13thPandemic\\Zomboid`, or spell pack paths outside `PackRoot`.
- Do not change the required top-level Launcher.xml archive layout or flattening rules without coordinated changes and tests.
- Do not treat the backup, manifest, owner proof, lock or phase marker as user data.
- Do not make Delete Everything's automatic restore partial, and do not broaden `delete_data` or `delete_everything` beyond the scopes above.
- Do not discard pending optimization state whose backups could be the only copy of original Game files (NS-1).
- Do not treat a missing Workshop item as installed. If PZ is not installed, `auto_detect` must not launch Steam or open the Workshop page.
- Do not rename or silently reshape the six core commands, the four safety commands, the two preference commands, or the `pz-session-launched` / `pz-session-ended` events.
- Do not assume the runtime is cross-platform; Steam registry lookup and `steam.exe` are supported production assumptions, and Linux builds exist only for development and tests.
- Do not change the bundle identifier `com.administrator.tauri-app` or the package names.
- Do not set `bundle.publisher` or change `productName` or `bundle.windows.nsis.installMode` without a migration plan: the NSIS installer finds and removes an earlier MSI install only when its `DisplayName`/`Publisher` match `productName`/the manufacturer (publisher, defaulting to `administrator` from the identifier), and earlier NSIS installs upgrade in place only under the same `productName` and install mode.
- Do not rely on CI, release automation, signing, or artifact publishing: none exists in this repository.

## COMMANDS

```bash
export PATH=$HOME/.bun/bin:$PATH
bun install
bun run dev                 # Vite only; open /qa/preview.html for browser QA
bun run tauri dev
bun run build
bun run tauri build         # NSIS installer
bun run lint
bun run test:run            # one-shot Vitest (same as bun x vitest run)
bun run test                # Vitest watch mode
cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check
cargo metadata --manifest-path src-tauri/Cargo.toml --no-deps
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets
# Windows cross-check from Linux (needs cargo-xwin and llvm-21):
PATH=/usr/lib/llvm-21/bin:$PATH cargo xwin check --manifest-path src-tauri/Cargo.toml --target x86_64-pc-windows-msvc --all-targets
PATH=/usr/lib/llvm-21/bin:$PATH cargo xwin clippy --manifest-path src-tauri/Cargo.toml --target x86_64-pc-windows-msvc --all-targets
```

Every change runs lint, one-shot Vitest, build, fmt, manifest-scoped metadata, cargo test, clippy (0 warnings) and the xwin check/clippy. The xwin check compiles `cfg(windows)` code but does not run it; Windows-only tests and GUI behaviour need the manual checklist.

## NOTES

- Tauri runs `bun run dev` before development and `bun run build` before packaging; Vite uses strict port `1420`, optional HMR port `1421`, and ignores `src-tauri` while watching.
- Keep `package.json`, `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json` versions synchronized.
- The bundle is NSIS only, per-user (`bundle.windows.nsis.installMode: "currentUser"`, pinned to the bundler default). `bundle.publisher` is deliberately unset, so the manufacturer is Tauri's default `administrator`, matching the earlier MSI. Consequences, from the Tauri 2.12 NSIS template (confirm on Windows via the smoke checklist): earlier `setup.exe` installs upgrade in place; earlier MSI installs are found and uninstalled automatically by the NSIS setup; portable-exe users switch manually. The uninstaller's "Delete application data" checkbox removes `%APPDATA%\\com.administrator.tauri-app`, including saved preferences.
- There are no coverage thresholds, CI workflows, or deployment scripts.
- Keep this root file as the sole scoped guidance; preserve the native module boundaries under `src-tauri/src/` and the colocated frontend test structure unless a domain gains independent module ownership.

## RELEASE GATE

Preserve `.codex/`, internal recovery refs, and all prior version tags. Commit both lockfiles. Run four independent read-only post-implementation reviews against the same completed diff: native safety; frontend/IPC/accessibility; requirements/tests/docs; dependencies/versioning/packaging/provenance. Reconcile findings, fix confirmed defects, rerun gates, and rebuild after source changes. Do not publish while material safety or required behavior is unresolved. Record `docs/qa/windows-smoke-checklist.md` results (browser 375/768/1280px, WebView2/CSP, native dialogs, native Windows tests) separately from automated tests. Never mutate real Game/Data folders for QA.
