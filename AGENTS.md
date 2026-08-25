# PROJECT KNOWLEDGE BASE

**Generated:** 2026-08-25T12:00:00+07:00  
**Commit:** 0b8f18d  
**Branch:** release/v0.3.0

## OVERVIEW

Windows-focused Tauri 2 desktop launcher for the Project Zomboid “13th Pandemic” Workshop modpack. The React 19/Vite frontend owns UI state and IPC calls; the Rust 2021 backend owns Steam discovery, filesystem work, process launch, and lifecycle events.

## STRUCTURE

```text
./
├── index.html                 # Vite/Tauri frontend document
├── src/                       # flat React/TypeScript UI and colocated tests
│   ├── main.tsx               # React.StrictMode bootstrap
│   ├── app.tsx                # main UI/controller and Tauri IPC wiring
│   ├── app.css                # launcher styles
│   └── app.test.tsx            # Vitest + Testing Library suite
├── src-tauri/                 # native Tauri package
│   ├── src/main.rs            # Tauri wiring and compatibility command wrappers
│   ├── src/discovery.rs, paths.rs, launch.rs # native discovery/path/launch policy
│   ├── src/optimization/      # manifest, backup, restore, and cleanup policy
│   ├── src/safety_tests.rs    # tempfile-backed native safety tests
│   ├── tauri.conf.json        # dev/build/window/bundle integration
│   └── capabilities/default.json # window permissions
├── public/                    # static web assets
└── root tooling               # Bun, TypeScript, ESLint, Vite, Nix/direnv
```

## WHERE TO LOOK

| Task | Location | Notes |
| --- | --- | --- |
| Change UI states or controls | `src/app.tsx` | Single stateful `App`; status is `not_found`, `ready`, or `playing`. |
| Change frontend/native IPC | `src/app.tsx`, `src-tauri/src/main.rs`, native modules | Keep command names, payload fields, and event names synchronized. |
| Detect Steam/Workshop or PZ | `src-tauri/src/main.rs` | Registry lookup, Steam library parsing, and exact Workshop layouts live here. |
| Change launch behavior | `src-tauri/src/launch.rs`, `src-tauri/src/main.rs` | `play` starts Steam/PZ with the release-specific argument sequence and emits session lifecycle events. |
| Change optimization/cleanup | `src-tauri/src/optimization/`, `src-tauri/src/main.rs` | Apply, status, full restore, and Data-folder cleanup use the manifest-owned safety contract. |
| Change Tauri permissions | `src-tauri/capabilities/default.json` | Update permissions deliberately with native API changes. |
| Change dev/build integration | `vite.config.ts`, `src-tauri/tauri.conf.json` | Vite port is fixed at `1420`; Tauri expects `../dist`. |
| Add or update tests | `src/app.test.tsx`, `src-tauri/src/safety_tests.rs` | Frontend tests mock Tauri APIs/events; native tests use temporary fixtures only. |

## CODE MAP

Symbol | Type | Location | Refs | Role
--- | --- | --- | --- | ---
`main` | frontend entry | `src/main.tsx` | `index.html` | Creates the React root and renders `App`. |
`App` | React component | `src/app.tsx` | `src/main.tsx`, `src/app.test.tsx` | Owns launcher state, controls, IPC calls, and event listeners. |
`main` | Tauri entry | `src-tauri/src/main.rs` | Cargo binary | Builds the Tauri app and registers commands. |
`auto_detect` | Tauri command | `src-tauri/src/main.rs` | `App` | Finds Steam, PZ installation, and Workshop item. |
`open_workshop` / `open_path` | Tauri commands | `src-tauri/src/main.rs` | `App` | Opens Steam Workshop or a discovered folder. |
`play` | Tauri command | `src-tauri/src/main.rs` | `App` | Launches PZ with the Workshop cachedir and watches exit. |
`apply_optimizations` | Tauri command | `src-tauri/src/main.rs` | `App` | Copies optional performance files into the PZ install. |
`resolve_game_root` | Tauri command | `src-tauri/src/main.rs` | `App` | Resolves the installed Project Zomboid directory. |
`get_optimization_status` | Tauri command | `src-tauri/src/main.rs`, `src-tauri/src/optimization/` | `App` | Reports manifest/source/destination optimization state. |
`restore_optimizations` | Tauri command | `src-tauri/src/main.rs`, `src-tauri/src/optimization/` | Internal compatibility path | Provides the rollback boundary used by Delete Everything; Settings does not expose a separate restore action. |
`delete_data` | Tauri command | `src-tauri/src/main.rs`, `src-tauri/src/optimization/` | `App` | Clears Data-folder contents while preserving the named exceptions. |
`delete_everything` | Tauri command | `src-tauri/src/main.rs`, `src-tauri/src/optimization/` | `App` | Clears Data-folder contents, then undoes only manifest-owned Game-folder changes. |

