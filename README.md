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

## What's new in v0.4.2

- **Installer:** v0.4.2 ships as an NSIS installer (`*-setup.exe`) only; the MSI and portable
  exe are no longer produced. What to do depends on how you installed v0.4.1:
  - **v0.4.1 `setup.exe`:** run the v0.4.2 setup. It upgrades the existing install in place.
  - **v0.4.1 `.msi`:** run the v0.4.2 setup. It finds the MSI install and removes it
    automatically before installing (Tauri's built-in MSI-to-NSIS migration; it matches
    the product name and the publisher, which v0.4.2 deliberately keeps unchanged). This
    follows the Tauri 2.12.4 installer template and is expected behaviour to confirm in the
    Windows smoke checklist.
  - **Portable exe:** switch manually: delete the portable exe, run the setup, and use the
    installed launcher.

  Preferences live in `%APPDATA%\com.administrator.tauri-app` and survive these steps. If
  you ever run the uninstaller yourself, leave **Delete application data** unchecked:
  checking it removes that folder, including your saved preferences.
- **Waiting state:** if the game has not appeared two minutes after Play, the launcher shows
  "Waiting for game..." instead of Ready and keeps Play and maintenance disabled until the
  game starts and exits (see Safety and Maintenance).
- **Visible errors:** failed Play, Download, Apply and Delete actions show one alert in the
  main panel (or inside Settings while it is open). Cancelling a native Delete dialog is only
  logged.
- **Fail-closed recovery:** a pending optimization whose ownership file is missing no longer
  deletes its backups. Status, Apply, Play, restore and both Delete actions refuse with a
  message naming the kept backup folder and the manual recovery steps: Steam's "Verify
  integrity of game files" restores overwritten files but does not remove files the
  optimization added, so delete the files listed as created in the pending manifest
  (`mods\13thPandemic\Launcher\optimizations.pending.json`) before deleting that manifest
  and the backup folder.
- **Hardening:** a strict Content-Security-Policy, the unused opener plugin removed, Tauri 2.12,
  "Project Zomboid is running" reported as its own error (Play says "already running"), and maintenance work moved off the
  async runtime.

## Quick Start

1) Subscribe to the 13th Pandemic Workshop mod (or click "Download" in the app).
2) Click "Refresh" once Steam finishes downloading the mod.
3) Optional: open Settings, select a RAM allocation from the archive, then click "Apply Optimization". There is no automatic allocation.
4) Click "Play". The launcher starts Steam (if needed), sets `-cachedir` to the mod's Zomboid folder, and joins the server.

## How It Works

- Detects Steam via registry, finds your Workshop libraries, and locates the mod folder.
- Launches Project Zomboid through Steam with `-cachedir` pointing to the pseudo mod's Zomboid folder.
- Provides an optional optimization step that syncs the workshop's performance files into the game install if needed.

v0.4.2 is one configurable release. **Enable zbNative agent** is off by default and saved per Workshop installation. With it disabled, launch arguments are:

```text
-applaunch
108600
-cachedir=<workshop>\\mods\\13thPandemic\\Zomboid
-connect=pz.13thpandemic.net
-port=16261
```

Enabling the agent inserts `-agentlib:zbNative` and `--` immediately after `108600`, before cachedir. Both are separate argv tokens. RAM selection affects the optimization-installed JSON, not the Play IPC payload.

## Required optimization archive

The launcher executable is a separate download. The source is a ZIP payload named `Launcher.xml`, at this exact location (there is no fallback to the old direct source folder):

```text
<workshopPath>\mods\13thPandemic\Launcher.xml
```

| Archive contents | Game Folder destination |
| --- | --- |
| `Launcher/ProjectZomboid/**` | Remove both wrapper folders |
| Selected `Launcher/Allocation/<N>GB/ProjectZomboid64.json` | `ProjectZomboid64.json` at Game root |
| Other regular non-preset files under `Launcher/` | Preserve paths relative to `Launcher/` |

