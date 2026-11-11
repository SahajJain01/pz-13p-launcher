# Self-hosted modpack delivery, delta updates and launcher self-update

Status: approved for build (hosting revised 2026-11-11: owner's Windows 10 server instead of R2) by Sahaj (2026-11-10, "start the work and complete it end to end").
Calls marked **[call]** were made by the agent under that delegation and are listed for review.
Built as v0.5.0 (2026-11-11). Where the build differs from this design, the text below was
updated in place and the change is listed under [As built: deviations](#as-built-deviations-v050).

## Intent

Steam Workshop's per-item file-count cap blocks the 13th Pandemic pack (measured: 179,804 files,
50,847 directories, 11.7 GB, 627 mods in `Zomboid/Mods`). The pack moves to hosting the server
owner (Sahaj's friend) controls. The launcher installs the pack itself, fetches only what changed on
each release, and updates itself. Steam is still used to start the game (`-applaunch 108600`).

Who it serves:

- **Players** (~119 current subscribers): one install, then small delta updates, then Play.
- **The server owner**: publishes a pack (and launcher) release with one command, right after
  updating the server's mods, so players and server match.

## Goals

1. Launcher-owned install root replaces the Workshop item folder as the root of everything.
2. Delta sync: download only content whose hash changed; verify every byte; never leave a
   half-applied release that the launcher reports as current.
3. Play is blocked until the installed pack equals the published release **[call]**. If the release
   pointer cannot be fetched (offline/host down), Play is allowed on the last fully installed
   release with a visible warning **[call]** (an offline player cannot join the server anyway).
4. Publisher tool for the owner: diff a pack folder against the live release, upload only new
   content, flip the release pointer last.
5. Launcher self-update through `tauri-plugin-updater`, signed, hosted next to the pack.
6. One-time migration for existing Workshop players.
7. All current behaviour (launch argv shape, optimization apply/restore safety contract, Delete
   Data / Delete Everything semantics, settings) is preserved relative to the new root.

## Non-goals

- Hosting or configuring the game server; changing how mods are authored.
- Removing Steam: the game is still launched through Steam.
- Moving an existing install to another folder after first install (v1: choose at first install;
  documented) **[call]**.
- Automatic garbage collection on the host; the publisher offers a manual `prune --keep N`
  **[call]** since disk is the owner's.

## Anti-goals (failure even if it "works")

- Overwriting or deleting player-owned files (saves, logs, `options.ini` edits, anything not listed
  in a release manifest).
- Accepting unsigned or hash-mismatched content.
- A publish that flips players to a release whose content is not fully uploaded.
- Weakening the existing optimization safety contract (manifest/owner/backup/reparse checks).

## Constraints

- Windows production target; development and tests run on Linux with temporary fixtures only.
- Hosting (revised 2026-11-11, owner's choice): the owner's own **Windows 10 server**. Files are
  served as static files over HTTPS with HTTP Range support; no server-side code. Default web
  server: **Caddy for Windows** **[call]** (single exe, automatic Let's Encrypt TLS, Range support,
  runs as a Windows service). IIS is an acceptable alternative. Must keep working from any static
  host that supports Range (R2/S3 remains possible later without format changes).
- HTTPS is required (the Tauri updater rejects plain HTTP); a DNS name such as
  `cdn.13thpandemic.net` must point at the server, with ports 80/443 reachable for certificates.
- Bandwidth is the owner's upload link. The launcher caps concurrent downloads (4) **[call]** and
  every full install is ~9-10 GB compressed, so a release day with many fresh installs is bounded by
  that link, and may compete with the game server if it shares the machine.
- Credentials: none for upload (publishing writes to a local or network folder). Signing private
  keys never enter the repo, chat, or launcher binary.

## Approaches considered

1. **One object per file, content-addressed** — simplest; first install = 180k GETs; publish = 180k
   PUTs. Slow cold start, many requests.
2. **Packs + HTTP Range (chosen)** — new content blobs are compressed individually and appended
   into ~32 MiB pack objects; the manifest records `(pack, offset, length)` per blob. First install
   is ~400 large GETs; updates fetch only the byte ranges of changed blobs (adjacent ranges merged).
   Publisher uploads only new packs. Unchanged blobs keep pointing at old packs.
3. **rsync/zsync-style rolling checksums** — finer deltas inside large files, but much more complex
   and the pack is mostly small, whole-file changes. Rejected.

Picked 2: fast first install, exact per-file deltas, trivial hosting, no server code.

## Design

### Install root and layout **[call]**

The install root defaults to `%LOCALAPPDATA%\13thPandemic` and can be chosen on first install
(folder picker). Under it the layout mirrors the Workshop item exactly, so every existing path
function keeps working with the root swapped in:

```text
<root>\mods\13thPandemic\Zomboid\          Data folder / -cachedir (unchanged relative path)
<root>\mods\13thPandemic\Launcher.xml       optimization ZIP (unchanged format and Apply logic)
<root>\mods\13thPandemic\Launcher\          manifest/owner/backup/locks (unchanged)
<root>\.pack\                               sync state: installed.json, staging, local index
```

The configured root is stored in the launcher settings file (global key `installRoot`). Every
native command validates the supplied path against that configured root (replacing validation
against the detected Workshop item). IPC payload field stays `workshopPath` **[call]** to keep the
four safety commands' payloads and tests stable; it now carries the install root.

### Release format

All JSON, UTF-8. Paths are `/`-separated, relative to `<root>`, validated with the existing
`NormalizedRelativePath` rules plus Windows reserved-name/case-collision checks.

- `channel/<name>.json` (`name` = `stable`), the only mutable object:
  `{ "format": 1, "release": "<id>", "manifest": "manifests/<id>.json.zst", "manifest_sha256": "…",
  "published_at": "…", "signature": "<ed25519 over the canonical bytes of the other fields>" }`.
- `manifests/<id>.json.zst`: `{ format, release, files: [ { path, size, sha256, mode, blob } ],
  packs: [ { id, size } ] }` where `blob = { pack, offset, length, codec }`, `codec ∈ {"zstd","raw"}`,
  `mode ∈ {"managed","seed"}`.
- `packs/<sha256-of-pack>.pack`: concatenated blobs, immutable.
- `launcher/latest.json` + installers: Tauri updater format.

The whole tree lives in one folder (the web root). Publishing writes packs and the manifest first,
then replaces `channel/stable.json` by write-to-temp + atomic rename, so a reader never sees a
channel that points at missing content.

Trust chain: compiled-in ed25519 public key → signed channel → manifest SHA-256 → per-file
SHA-256. Blobs are content-addressed by uncompressed SHA-256 and deduplicated across releases.

### File modes **[call]**

- `managed`: must match the manifest hash; replaced when different.
- `seed`: written only when missing (player edits survive). Publisher default: `options.ini` and
  everything under `Zomboid/Lua/` are `seed`.
- Files in the previously installed manifest but absent from the new one are deleted only when
  still byte-identical to the old manifest (player-modified copies are left in place).
- Files never listed in any installed manifest are never touched.

### Sync engine (native, `src-tauri/src/sync/`)

1. Fetch channel, verify signature; fetch manifest, verify hash; parse with limits (≤ 1,000,000
   files, ≤ 256 MiB manifest JSON, ≤ 64 GiB total).
2. Plan: compare manifest to the local state using a local index (`path,size,mtime → sha256`)
   with full rehash of any mismatch. Output: blobs to fetch, files to delete, seeds to write.
3. Fetch: group needed blobs by pack, merge ranges with gaps ≤ 1 MiB, download with bounded
   concurrency (4), retries with backoff, resumable. Decompress, verify SHA-256, write into
   `<root>\.pack\staging\` keyed by hash.
4. Commit: under the existing maintenance lock (held for the whole run, from planning to the
   final write), journalled. Right before it, every staged blob the commit will place is flushed
   to disk in one pass (blobs are not fsynced one by one while downloading; they are re-hashed
   before reuse). `installed.json` first records the target as `in_progress`; then files absent
   from the target are deleted (only while unchanged, re-checked against the scan), folders
   those deletes left empty are pruned, copies of content shared by several paths are written
   and flushed, every file is
   renamed into place (reparse checks through `paths.rs`), `index.json` is written, and finally
   `installed.json` gets the new release with `in_progress` cleared. `journal.log` records each
   step for diagnosis only.

   **Resume is by re-plan, not journal replay.** An interrupted target stays recorded. The next
   sync plans the *current* channel release against the installed manifest plus every
   interrupted target's manifest (`in_progress` and the older `interrupted` list): a file is
   deleted when it is unchanged relative to any of those manifests and absent from the target,
   and writes depend only on the target, so nothing from an abandoned release is downloaded.
   Already-placed files hash equal and are skipped. The list keeps the newest
   **8** interrupted targets; older ones are forgotten (their leftover files are kept, never
   deleted). An interrupted manifest is read from `.pack/manifests/`, else downloaded; a 404 or
   failed verification drops that release (its files are kept), a transient failure fails the
   sync. Success clears `in_progress` and `interrupted`.
5. Emits `pack-sync-progress` events `{ phase, doneBytes, totalBytes, doneFiles, totalFiles }`
   (camelCase over IPC), throttled to 10/s plus a final event; `phase` is `checking`,
   `scanning`, `downloading`, `installing`, `done`, or `import` for the Workshop import.

Sync refuses while Project Zomboid is running and while an optimization operation holds the lock.
Sync never touches the Game folder; optimization Apply stays a separate explicit action reading
`Launcher.xml` exactly as today.

### Launcher UI

Status union (as built): `not_installed | checking | needs_update | needs_repair | updating |
ready | playing | waiting` (`Record<Status,…>` maps kept). Main button: Install / Checking... /
Update / Repair / Updating... / Play / Playing... / Waiting for game.... Settings shows install
root, installed release, channel release, and "Verify files" (full rehash + repair). Offline:
`ready` with warning text when the last install is complete.

### Self-update

`tauri-plugin-updater` + `tauri-plugin-process`; endpoint `<base>/launcher/latest.json`; pubkey in
`tauri.conf.json`. Checked at startup before the pack checks; a non-blocking banner offers
"Update now" / "Later"; the NSIS installer runs in passive mode and relaunches the launcher.
Base URL and pack public key are compiled in from `src-tauri/distribution.json` **[call]**.
Right before `install()` the frontend calls the native `prepare_self_update` probe (see
deviations).

### Publisher (`src-tauri/crates/pz13p-publish`, workspace member) **[call]**

```text
pz13p-publish keygen   --out <dir> [--site <webroot>]       ed25519 pack-signing keypair
pz13p-publish publish  [--config publish.toml] [--pack <folder>] [--site <webroot>]
                       [--signing-key <file>] [--release <id>] [--seed-glob <glob>]...
                       [--dry-run] [--force] [--quiet]
pz13p-publish launcher --bundle <dir> --site <webroot> --version <x.y.z> --base-url <https://…>
                       [--notes <text>] [--force]
pz13p-publish prune    --site <webroot> --keep <N> [--dry-run] [--accept-history]
pz13p-publish verify   --site <webroot> --public-key <pack-signing.pub | base64>
```

`--pack` points at a folder laid out like `<root>` (`mods/13thPandemic/...`). `--site` is the web
root folder Caddy serves, normally on the server itself (a UNC path to it also works). Publish reads
the live manifest from `--site`, hashes the pack folder, writes only new packs, writes the manifest,
then atomically replaces the channel last. `prune` deletes packs and manifests not referenced by
the newest N releases. `publish.bat` gives the owner a double-click flow. `docs/hosting-windows.md`
covers Caddy install, the Caddyfile, running it as a service, firewall and DNS.

### Migration from Workshop

On first run with no configured root, if the Workshop item is detected:

1. If the Workshop root has applied optimization state, the import is refused and the player runs
   the existing full restore on it first (existing code, existing confirmation, Data left
   alone) so no safety state has to move.
2. Choose the install root; copy the Workshop `mods/13thPandemic` tree (excluding `Launcher/`
   state) into it; then run a normal sync, which only downloads what differs.
3. Re-key saved preferences from the Workshop identity to the new root; tell the player they can
   unsubscribe.

## Left to the builder

Crate choices (HTTP client, zstd, ed25519, S3 signing), progress throttling, exact UI copy, retry
constants, test fixture shapes.

## Order of work

1. Read-only four-angle audit (native safety, frontend/IPC, architecture/tests, deps/packaging).
2. Behaviour-preserving fixes + migration seams (decouple "pack root" from "Workshop path").
3. This design: format + publisher, sync engine, UI, self-update, migration, docs.

## As built: deviations (v0.5.0)

Each item was a reviewed ruling during the build; the user-facing docs are `README.md`,
`docs/hosting-windows.md` and `docs/publishing.md`, the agent contract is `AGENTS.md`.

- **Workshop trust.** The install root is the trust anchor for every command. The detected
  Workshop item is trusted **only** by `get_optimization_status` and `restore_optimizations`
  (so migration step 1 can restore it); Delete Data and Delete Everything never accept it,
  because they would wipe the saves the import carries. Apply on the install root and the import
  refuse while the Workshop copy still has optimization state (`E_WORKSHOP_OPTIMIZED`), is
  reached through a link (`E_WORKSHOP_LINKED`), or holds an unfinished v0.4 Delete Everything
  marker (`E_WORKSHOP_DELETE_INTERRUPTED`). Both take the Workshop copy's `maintenance.lock`
  first (creating that file in the Workshop copy).
- **Migration step 1** refuses instead of restoring automatically; the UI offers "Restore
  original game files on the old Workshop copy" and retries the import. Import copies
  `mods/13thPandemic/**` except `Launcher/` and links (counted as `skippedLinks`), keeps source
  modification times, resumes by size+mtime, and does not write `installed.json`, so the next
  sync hashes everything once and downloads only differences.
- **Install root changes.** The root can be replaced only while it is missing or empty (empty
  folders and a bare `maintenance.lock` allowed); a configured root that was deleted is
  re-validated and recreated by the next Install. Shape rules: absolute local fixed-drive path,
  no drive root, no `.`/`..`, no links, no reserved/trailing-dot names, not overlapping Steam
  libraries, the Game root or the Workshop item, not under Program Files, Windows or cloud-sync
  folders.
- **Needs repair.** Delete Data and Delete Everything set `needsRepair` in `installed.json`
  before deleting anything; `get_install_state` and `check_pack_update` report it; Play refuses
  (`E_NEEDS_REPAIR`) online and offline until a finished `verify_pack`/`sync_pack` clears it. The
  UI's Repair button runs `verify_pack`.
- **Play gating details.** The channel check has a 5 s total deadline; a network failure counts
  as offline. A channel older than the install (`channelOlder`, owner rollback) allows Play; sync
  still refuses the downgrade (`E_DOWNGRADE`).
- **Error codes.** Every command error is `[E_CODE] message`; the code list is shared with the
  frontend through `src-tauri/tests/fixtures/error-codes.json`.
- **Self-update probe.** `prepare_self_update()` refuses (`E_BUSY` / `E_GAME_RUNNING`) while a pack
  operation, a maintenance lock (Workshop copy or install root, including a Play session lease)
  or the game is active. It is not atomic with `install()`: a pack operation started by another
  launcher process in between is not blocked.
- **Updater configuration** is checked by `build.rs`: the endpoint must be
  `<distribution base_url>/launcher/latest.json`, https (plain http only to loopback in debug
  builds). Release builds with the staging values fail on purpose; staging builds use
  `tauri build --debug`. The updater signature does not bind the version (tauri-cli 2.12
  limitation); downgrade protection is the plugin's "must be newer" rule.
- **Transport.** Sync uses ureq with rustls and the operating system's certificate verifier
  (`rustls-platform-verifier`: the Windows certificate store, so antivirus HTTPS scanning and
  corporate inspection roots are trusted), like the updater. Certificate errors are fatal (not
  retried). Proxy: `HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY` and the Windows (WinINet) system proxy
  (`ProxyEnable`/`ProxyServer`/`ProxyOverride`); PAC/WPAD and per-scheme proxy lists are not
  supported. Trailing bytes after a range body are fatal (not retried).
- **zstd window.** The publisher pins the encoder window to 2^23 (also for the streaming
  encoder); the launcher's decoder caps the window at 2^25, so a frame from any other encoder
  setting is refused rather than allocated.
- **Publisher memory.** Files are compressed in parallel batches of at most 128 MiB raw, and
  files of 32 MiB or more are compressed straight from disk in chunks (a large incompressible
  file is read again and stored raw), so the raw pack is never held in memory. Full-pack peak
  RSS: see `docs/qa/v0.5.0-e2e-evidence.md`.
- **Pack key list and rotation.** `distribution.json` holds `pack_public_keys` (1 to 4 keys; the
  legacy single `pack_public_key` is still read, not both); a channel signed by any listed key
  is accepted. `publish --previous-public-key` (`previous_public_key` in `publish.toml`) lets a
  publish replace a live channel that verifies only with that earlier key; otherwise such a
  channel is refused as before. The rotation runbook is in `docs/publishing.md` §7a.
- **Release builds refuse staging values.** `build.rs`/`updater_config::check` and
  `distribution::parse` refuse, in builds without debug assertions, the committed staging pack
  public key and staging updater public key (key id `982DF172212A042F`) in addition to any
  plain-http/loopback URL.
- **Corrupt install state.** An unreadable `.pack/installed.json` reads as "no known release,
  needs repair" for status (`get_install_state`, `check_pack_update`), Play refuses with
  `E_STATE_CORRUPT` (the message names the file and the recovery), Delete Data/Everything run
  (`needsRepair` is recorded before Delete Everything's phase marker), and the next
  `sync_pack`/`verify_pack` rebuilds it with a full re-hash and no deletes (the bad file is kept
  as `installed.json.corrupt`).
- **Verify during a rollback.** While the channel is older than the installed release,
  `sync_pack` refuses (`E_DOWNGRADE`) but `verify_pack` on a complete install repairs against
  the installed release's manifest (stored, or fetched again by its hash) without changing the
  release, so Repair after Delete Data/Everything works during a rollback.
- **Self-update probe fallback.** `prepare_self_update` probes the default install root when the
  settings file is corrupt (`InvalidSettings`), and names this launcher's own Play session when
  it holds the lock.
- **Import durability.** Workshop import writes copies to temporaries, flushes each batch (256
  files or 256 MiB, in parallel) and only then renames them into place.
- **Empty folders** are not part of the manifest, so a fresh install does not recreate them;
  sync prunes only folders its own deletes left empty.
- **Publisher.** Extra `verify` command; `publish.toml`; exit code 2 when the new release is live
  but bookkeeping failed; release ids lower case, never reused (compared ignoring case); prune
  counts only releases in `.publisher/history.json` and deletes nothing while that history is
  incomplete until `--accept-history` (two-step).
