<div align="center">

# PZ 13th Pandemic Launcher

<p>A polished Windows launcher for the Project Zomboid "13th Pandemic" modpack. Install, update, optimize, and play in one click.</p>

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

- Installs the modpack itself into a folder you choose (no Steam Workshop subscription needed)
- Updates download only the files that changed, and every file is checked before it is used
- One-click Play starts Project Zomboid through Steam and joins the server
- Imports an existing Steam Workshop copy, including your saves, without downloading it again
- Verify files / Repair fix damaged or deleted modpack files
- The launcher updates itself
- Optional optimizations copy performance files into the Project Zomboid install folder

> Windows 10/11 only. Steam and Project Zomboid must be installed.

## For players

### Install (first time)

1. Download and run the launcher setup (`PZ 13th Pandemic_<version>_x64-setup.exe`).
2. Open the launcher. It shows the **Install folder**, by default
   `%LOCALAPPDATA%\13thPandemic`. Click **Change folder** to pick another one. The folder must:
   - be on a local drive of this PC (not a network drive, USB stick or the drive's root);
   - be empty, not exist yet, or already hold a 13th Pandemic install from this launcher (for
     example after reinstalling the launcher with **Delete application data** checked);
   - not be inside Program Files, Windows, OneDrive, Dropbox, Google Drive or iCloud Drive;
   - not be inside a Steam library or the Project Zomboid folder.
3. Click **Install**. The full modpack is about **7.7 GB** to download and about **11.7 GB**
   on disk. A progress bar shows the step, size, file count and time left.
   **Cancel** stops it; the files downloaded so far are kept, and the next **Install** carries
   on from there.
4. When the button says **Play**, click it. The launcher starts Steam (if needed), starts
   Project Zomboid with the modpack, and joins the server.

You choose the folder once. After the modpack is installed the folder cannot be changed from
the launcher (only while it is still empty or missing).

### Already have the Steam Workshop copy? Import it

If the launcher finds the old 13th Pandemic Steam Workshop item, it offers **Import from Steam
Workshop copy**. Import copies the modpack **and your saves** (everything in its `Zomboid`
folder) into the install folder, then downloads only what differs from the current release.
On a typical PC the copy takes a few minutes and the download afterwards is usually small.

- If the Workshop copy still has **optimizations applied** to the game folder, Import stops and
  shows **Restore original game files on the old Workshop copy**. Click it, confirm, and the
  import runs again. (The same button is in Settings → Optimization.)
- If the Workshop copy is in a Steam library reached through a linked folder (a symbolic link
  or junction), the launcher cannot check it. Add that library in Steam under its real folder,
  or skip the import and click **Install** instead.
- Linked folders inside the Workshop copy are not copied; the launcher tells you how many it
  skipped.
- When the import has finished, you can unsubscribe from the Workshop item in Steam.
  **Unsubscribing deletes the Workshop copy, including any saves inside it.** Saves made before
  the import were copied; anything you play through the Workshop copy afterwards is not.

### Updates

When the server owner publishes a new modpack release, the main button says **Update** and
Play is blocked until you update, so your files always match the server. Click **Update**; only
changed files are downloaded. Like Install, **Cancel** keeps what was downloaded so far.

Files you edit that the modpack treats as your own settings (`options.ini` and everything under
`Zomboid\Lua\`) are only installed when they are missing, so your changes survive updates. Your
saves, logs and any file the modpack does not list are never touched. A modpack file you edited
that a new release removes is left in place.

If an update was interrupted (power cut, crash, Cancel), the launcher says so and Play stays
blocked until **Update** finishes it.

### Offline

If the update server cannot be reached, you can still **Play** the last fully installed
release; a warning says the server could not be reached. You cannot join the server while
offline anyway. Install, interrupted updates and Repair need the connection.

### Verify files and Repair

- **Settings → Modpack → Verify files** re-checks every installed file against the release and
  repairs any that are damaged or changed, downloading only what it needs. For the full pack
  this takes about a minute or longer, depending on the disk.
- After **Delete Data** or **Delete Everything** (Settings → Cleaning), some modpack files are
  gone, so the main button says **Repair** and Play is blocked until you click it. Repair is the
  same check as Verify files. It needs the update server.

### Launcher updates

When a new launcher version is published, a banner says "Launcher update <version> available"
with **Update now** and **Later**. Update now downloads it, installs it silently and restarts
the launcher. It is disabled while Project Zomboid is running or a modpack task is running.
Later hides it until the next start.

### Upgrading from v0.4.x

v0.4.x launchers cannot update themselves: download and run the v0.5.0 setup once.

- **Installed with a `setup.exe`:** the v0.5.0 setup upgrades it in place.
- **Installed with the `.msi`:** the v0.5.0 setup finds the MSI install and removes it before
  installing (Tauri's MSI-to-NSIS migration; it relies on the unchanged product name and
  publisher). If an old entry is still listed afterwards, uninstall it from Settings → Apps.
- **Portable exe:** delete the portable exe, run the setup, and use the installed launcher.

Then open the launcher and **Import** your Workshop copy (above). Your launcher preferences
live in `%APPDATA%\com.administrator.tauri-app` and are kept. If you ever run an uninstaller,
leave **Delete application data** unchecked: checking it removes your saved preferences and
the remembered install folder (the modpack files and saves in the install folder stay).

Going back to a v0.4.x launcher after using v0.5.0 is not supported: v0.4.x cannot read the
newer preferences file and refuses to load preferences.

### Cleaning

Settings → Cleaning has two actions; both ask for confirmation first.

- **Delete Data** empties the Data Folder (`<install folder>\mods\13thPandemic\Zomboid`)
  except the `Lua` folder, the `Mods` folder and `options.ini`.
- **Delete Everything** empties the whole Data Folder, **including saves**, and then undoes any
  applied optimization in the game folder.

Afterwards click **Repair** to restore the modpack files.

## For server owners

- [docs/hosting-windows.md](docs/hosting-windows.md): one-time setup of the Windows 10 server
  (folders, DNS, firewall, Caddy with automatic HTTPS, running Caddy as a service).
- [docs/publishing.md](docs/publishing.md): your pack folder (the master copy) and the order of
  a modpack update, signing keys, publishing a modpack release with `publish.bat`, `verify`,
  pruning old releases, publishing a launcher update (with the staging → production handover
  table), key backups, changing the pack key, and the disaster runbook.

## What's new in v0.5.0

- **Self-hosted modpack.** The pack no longer comes from the Steam Workshop (its file-count
  limit blocked the 13th Pandemic pack). The launcher installs it into its own install folder
  from the owner's server, signed with the owner's key, and verifies every file.
- **Delta updates.** Only changed files are downloaded. Play is blocked until the install
  matches the published release, except offline.
- **Workshop import**, **Verify files**, **Repair**, and **launcher self-update** (above).
- Everything that was relative to the Workshop item (Data folder, `-cachedir`, `Launcher.xml`,
  optimization backups and state) is now relative to the install folder, with the same layout.

## How It Works

- The install folder mirrors the Workshop item's layout: `mods\13thPandemic\Zomboid` is the Data
  folder, `mods\13thPandemic\Launcher.xml` the optimization archive, and
  `mods\13thPandemic\Launcher\` the optimization state. Download state lives in `.pack\`.
- Each release is a signed `channel/stable.json` pointing at a release list (manifest) of every
  file with its SHA-256, stored in ~32 MiB compressed packs. The launcher checks the signature
  with the public key built into it, then the manifest hash, then every file's hash, and
  downloads only the byte ranges of files it lacks.
- Play launches Project Zomboid through Steam. With the agent disabled (default), the arguments
  are:

```text
-applaunch
108600
-cachedir=<installRoot>\mods\13thPandemic\Zomboid
-connect=13thpandemic.mywire.org
-port=16261
```

**Enable zbNative agent** (Settings → Launch options, off by default, saved per install folder)
inserts `-agentlib:zbNative` and `--` immediately after `108600`, before cachedir. Both are
separate argv tokens. RAM selection affects the optimization-installed JSON, not the Play IPC
payload.

## Required optimization archive

The optimization source is a ZIP payload named `Launcher.xml`, shipped inside the modpack at
this exact location (there is no fallback to the old direct source folder):

```text
<installRoot>\mods\13thPandemic\Launcher.xml
```

| Archive contents | Game Folder destination |
| --- | --- |
| `Launcher/ProjectZomboid/**` | Remove both wrapper folders |
| Selected `Launcher/Allocation/<N>GB/ProjectZomboid64.json` | `ProjectZomboid64.json` at Game root |
| Other regular non-preset files under `Launcher/` | Preserve paths relative to `Launcher/` |

All regular non-preset contents are copied recursively. Unselected presets are not installed. RAM choices are sorted positive integer `<N>GB` folders containing exactly `ProjectZomboid64.json`; there is no Automatic choice. Apply requires a selected available preset. Refresh clears a missing preset and disables Apply until another is selected. Preferences are not chosen based on installed system RAM.

Apply also refuses while the old Steam Workshop copy still has optimizations applied to the game
folder (restore them first), so two copies never own the same game files.

The Rust ZIP reader snapshots the archive into OS temporary storage, validates every central directory entry, stages mapped files, and verifies every regular entry's decompression/CRC before Game mutation. It rejects traversal, absolute paths, Windows reserved names, links/reparse attributes, duplicate/case-equivalent destinations, malformed presets, overlapping entries, and file/directory conflicts. Supported compression is Stored or Deflate. Resource limits are 100,000 entries, 32 GiB each for compressed and total expanded data, 64 MiB central-directory metadata, and 64 KiB ZIP64 extension metadata. A construction-only reader prevents the pinned ZIP parser from falling back to unchecked end records; staging reuses verified metadata from the same immutable snapshot. Ambiguous alternative end records fail closed. Temporary snapshots/staging are removed on normal return; an abrupt process termination may leave OS temporary files, never authoritative recovery state.

## Preferences and IPC

Preferences live in Tauri's application config directory (normally `%APPDATA%\com.administrator.tauri-app\launcher-settings.json`), outside Data cleanup. The file (version 2) holds the chosen `installRoot` and maps canonical install-folder identities to `{ useAgent, allocationGb }`; a v0.4.x version 1 file is upgraded on the next save. Writes are atomic and protected by an OS lock (`launcher-settings.lock`, waited on for up to 5 s); invalid files fail closed rather than resetting saved values.

Every command error is a string `[E_CODE] message`; the UI matches on the code and shows the message.

```text
get_install_state() -> { installRoot, defaultInstallRoot, installedRelease, inProgress, legacyWorkshopPath, needsRepair }
choose_install_root({ path }) -> same shape as get_install_state
check_pack_update() -> { channelRelease, installedRelease, upToDate, offline, downloadBytes, channelOlder, needsRepair }
sync_pack() / verify_pack() -> { release, downloadedBytes, files }
import_workshop() -> { copiedFiles, copiedBytes, skippedLinks }
cancel_sync(), prepare_self_update()
event pack-sync-progress: { phase, doneBytes, totalBytes, doneFiles, totalFiles }

get_launcher_settings({ workshopPath }) -> { useAgent, allocationGb }
set_launcher_settings({ workshopPath, useAgent, allocationGb }) -> saved settings
get_optimization_status({ workshopPath }) -> { state, files, destination_root, available_allocations }
play({ appid, workshopId, workshopPath })
apply_optimizations({ workshopPath })
```

The `workshopPath` field name is kept for compatibility; it now carries the install folder. Play and Apply read preferences natively; their payloads are unchanged. A missing or invalid optional archive clears the RAM selection and blocks Apply, but does not block Play or saving the agent preference. Corrupt preference storage still fails closed for preferences, but never blocks Delete Data / Delete Everything on the default install folder once it holds an install. All native actions and preference controls are disabled while an operation is active or a game session is playing. Failed saves retain the last confirmed UI value and report failure rather than success.

## Safety and Maintenance

The modpack sync only touches files listed in an installed release: it replaces managed files
whose hash differs, writes seed files (`options.ini`, `Zomboid\Lua\**`) only when missing,
deletes files a new release dropped only while they are unchanged, and never touches anything
else. A download that fails any check aborts before the install folder changes. An interrupted
update is recorded in `.pack\installed.json` and finished by the next Update.

Optimization is manifest-backed and reversible. Before an existing game file is
overwritten, the original is copied to the backup root. New optimization files are
recorded as created and do not need a backup.

The launcher stores safety data outside the Data Folder:

```text
Backup root: <installRoot>\\mods\\13thPandemic\\Launcher\\backup\\ProjectZomboid
Manifest:    <installRoot>\\mods\\13thPandemic\\Launcher\\optimizations.json
Owner proof: <installRoot>\\mods\\13thPandemic\\Launcher\\optimizations.owner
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
  (`<installRoot>\\mods\\13thPandemic\\Zomboid`) except the complete `Lua` folder,
  complete `Mods` folder, and `options.ini`, matched case-insensitively. The Data
  Folder itself remains.
- **Delete Everything** removes all contents of the Data Folder with no exceptions,
  then automatically performs the full optimization undo in the Game Folder. It
  restores every manifested overwritten file from its backup and removes every
  manifested file that Optimization added. Unrelated Game files and install-folder contents outside the Data Folder remain untouched.

Both actions mark the install as needing repair before they delete anything, so Play stays
blocked until Repair (Verify files) restores the modpack files they removed.

**Both cleaning actions preserve the required top-level Launcher.xml**, because it is outside Data. Old nested copies under Data are still deleted. Cleanup scope is not broadened. Delete Everything has no Data exceptions. The Data root itself remains. Preferences and backup state remain outside it. Changing archive bytes or selected allocation after Apply requires Delete Everything before reapplying; reverting the choice/source to the applied identity remains idempotent. Successful restore removes the manifest, owner proof, and backup set. Legacy v0.3.0 manifests remain restorable without an archive.

Delete Everything durably records `clearing_data` / `data_cleared` progress before
and after the ordered Data clear. If Game rollback fails afterward, the marker,
manifest, owner proof, and backups remain; retrying Delete Everything resumes the
rollback without pretending that Data was preserved or clearing it a second time.

Delete Data, Delete Everything and the restore on the old Workshop copy require a native
confirmation dialog; cancelling leaves the filesystem and native command state unchanged.
Confirmation is enforced inside each native command, so direct IPC callers cannot bypass it and
the React UI does not display a duplicate dialog. Every destructive native entry
point requires a `Confirmed` value, which production code obtains only from
`require_confirmation`'s dialog answer. `maintenance::confirm(bool)` is `pub(crate)`,
so this is guaranteed by convention and code review, not by the compiler: the token
makes skipping the dialog explicit and easy to find. Unit tests cover the approve/cancel
boundary and the token; the platform dialog itself is not exercised by automated
tests and requires interactive Windows QA (see `docs/qa/windows-smoke-checklist.md`).

The old Steam Workshop copy is trusted only for reading its optimization status and restoring
its original game files; Delete Data and Delete Everything never accept it.

Play holds the same OS maintenance lock from cachedir setup through process exit,
and every native maintenance entry point, modpack sync and import also refuses while
`ProjectZomboid64.exe` is active. `open_path` accepts only the canonical Game,
install, or Data root.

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

The restore_optimizations command remains registered as the rollback boundary Delete
Everything uses; the UI calls it directly only for "Restore original game files on the old
Workshop copy". The existing commands, payloads, and `pz-session-launched` /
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
cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check   # the workspace: launcher, pack-core, pz13p-publish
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
cleanup commands against a real install folder, Workshop, Data Folder, or Game Folder during QA.

`src-tauri/distribution.json` holds the update server's base URL, the channel name and the
pack-signing public keys (`pack_public_keys`, 1 to 4; a release signed by any of them is
accepted, which makes a pack key change possible without an outage). The committed values point
at a local staging server (`http://127.0.0.1:8787`) with the staging pack key, and
`tauri.conf.json` carries the staging updater key; release builds refuse all three on purpose.
Production values are filled in for a launcher release (handover table in
[docs/publishing.md](docs/publishing.md#6a-get-a-signed-installer)).

For browser layout and keyboard QA, run the dev server and open `/qa/preview.html`.
This development-only fixture simulates IPC; it cannot launch the game or mutate
native files. It is not included in the production entry point.

## Release verification

Commit both `bun.lock` and `src-tauri/Cargo.lock`. Keep the version in `package.json`, `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json` the same. A launcher release needs the production `distribution.json` and updater endpoint/public key (a release build refuses plain `http://` on purpose; staging builds against a local test server use `bun run tauri build --debug`), and every `bun run tauri build` needs `TAURI_SIGNING_PRIVATE_KEY` (and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`) because it signs the updater artifact. The step-by-step flow is in [docs/publishing.md](docs/publishing.md#6-publish-a-launcher-update).

Before publishing, run the commands above plus `bun run tauri build` (produces the signed NSIS installer), and work through `docs/qa/windows-smoke-checklist.md` (browser layout/keyboard QA at 375/768/1280px, WebView2/CSP, native dialogs, native Windows tests, install/sync on NTFS, hosting and self-update) using temporary fixtures only. Run four independent read-only reviews (native safety, frontend integration, requirements/tests, release readiness) against the same source; reconcile findings and rebuild artifacts after fixes. Record commit, tag, artifact SHA-256 hashes, executed checks, and limitations. Do not claim browser or native-dialog QA from jsdom tests alone.

## Troubleshooting

- **"Couldn't reach the update server"**: check your connection, then Refresh. You can still Play the last fully installed release. Modpack downloads and launcher self-updates both use the Windows certificate store (so antivirus HTTPS scanning that installs its own certificate works) and the Windows proxy setting (Settings > Network > Proxy, manual proxy) or the `HTTPS_PROXY`/`ALL_PROXY` environment variables. A proxy set up only through a setup script (PAC) is not supported for modpack downloads.
- **Play refused because the install state is damaged (`installed.json`)**: the file `<install folder>\.pack\installed.json` could not be read (disk damage or a manual edit). Click **Install** (or Settings → Verify files): every file is checked against the published release and the file is rebuilt; your own files are kept. If that does not work, rename or delete that file and try again.
- **Install folder refused**: pick an empty folder on a local drive, outside Program Files, Windows, OneDrive/Dropbox/Google Drive/iCloud, Steam libraries and the game folder. The message says which rule failed.
- **"The Steam Workshop copy still has optimizations applied"**: click **Restore original game files on the old Workshop copy** (first-run panel or Settings → Optimization), then Import or Apply again.
- **"The Steam Workshop copy ... is in a Steam library reached through a linked folder"**: add that Steam library in Steam under its real folder, or use Install instead of Import. Do not unsubscribe before importing if you want the saves in that copy.
- **"... unfinished Delete Everything ..." on the Workshop copy**: a v0.4.x Delete Everything on the old Workshop copy did not finish. Finish it with launcher v0.4.x, or delete the marker file the message names (`<workshop>\mods\13thPandemic\Launcher\delete-everything.json`); the launcher then reports any optimizations still applied so you can restore them.
- **Main button says Repair**: Delete Data or Delete Everything removed modpack files. Click Repair (needs a connection).
- **Play refused with "A modpack update is available"**: click Update. The server has a newer release than yours.
- **No RAM presets**: check the exact archive path shown in Settings, run Verify files, then Refresh. The old loose ProjectZomboid folder and nested archive path are not Apply fallbacks. Native validation errors appear inline.
- No extension rename or pre-extracted Launcher folder is required. Extraction uses private temporary staging. `Launcher\maintenance.lock` is concurrency bookkeeping, not proof of extraction; it also appears in the old Workshop copy once the launcher has checked it.
- Nested archives such as jre64.xml are not recursively unpacked; put expanded runtime files under Launcher/ProjectZomboid/jre64/. Do not include a common ProjectZomboid64.json alongside allocation presets: they collide at the Game destination.
- **Empty folders**: a fresh install does not create the empty folders a Workshop copy may contain (the release lists files only). Project Zomboid does not need them.
- **Steam not detected**: make sure Steam is installed and has run at least once on this account.
- **Stuck on "Waiting for game..."**: Steam did not start the game. Fully exit Steam (tray icon > Exit), close and reopen the launcher, then press Play again.
- **Old version still listed after upgrading**: the setup normally removes a v0.4.1 MSI install itself. If an old entry remains (for example, the MSI removal was cancelled), uninstall it from Settings > Apps. Leave **Delete application data** unchecked in any uninstaller to keep your preferences.

## Third-party notices

The launcher and the publisher include third-party open-source packages (Rust crates and the
bundled JavaScript packages), all under permissive licences. The list with each package's
licence and source is in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md); regenerate it with
`python3 scripts/third_party_notices.py` when dependencies change.

## Contributing

PRs welcome! Please run lint, tests, and `cargo check` before submitting. Keep changes focused and consistent with the current style.
