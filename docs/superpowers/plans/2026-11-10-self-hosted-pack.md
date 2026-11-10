# Plan: self-hosted pack delivery (v0.5.0)

Spec: `docs/superpowers/specs/2026-11-10-self-hosted-pack-design.md` (binding).
Prerequisite: `docs/superpowers/plans/2026-11-10-audit-fixes.md` complete (PackRoot, trusted-root
resolver, `prepare_session`/`steam::launch`, maintenance module).
Branch: `feat/self-hosted-pack`. Tasks run sequentially.

## Global constraints

- Everything in the audit-fix plan's Global constraints still applies (gates, fixtures only, no push,
  identifier frozen, archive code kept, optimization/cleanup safety contract unchanged relative to
  the root).
- Crate layout **[ruling]**: `src-tauri/Cargo.toml` becomes a Cargo workspace root
  (`members = [".", "crates/pack-core", "crates/pz13p-publish"]`), one `src-tauri/Cargo.lock`, one
  `src-tauri/target`. `pack-core` holds format types, validation, hashing, signing, codec, pack
  reader/writer and has no Tauri dependency. The launcher and publisher depend on it by path.
- Crates **[ruling]**: `ed25519-dalek` (v2, `rand_core` for keygen), `zstd`, `sha2` (existing),
  `hex`, `base64`, `serde`/`serde_json`, `ureq` v3 (rustls, blocking; the launcher runs native
  work in `spawn_blocking` already), `rusty-s3` (S3 SigV4 presigning for R2, used only by the
  publisher), `rayon` (publisher hashing), `tiny_http` (dev-dependency for range-serving tests),
  `globset` (seed rules). Pin minor versions; commit the lockfile.
- Bucket layout, JSON shapes, modes, limits and trust chain exactly as in the spec "Release format"
  and "File modes" sections. Channel name `stable`. Signature = ed25519 over the canonical JSON
  bytes (serde_json, fields sorted, no whitespace) of the channel object without `signature`,
  base64-encoded. Pack target size 32 MiB. Codec: zstd level 19 unless compressed size ≥ 95 % of
  raw, then `raw`.
- Paths in manifests: `/`-separated, relative to the install root, must start with
  `mods/13thPandemic/`, must not be under `mods/13thPandemic/Launcher/` (launcher state) and must
  not collide case-insensitively. Reject Windows reserved names, trailing dots/spaces, `:`.
- The launcher never trusts anything not verified through the chain; any verification failure
  aborts before mutating the install root.
- `distribution.json` (`src-tauri/distribution.json`) holds `{ base_url, channel, pack_public_key }`,
  compiled in with `include_str!`. Staging values point at a local test server; production values
  are filled at handover. Private keys never enter the repo.

## Task 1: pack-core crate

Workspace conversion; `pack-core` with: model types (Channel, Manifest, FileEntry, BlobRef, PackRef,
Mode, Codec), canonical signing bytes + sign/verify, path validation, limits, streaming SHA-256,
`PackWriter` (append blobs → pack bytes + refs, rolls at 32 MiB) and `read_blob(range bytes, ref)`
(decompress + verify hash), plus `plan(local_state, old_manifest, new_manifest) -> SyncPlan`
(pure function: fetch list grouped by pack with merged ranges ≤ 1 MiB gap, deletes per spec
rules, seeds). Exhaustive unit tests (tampered signature, wrong hash, path attacks, case collision,
seed semantics, delete-only-if-unmodified, range merging).

## Task 2: publisher CLI (`pz13p-publish`)

Subcommands per spec. `publish --pack <dir> (--out <dir> | --config publish.toml) [--dry-run]
[--seed-glob ...] --signing-key <file>`. Reads previous manifest from the target (local dir or
`base_url`), scans + hashes (rayon), reuses blobs whose hash already exists in any previous pack
(refs carried forward), packs new blobs, uploads packs → manifest → channel (channel last).
Upload via presigned PUT URLs (rusty-s3 + ureq), retries, skip existing pack keys. Credentials
from env vars `PZ13P_R2_ACCESS_KEY_ID` / `PZ13P_R2_SECRET_ACCESS_KEY`; `publish.toml` holds
endpoint, bucket, region `auto`, public base_url. `keygen` writes `pack-signing.key` (0600) and
prints the public key. `launcher` subcommand: given a Tauri bundle dir with `*-setup.exe` and
`.sig`, upload them under `launcher/<version>/` and write `launcher/latest.json` (Tauri v2 static
JSON format, `windows-x86_64`). Ship `publish.bat` + `publish.example.toml`. Tests: local `--out`
round-trip, second publish uploads only changed blobs, dry-run writes nothing.