All regular non-preset contents are copied recursively. Unselected presets are not installed. RAM choices are sorted positive integer `<N>GB` folders containing exactly `ProjectZomboid64.json`; there is no Automatic choice. Apply requires a selected available preset. Refresh clears a missing preset and disables Apply until another is selected. Preferences are not chosen based on installed system RAM.

The Rust ZIP reader snapshots the archive into OS temporary storage, validates every central directory entry, stages mapped files, and verifies every regular entry's decompression/CRC before Game mutation. It rejects traversal, absolute paths, Windows reserved names, links/reparse attributes, duplicate/case-equivalent destinations, malformed presets, overlapping entries, and file/directory conflicts. Supported compression is Stored or Deflate. Resource limits are 100,000 entries, 32 GiB each for compressed and total expanded data, 64 MiB central-directory metadata, and 64 KiB ZIP64 extension metadata. A construction-only reader prevents the pinned ZIP parser from falling back to unchecked end records; staging reuses verified metadata from the same immutable snapshot. Ambiguous alternative end records fail closed. Temporary snapshots/staging are removed on normal return; an abrupt process termination may leave OS temporary files, never authoritative recovery state.

## Preferences and IPC

Preferences live in Tauri's application config directory (normally `%APPDATA%\com.administrator.tauri-app\launcher-settings.json`), outside Data cleanup. A versioned file maps canonical Workshop identities to `{ useAgent, allocationGb }`. Writes are atomic and protected by an OS lock; invalid files fail closed rather than resetting saved values.

```text
get_launcher_settings({ workshopPath }) -> { useAgent, allocationGb }
set_launcher_settings({ workshopPath, useAgent, allocationGb }) -> saved settings
get_optimization_status({ workshopPath }) -> { state, files, destination_root, available_allocations }
play({ appid, workshopId, workshopPath })
apply_optimizations({ workshopPath })
```

Play and Apply read preferences natively; their payloads are unchanged. A missing or invalid optional archive clears the RAM selection and blocks Apply, but does not block Play or saving the agent preference. Corrupt preference storage still fails closed. All native actions and preference controls are disabled while an operation is active or a game session is playing. Failed saves retain the last confirmed UI value and report failure rather than success.

## Safety and Maintenance

Optimization is manifest-backed and reversible. Before an existing game file is
overwritten, the original is copied to the backup root. New optimization files are
recorded as created and do not need a backup.

The launcher stores safety data outside the Data Folder:

```text
Backup root: <workshop>\\mods\\13thPandemic\\Launcher\\backup\\ProjectZomboid
Manifest:    <workshop>\\mods\\13thPandemic\\Launcher\\optimizations.json
Owner proof: <workshop>\\mods\\13thPandemic\\Launcher\\optimizations.owner
```

The owner sidecar contains the SHA-256 digest of the exact manifest bytes and an
independent copy of the complete ownership manifest written by Apply. Delete
Everything's automatic restore also requires the backup tree to exactly match every overwritten
entry, and fail closed before mutating Game or Data when ownership state is missing,
extra, unsafe, or mismatched. This detects corruption or independent edits; it is
not cryptographic protection against a privileged attacker who can rewrite all
ownership files.

Apply publishes a verified pending manifest/owner pair before copying Game files
and commits it only after every copy verifies. Interrupted temporary, pending,
commit, and cleanup boundaries are recovered on the next maintenance operation:
verified state is rolled back with backups retained until success, while a boundary
that cannot yet have copied Game files is cleaned up safely.

The cleaning actions are deliberately different:

- **Delete Data** removes contents of the Data Folder
  (`<workshop>\\mods\\13thPandemic\\Zomboid`) except the complete `Lua` folder,
  complete `Mods` folder, and `options.ini`, matched case-insensitively. The Data
  Folder itself remains.
- **Delete Everything** removes all contents of the Data Folder with no exceptions,
  then automatically performs the full optimization undo in the Game Folder. It
  restores every manifested overwritten file from its backup and removes every
  manifested file that Optimization added. Unrelated Game files and Workshop contents outside the Data Folder remain untouched.

