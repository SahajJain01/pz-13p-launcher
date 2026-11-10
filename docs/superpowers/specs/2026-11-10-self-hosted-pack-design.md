# Self-hosted modpack delivery, delta updates and launcher self-update

Status: approved for build (hosting revised 2026-11-11: owner's Windows 10 server instead of R2) by Sahaj (2026-11-10, "start the work and complete it end to end").
Calls marked **[call]** were made by the agent under that delegation and are listed for review.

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
4. Commit: under the existing maintenance lock, journalled (`installed.json` records
   `in_progress` target), move each verified staged file into place (atomic rename, reparse
   checks through `paths.rs`), then delete removed files, then write `installed.json` with the new
   release id. An interrupted commit resumes from the journal on next start.
5. Emits `pack-sync-progress` events `{ phase, done_bytes, total_bytes, done_files, total_files }`.

Sync refuses while Project Zomboid is running and while an optimization operation holds the lock.
Sync never touches the Game folder; optimization Apply stays a separate explicit action reading
`Launcher.xml` exactly as today.

### Launcher UI

Status union becomes `not_installed | needs_update | updating | ready | playing` (`Record<Status,…>`
maps kept). Main button: Install / Update / (progress) / Play / Playing…. Settings shows install
root, installed release, channel release, and "Verify files" (full rehash + repair). Offline:
`ready` with warning text when the last install is complete.

### Self-update

`tauri-plugin-updater` + `tauri-plugin-process`; endpoint `<base>/launcher/latest.json`; pubkey in
`tauri.conf.json`. Checked at startup before pack sync; prompts "Update launcher" and restarts.
Base URL and pack public key are compiled in from `src-tauri/distribution.json` **[call]**.

### Publisher (`src-tauri/crates/pz13p-publish`, workspace member) **[call]**

```text
pz13p-publish keygen --out <dir>                         ed25519 pack-signing keypair
pz13p-publish publish --pack <folder> --site <webroot> --signing-key <file> [--dry-run]
pz13p-publish launcher --bundle <dir> --site <webroot> --notes <text>
pz13p-publish prune --site <webroot> --keep <N>
```

`--pack` points at a folder laid out like `<root>` (`mods/13thPandemic/...`). `--site` is the web
root folder Caddy serves, normally on the server itself (a UNC path to it also works). Publish reads
the live manifest from `--site`, hashes the pack folder, writes only new packs, writes the manifest,
then atomically replaces the channel last. `prune` deletes packs and manifests not referenced by
the newest N releases. `publish.bat` gives the owner a double-click flow. `docs/hosting-windows.md`
covers Caddy install, the Caddyfile, running it as a service, firewall and DNS.

### Migration from Workshop

On first run with no configured root, if the Workshop item is detected:

1. If the Workshop root has applied optimization state, run the existing full restore on it first
   (existing code, existing confirmation) so no safety state has to move.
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