## Task 3: launcher sync engine (`src-tauri/src/sync/`)

Channel fetch/verify, manifest fetch/verify/parse with limits, local index (`<root>/.pack/index.json`),
planning via pack-core, ranged downloads with concurrency 8 + retries + resume (staging under
`<root>/.pack/staging`), journalled commit (`<root>/.pack/installed.json` with `in_progress`),
crash recovery, `pack-sync-progress` events (throttled ≤ 10/s), cancel support. All mutations go
through `paths.rs` reparse-safe helpers under the maintenance lock; refuse while PZ runs. Tests
with tiny_http range server and fixtures produced by pack-core: fresh install, delta update
fetches only changed byte ranges (assert bytes requested), tampered blob rejected with no
mutation, interrupted commit resumes, player-modified seed/managed files handled per spec,
files outside manifests untouched.

## Task 4: install root, commands, migration (native)

Settings gains global `installRoot`. Trusted-root resolver uses it (Workshop detection only used
for migration). New commands: `get_install_state()` →
`{ installRoot, installedRelease, inProgress, legacyWorkshopPath }`, `choose_install_root({ path })`,
`check_pack_update()` → `{ channelRelease, installedRelease, upToDate, offline, downloadBytes }`,
`sync_pack()`, `verify_pack()`, `cancel_sync()`, `import_workshop()` (spec Migration steps 1-3,
restore first via existing code + confirmation). `play` refuses unless installed state is complete
and (channel reachable ⇒ up to date). Existing safety commands keep `{ workshopPath }` payloads
carrying the install root. `open_path` trusted set = Game, install root, Data root. Remove
`open_workshop`/`auto_detect` from the UI path but keep them registered for compatibility only if
still meaningful; otherwise document removal (spec allows contract change in this release).

## Task 5: frontend

Status union `not_installed | needs_update | updating | ready | playing` with `Record` maps; first
run flow (install-root chooser with default, migration offer when legacy Workshop detected);
progress bar (bytes, files, ETA) with accessible progressbar role; offline warning; Settings rows:
install root, installed/available release, Verify files. Keep audit Task 4 behaviour. Tests for
each state and exact IPC payloads.

## Task 6: launcher self-update

`tauri-plugin-updater` + `tauri-plugin-process` (Rust + JS), capabilities `updater:default`,
`process:allow-restart`, `bundle.createUpdaterArtifacts: true`, `plugins.updater.pubkey` and
endpoint `<base_url>/launcher/latest.json` (from distribution config at build), NSIS
`installMode: "currentUser"` **[ruling]**. Startup: check → prompt → download/install → relaunch;
failures never block pack sync or Play. Frontend tests mock the plugin. Staging updater keypair is
generated outside the repo (`~/.config/pz13p-staging/`).

## Task 7: end-to-end evidence

1. Build a fixture pack from a 3,000-file subset of the real pack at
   `~/.hermes/cache/scratch/pack` (copy, never modify the original), publish to a local bucket dir,
   serve with a Range-capable local server, run the launcher sync engine headless (test binary or
   `#[ignore]` integration test) into a temp install root; modify/add/delete files, republish,
   resync; record bytes downloaded vs changed.
2. Publish the full real pack (179,804 files) to a local bucket dir: record wall time, pack count,
   compressed size, manifest size. Then sync it into a temp root from the local server: record time.
3. `cargo check` for `x86_64-pc-windows-msvc` if achievable (cargo-xwin); otherwise record why not.

## Task 8: docs and release gate

AGENTS.md (new structure, contract changes: install root replaces Workshop, cachedir relative
path, new commands/events), README (player + owner sections), `docs/publishing.md` (owner guide:
Cloudflare setup, R2 token, keygen, publish flow, launcher release flow, key custody). Version
`0.5.0` in all three manifests. Final four-angle review, fix wave, rerun all gates.