**Both cleaning actions preserve the required top-level Launcher.xml**, because it is outside Data. Old nested copies under Data/Workshop are still deleted. Cleanup scope is not broadened. Delete Everything has no Data exceptions. The Data root itself remains. Preferences and backup state remain outside it. Changing archive bytes or selected allocation after Apply requires Delete Everything before reapplying; reverting the choice/source to the applied identity remains idempotent. Successful restore removes the manifest, owner proof, and backup set. Legacy v0.3.0 manifests remain restorable without an archive.

Delete Everything durably records `clearing_data` / `data_cleared` progress before
and after the ordered Data clear. If Game rollback fails afterward, the marker,
manifest, owner proof, and backups remain; retrying Delete Everything resumes the
rollback without pretending that Data was preserved or clearing it a second time.

Delete Data and Delete Everything require a native confirmation dialog;
cancelling leaves the filesystem and native command state unchanged. Confirmation
is enforced inside each native command, so direct IPC callers cannot bypass it and
the React UI does not display a duplicate dialog. Every destructive native entry
point requires a `Confirmed` value, which production code obtains only from
`require_confirmation`'s dialog answer. `maintenance::confirm(bool)` is `pub(crate)`,
so this is guaranteed by convention and code review, not by the compiler: the token
makes skipping the dialog explicit and easy to find. Unit tests cover the approve/cancel
boundary and the token; the platform dialog itself is not exercised by automated
tests and requires interactive Windows QA (see `docs/qa/windows-smoke-checklist.md`).

Play holds the same OS maintenance lock from cachedir setup through process exit,
and every native maintenance entry point also refuses while
`ProjectZomboid64.exe` is active. `open_path` accepts only the canonical detected
Game, Workshop, or Data root.

If Project Zomboid has not appeared after two minutes, the launcher emits the
existing `pz-session-ended` payload with `found: false`, but keeps the maintenance
lease while it continues watching for a delayed start. The launcher shows a distinct
"Waiting for game..." state (not "Ready") and keeps Play and maintenance disabled.
A late process is tracked through exit; native then releases the lease and emits
the normal `pz-session-ended` payload with `found: true`, which returns the UI to
Ready. If Steam genuinely failed to
launch the game, fully exit Steam and the launcher, then reopen the launcher; with
Steam stopped, the old launch request cannot start concurrently with maintenance.

Filesystem mutations reject reparse points component-by-component, recheck the
canonical nearest existing ancestor immediately before use, and open copied files
with `FILE_FLAG_OPEN_REPARSE_POINT` on Windows. Rust's path APIs do not expose a
fully handle-relative recursive delete, so a privileged process that swaps a parent
directory in the final interval between the last invariant check and a delete can
still create an OS-level TOCTOU race. The launcher fails closed on every observable
reparse/invariant change and never weakens validation to accommodate that residual.

The new user-facing maintenance commands are:

```text
get_optimization_status({ workshopPath })
delete_data({ workshopPath })
delete_everything({ workshopPath })
```

The restore_optimizations command remains registered as a backward-compatible
rollback boundary, but Settings does not expose it as a separate action.
Delete Everything is the user-facing restore flow.

The existing commands, payloads, and `pz-session-launched` /
`pz-session-ended` events remain compatible.

## Screenshots

<!-- Drop your images into /public or /docs and update paths below -->
<!-- ![Launcher home](docs/screenshot-home.png) -->
<!-- ![Settings panel](docs/screenshot-settings.png) -->

## Development

### Prerequisites