LSP servers and codegraph tools were unavailable during generation; refs above are direct import, command-registration, and test-usage relationships, not measured reference counts.

## SAFETY CONTRACT

- This no-agent release's `play` argument sequence is: `-applaunch`, `108600`, `-cachedir=<workshop>\\mods\\13thPandemic\\Zomboid`, `-connect=pz.13thpandemic.net`, `-port=16261`. The sibling `v0.3.0-agent` release inserts `-agentlib:zbNative`, `--` after `108600`.
- Optimization source is `<workshop>\\mods\\13thPandemic\\ProjectZomboid`.
- Backups are outside the Data Folder at `<workshop>\\mods\\13thPandemic\\Launcher\\backup\\ProjectZomboid`.
- The manifest is `<workshop>\\mods\\13thPandemic\\Launcher\\optimizations.json`; it records normalized relative paths, source hashes, destination identity, and whether each file was created or overwritten.
- The integrity sidecar is `<workshop>\\mods\\13thPandemic\\Launcher\\optimizations.owner`; it contains the SHA-256 digest of the exact serialized manifest bytes written by Apply. Missing, unsafe, or mismatched sidecars fail closed. This is corruption/tamper detection, not protection against a privileged attacker able to rewrite both files.
- Apply is idempotent for an unchanged source. If the source changes while a manifest exists, require Delete Everything's automatic restore before applying again.
- Delete Everything's full restore restores every manifest-owned overwritten file from its verified backup and removes every manifest-owned file that Apply created. It never removes unrelated Game-folder files; after success, remove the manifest and backup set so the next Apply creates a fresh snapshot.
- `delete_data` clears the Data Folder contents except the complete `Lua` folder, complete `Mods` folder, and `options.ini`, matched case-insensitively. The Data Folder root remains.
- `delete_everything` clears all Data Folder contents, then performs the same full optimization undo in the Game Folder. It never deletes unrelated Game-folder files or Workshop sources.
- `Delete Data` and `Delete Everything` are confirmed inside their native Tauri command boundary with `tauri-plugin-dialog` before mutation. Delete Everything performs its automatic Game-folder restore only after the same confirmation. Native cancellation or dialog errors must perform no mutation. This is a native-only UI contract: headless/test helper paths intentionally bypass the dialog and exercise mutation logic with temporary fixtures. The capability retains `dialog:allow-open` and adds `dialog:allow-confirm`.
- New command payloads are exactly `{ workshopPath }`: `get_optimization_status`, `restore_optimizations`, `delete_data`, and `delete_everything`.
- Validate trusted roots and normalized relative paths; reject traversal, absolute manifest paths, and reparse points/junctions. Do not use shell-based filesystem mutation.

## CONVENTIONS

