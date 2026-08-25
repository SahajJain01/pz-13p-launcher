<div align="center">

# PZ 13th Pandemic Launcher

<p>A polished Windows launcher for the Project Zomboid "13th Pandemic" modpack. Detect, launch, optimize, and play in one click.</p>

<p>
  <img alt="Tauri" src="https://img.shields.io/badge/Tauri-2.x-24C8DB?logo=tauri&logoColor=white&style=for-the-badge" />
  <img alt="React" src="https://img.shields.io/badge/React-19-61DAFB?logo=react&logoColor=white&style=for-the-badge" />
  <img alt="TypeScript" src="https://img.shields.io/badge/TypeScript-5.x-3178C6?logo=typescript&logoColor=white&style=for-the-badge" />
  <img alt="Rust" src="https://img.shields.io/badge/Rust-Edition%202021-000000?logo=rust&logoColor=white&style=for-the-badge" />
  <img alt="Vite" src="https://img.shields.io/badge/Vite-7-646CFF?logo=vite&logoColor=white&style=for-the-badge" />
  <img alt="Windows" src="https://img.shields.io/badge/Windows-10%2F11-0078D4?logo=windows&logoColor=white&style=for-the-badge" />
  <img alt="Steam" src="https://img.shields.io/badge/Steam-Required-000000?logo=steam&logoColor=white&style=for-the-badge" />
  <br/>
  <img alt="Status" src="https://img.shields.io/badge/Platform-Windows%20only-informational?style=flat-square" />
  <img alt="PZ" src="https://img.shields.io/badge/Game-Project%20Zomboid-orange?style=flat-square" />
</p>

</div>

---

## Highlights

- Smart auto-detect of Steam and Workshop locations
- One-click Download opens the Workshop mod page in Steam
- One-click Play launches PZ with the correct `-cachedir`
- Optional optimizations copy performance files into the PZ install folder
- Built-in logging and a minimal settings panel

> Windows only. Tested with Steam installs and Workshop ID 3487726294.

## Quick Start

1) Subscribe to the 13th Pandemic Workshop mod (or click "Download" in the app).
2) Click "Refresh" once Steam finishes downloading the mod.
3) Optional: open Settings ? "Apply Optimizations" to copy extra performance files into your PZ install (skips if already applied).
4) Click "Play". The launcher starts Steam (if needed), sets `-cachedir` to the mod's Zomboid folder, and joins the server.

## How It Works

- Detects Steam via registry, finds your Workshop libraries, and locates the mod folder.
- Launches Project Zomboid through Steam with `-agentlib:zbNative --` followed by `-cachedir` pointing to the pseudo mod's Zomboid folder.
- Provides an optional optimization step that syncs the workshop's performance files into the game install if needed.

The launch arguments are kept in this order so the native agent receives its separator:

```text
-applaunch
108600
-agentlib:zbNative
--
-cachedir=<workshop>\\mods\\13thPandemic\\Zomboid
-connect=pz.13thpandemic.net
-port=16261
```

## Safety and Maintenance

Optimization is manifest-backed and reversible. The source is
`<workshop>\\mods\\13thPandemic\\ProjectZomboid`; before an existing game file is
overwritten, the original is copied to the backup root. New optimization files are
recorded as created and do not need a backup.

The launcher stores safety data outside the Data Folder:

```text
Backup root: <workshop>\\mods\\13thPandemic\\Launcher\\backup\\ProjectZomboid
Manifest:    <workshop>\\mods\\13thPandemic\\Launcher\\optimizations.json
Owner proof: <workshop>\\mods\\13thPandemic\\Launcher\\optimizations.owner
```

The owner sidecar contains the SHA-256 digest of the exact manifest bytes and an
independent copy of the complete ownership manifest written by Apply. Restore and
Delete Everything also require the backup tree to exactly match every overwritten
entry, and fail closed before mutating Game or Data when ownership state is missing,
extra, unsafe, or mismatched. This detects corruption or independent edits; it is
not cryptographic protection against a privileged attacker who can rewrite all
ownership files.

Apply publishes a verified pending manifest/owner pair before copying Game files
and commits it only after every copy verifies. Interrupted temporary, pending,
commit, and cleanup boundaries are recovered on the next maintenance operation:
verified state is rolled back with backups retained until success, while a boundary
that cannot yet have copied Game files is cleaned up safely.

Restore Original Files performs a full optimization undo: it restores every
manifested overwritten file from its backup and removes every manifested file that
Optimization added. It never removes unrelated files from the Game Folder. A
successful restore durably marks rollback complete before removing the backup set,
manifest, and owner sidecar, so interrupted cleanup can be retried. The next Apply
creates a fresh snapshot; if the source changed while a manifest exists, restore it
before applying again. Restore does not require the live optimization source after
a valid Apply.

The cleaning actions are deliberately different:

- **Delete Data** removes contents of the Data Folder
  (`<workshop>\\mods\\13thPandemic\\Zomboid`) except the complete `Lua` folder,
  complete `Mods` folder, and `options.ini`, matched case-insensitively. The Data
  Folder itself remains.
- **Delete Everything** removes all contents of the Data Folder with no exceptions,
  then performs the same full optimization undo in the Game Folder. It only removes
  files owned by the optimization manifest there; unrelated game files and the
  Workshop source are never deleted.

Delete Everything durably records `clearing_data` / `data_cleared` progress before
and after the ordered Data clear. If Game rollback fails afterward, the marker,
manifest, owner proof, and backups remain; retrying Delete Everything resumes the
rollback without pretending that Data was preserved or clearing it a second time.

Restore, Delete Data, and Delete Everything require a native confirmation dialog;
cancelling leaves the filesystem and native command state unchanged. Confirmation
is enforced inside each native command, so direct IPC callers cannot bypass it and
the React UI does not display a duplicate dialog. Unit tests exercise the extracted
approve/cancel boundary; the platform dialog itself is covered by the installed
Tauri plugin integration and requires interactive Windows QA.

Play holds the same OS maintenance lock from cachedir setup through process exit,
and every native maintenance entry point also refuses while
`ProjectZomboid64.exe` is active. `open_path` accepts only the canonical detected
Game, Workshop, or Data root.

If Project Zomboid has not appeared after two minutes, the launcher emits the
existing `pz-session-ended` payload with `found: false`, but keeps the maintenance
lease while it continues watching for a delayed start. A late process is tracked
through exit before maintenance becomes available. If Steam genuinely failed to
launch the game, fully exit Steam and the launcher, then reopen the launcher; with
Steam stopped, the old launch request cannot start concurrently with maintenance.

Filesystem mutations reject reparse points component-by-component, recheck the
canonical nearest existing ancestor immediately before use, and open copied files
with `FILE_FLAG_OPEN_REPARSE_POINT` on Windows. Rust's path APIs do not expose a
fully handle-relative recursive delete, so a privileged process that swaps a parent
directory in the final interval between the last invariant check and a delete can
still create an OS-level TOCTOU race. The launcher fails closed on every observable
reparse/invariant change and never weakens validation to accommodate that residual.

The new native commands are:

```text
get_optimization_status({ workshopPath })
restore_optimizations({ workshopPath })
delete_data({ workshopPath })
delete_everything({ workshopPath })
```

The existing commands, payloads, and `pz-session-launched` /
`pz-session-ended` events remain compatible.

## Screenshots

<!-- Drop your images into /public or /docs and update paths below -->
<!-- ![Launcher home](docs/screenshot-home.png) -->
<!-- ![Settings panel](docs/screenshot-settings.png) -->

## Development

### Prerequisites

- Node.js (18+) or [Bun](https://bun.sh/)
- Rust (stable), Cargo
- Windows build tools (MSVC) and WebView2
- [Tauri CLI](https://tauri.app/) 2.x

### Install dependencies

```bash
bun install   # or npm install
```

### Run in development

```bash
# Frontend dev server
bun run dev          # or npm run dev

# Tauri shell
bun run tauri dev    # or npm run tauri dev
```

### Build

```bash
bun run build        # or npm run build
bun run tauri build  # or npm run tauri build
```

### Lint & Test

```bash
bun run lint         # or npm run lint
bun x vitest run     # one-shot frontend tests
bun test             # watch-mode frontend tests, or npm test
bun run build        # TypeScript and production frontend build
cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check
cargo metadata --manifest-path src-tauri/Cargo.toml --no-deps
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
```

The repository already includes the standard React/Vite/Vitest development
tooling, so no React inspector package is added to `package.json` or `bun.lock`.
Optional inspection tooling must remain development-only: load an existing module
through a guarded dynamic import only when `import.meta.env.DEV` is true, expose an
`installReactDevTools(): void | Promise<void>` entry point, and treat an unavailable
optional module as a no-op. Do not add a static import for a package that is not
installed or ship it in the production bundle.

When that optional module exists, the safe integration shape is:

```ts
if (import.meta.env.DEV) {
  void import(/* @vite-ignore */ "./optional-react-devtools")
    .then(({ installReactDevTools }) => installReactDevTools())
    .catch(() => undefined);
}
```

Validation uses temporary fixtures and parsed configuration only. Do not run the
cleanup commands against a real Workshop, Data Folder, or Game Folder during QA.

## Troubleshooting

- "Mod not found" ? Click "Download" to open Steam; subscribe and wait for the download, then press "Refresh".
- "Optimizations already applied" ? The optimization files in your game folder match the workshop versions. No action needed.
- Steam not detected ? Make sure Steam is installed and has run at least once on this account.

## Contributing

PRs welcome! Please run lint, tests, and `cargo check` before submitting. Keep changes focused and consistent with the current style.