- Node.js (22.12+ when using Node/Vite) or [Bun](https://bun.sh/)
- Rust 1.89+ (file-lock API), Cargo
- Windows build tools (MSVC) and WebView2 to build and run the launcher
- [Tauri CLI](https://tauri.app/) 2.x

Linux is a supported **development and test** host: every automated gate below runs
there (Windows-only code sits behind `cfg(windows)` with stubs). The launcher itself
only targets Windows. For the Windows cross-check from Linux install
[`cargo-xwin`](https://github.com/rust-cross/cargo-xwin), the
`x86_64-pc-windows-msvc` Rust target, and LLVM 21 (`llvm-rc`, `lld`).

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
export PATH=$HOME/.bun/bin:$PATH   # if Bun is installed per-user
bun run lint         # or npm run lint
bun run test:run     # one-shot frontend tests (same as bun x vitest run)
bun run test         # Vitest watch mode; do not use Bun’s native test runner
bun run build        # TypeScript and production frontend build
bun install --frozen-lockfile # reproducible dependency verification
cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check
cargo metadata --manifest-path src-tauri/Cargo.toml --no-deps
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets   # expect 0 warnings

# Windows cross-check from Linux (compiles cfg(windows) code; does not run it)
PATH=/usr/lib/llvm-21/bin:$PATH cargo xwin check --manifest-path src-tauri/Cargo.toml --target x86_64-pc-windows-msvc --all-targets
PATH=/usr/lib/llvm-21/bin:$PATH cargo xwin clippy --manifest-path src-tauri/Cargo.toml --target x86_64-pc-windows-msvc --all-targets
```

All of these run on Linux. Native tests use temporary fixtures only. Tests that need
Windows (junctions/reparse points, drive-letter paths, the real-process guard) are
compiled out on Linux and must be run with `cargo test` on a Windows machine; that and
the GUI checks are listed in `docs/qa/windows-smoke-checklist.md`.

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

For browser layout and keyboard QA, run the dev server and open `/qa/preview.html`.
This development-only fixture simulates IPC; it cannot launch the game or mutate
native files. It is not included in the production entry point.

## Release verification

Commit both `bun.lock` and `src-tauri/Cargo.lock`. Before publishing, run the commands above plus `bun run tauri build` (produces the NSIS installer), and work through `docs/qa/windows-smoke-checklist.md` (browser layout/keyboard QA at 375/768/1280px, WebView2/CSP, native dialogs, native Windows tests) using temporary fixtures only. Run four independent read-only reviews (native safety, frontend integration, requirements/tests, release readiness) against the same source; reconcile findings and rebuild artifacts after fixes. Record commit, tag, artifact SHA-256 hashes, executed checks, and limitations. Do not claim browser or native-dialog QA from jsdom tests alone.

## Troubleshooting

- No RAM presets: check the exact archive path shown in Settings, update the Workshop item in Steam, then Refresh. The old loose ProjectZomboid folder and nested archive path are not Apply fallbacks. Native validation errors appear inline.
- No extension rename or pre-extracted Launcher folder is required. Extraction uses private temporary staging. Launcher/maintenance.lock is concurrency bookkeeping, not proof of extraction.
- Nested archives such as jre64.xml are not recursively unpacked; put expanded runtime files under Launcher/ProjectZomboid/jre64/. Do not include a common ProjectZomboid64.json alongside allocation presets: they collide at the Game destination.
- The v0.4.x archive layout follows the distributor's folder screenshots. The actual new archive was unavailable during validation; tests use representative fixtures, not that payload.

- "Mod not found" ? Click "Download" to open Steam; subscribe and wait for the download, then press "Refresh".
- "Optimizations already applied" ? The optimization files in your game folder match the workshop versions. No action needed.
- Steam not detected ? Make sure Steam is installed and has run at least once on this account.
- Stuck on "Waiting for game..." ? Steam did not start the game. Fully exit Steam (tray icon > Exit), close and reopen the launcher, then press Play again.
- Old version still listed after upgrading ? The v0.4.2 setup normally removes a v0.4.1 MSI install itself. If an old entry remains (for example, the MSI removal was cancelled), uninstall it from Settings > Apps. Leave **Delete application data** unchecked in any uninstaller to keep your preferences.

## Contributing

PRs welcome! Please run lint, tests, and `cargo check` before submitting. Keep changes focused and consistent with the current style.