- Bun is the primary JavaScript package manager/runtime (`bun.lock`); npm is the documented fallback.
- Frontend logic intentionally remains concentrated in `src/app.tsx`; do not invent a component/service hierarchy for small changes.
- Use the existing typed status union and `Record<Status, ...>` maps for UI state labels/messages.
- Frontend/native contracts use Tauri `invoke`/`listen`; Rust command parameters are serialized across this boundary, so preserve current payload shapes.
- The frontend does not call `confirm` for destructive actions. It invokes `delete_data` and `delete_everything` once each, handles native cancellation/errors, keeps the destructive-operation lock through IPC settlement, and refreshes optimization status after successful completion. Delete Everything's native command owns the automatic restore.
- Tests use colocated `*.test.tsx`, Vitest, jsdom, React Testing Library, and mocked `@tauri-apps` APIs. Assertions target rendered behavior and exact IPC payloads.
- Native safety tests use `tempfile` fixtures and must never mutate a real Steam, Workshop, Data, or Game folder.
- TypeScript is strict, no-emit, bundler-mode, and rejects unused locals/parameters and switch fallthrough. ESLint uses the flat TypeScript/React configuration.
- Native code is Windows-oriented: registry-based Steam discovery, `steam.exe`, Windows path conversion, `winreg`, and `sysinfo` are intentional.
- React inspection tooling is package-free by default. If an optional module is later available, load it only through a guarded `import.meta.env.DEV` dynamic import exposing `installReactDevTools(): void | Promise<void>`; do not add a static import for an unavailable package or ship it in production.
- The production target is Windows, while `flake.nix`/`.envrc` provide an optional Linux-oriented Tauri development shell.

## ANTI-PATTERNS (THIS PROJECT)

- Do not reintroduce the removed mod-folder move, restore, junction, or linkage flow. The current model reads Workshop files and launches with a cachedir.
- Do not change the canonical cachedir from `<workshop>\\mods\\13thPandemic\\Zomboid`.
- Do not change the optimization source layout from `<workshop>\\mods\\13thPandemic\\ProjectZomboid` without coordinated frontend/backend changes.
- Do not treat the backup or manifest as user data: keep them at `<workshop>\\mods\\13thPandemic\\Launcher\\backup\\ProjectZomboid` and `<workshop>\\mods\\13thPandemic\\Launcher\\optimizations.json`.
- Do not make Delete Everything's automatic restore partial: it must restore all overwritten manifest entries and remove all created manifest entries, while leaving unrelated Game-folder files untouched.
- Do not broaden `delete_data`: preserve `Lua`, `Mods`, and `options.ini` case-insensitively.
- Do not broaden `delete_everything`: clear only Data-folder contents plus manifest-owned optimization changes; never delete unrelated Game-folder files or Workshop sources.
- Do not treat a missing Workshop item as installed. If PZ is not installed, `auto_detect` must not launch Steam or open the Workshop page.
- Do not rename or silently reshape the existing six registered commands, the four new safety commands, or the `pz-session-launched` / `pz-session-ended` events.
- Do not assume the runtime is cross-platform; Steam registry lookup and `steam.exe` are supported production assumptions.
- Do not rely on CI, release automation, signing, or artifact publishing: none exists in this repository.

## COMMANDS

```bash
bun install
bun run dev
bun run tauri dev
bun run build
bun run tauri build
bun run lint
bun x vitest run
bun test
cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check
cargo metadata --manifest-path src-tauri/Cargo.toml --no-deps
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
```

Run frontend lint, one-shot tests, and build for UI changes. Run `cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check`, manifest-scoped metadata, native tests, and `cargo check --manifest-path src-tauri/Cargo.toml` for native/config changes; use the Tauri build when packaging or native integration changes. Validation must use temporary fixtures and parsed configuration, with no real user-data mutation.

## NOTES

- Tauri runs `bun run dev` before development and `bun run build` before packaging; Vite uses strict port `1420`, optional HMR port `1421`, and ignores `src-tauri` while watching.
- The current release branch is `release/v0.3.0`; the package, Cargo, and Tauri metadata report `0.3.0`. Keep those three values synchronized for future release work.
- Native safety tests cover launch argv, manifest-backed apply/restore, rollback, path validation, and Data-folder cleanup with `tempfile` fixtures. There are no coverage thresholds, CI workflows, or deployment scripts.
- Keep this root file as the sole scoped guidance; preserve the native module boundaries under `src-tauri/src/` and the colocated frontend test structure unless a domain gains independent module ownership.
