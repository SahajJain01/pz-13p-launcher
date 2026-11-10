# Architecture / Tests / Docs audit — pz-13p-launcher

Branch `feat/self-hosted-pack` @ 277de2e. Read-only review: no repo edits and no builds or tests run. Line numbers refer to HEAD.

Goal: list the refactors that keep **current behaviour identical** but make the upcoming self-hosted HTTP sync engine (hashed file manifest, launcher-owned install root, Tauri updater) easy to add.

## Severity key
- **Critical**: safety-contract risk today.
- **Important**: real defect, test hole, or significant coupling.
- **Minor**: hygiene or docs.
- **Seam**: a behaviour-preserving refactor that enables the sync project.

No Critical findings. The safety engine (optimization/*, cleanup.rs, paths.rs) is well factored. The coupling problems are in the wiring layer and in how "Workshop" is used as the root identity.

---

## A. Module boundaries and logic leaking into main.rs

**AR-1 — Important — main.rs:337-402 (`delete_everything_locked_with_hook`), 239-258 (`delete_data_at_roots`), 196-212 (`restore_optimizations_at_path`)**
Problem: main.rs is not just wiring. It holds the Delete Everything state machine: preflight, the phase marker, data clear, post-clear hook, restore plan, finish, and the "recovery belongs to a different Game root" check. It also holds the pending-recovery-then-clear policy for Delete Data and the restore orchestration. These are the most safety-critical flows, and they live in the binary crate root next to Tauri glue. Test-only seams (`delete_everything_at_roots*`, `delete_data_at_root`) are `#[cfg(test)]` items in main.rs as well.
Fix: move all three into a new `maintenance.rs`, or into `cleanup.rs` as `cleanup::delete_everything_locked(&MaintenanceLock, Option<&Path>)` and `cleanup::delete_data_locked(...)`. Move the test hooks with them. main.rs then keeps only `#[tauri::command]` wrappers: resolve roots, call `native_task`, map the error. The function bodies stay the same, so the move is behaviour-neutral. Afterwards main.rs should be about 200 lines.

**AR-2 — Important — dependency cycle: optimization/mod.rs:11-12,143-154 ↔ cleanup.rs; launch.rs:236-245**
Problem: `optimization` imports `cleanup::read_delete_everything_state`. Main orchestrates cleanup with optimization calls, and `launch.rs:236` `ensure_session_start_is_safe` is a byte-for-byte copy of `optimization::ensure_no_interrupted_delete_locked` (same message). The Delete Everything marker is maintenance-lock state, not cleanup state.
Fix: make `optimization::ensure_no_interrupted_delete_locked` the single guard and have `launch.rs` call it. Then move the marker read/write (cleanup.rs:24-210) to the module created in AR-1 so that `optimization` no longer depends on `cleanup`. Messages and ordering stay unchanged.

**AR-3 — Important — validation of the IPC root is copied three times: main.rs:41-45 (`open_path`), main.rs:417-426 (`trusted_workshop`), launch.rs:182-186 (`play`)**
Problem: each copy runs `steam_root()`, parses `WORKSHOP_ID`, calls `find_workshop_item`, and then `validate_workshop_path`. `validate_workshop_path` is defined in **launch.rs:282** but main.rs uses it through `trusted_workshop_from_detected` (main.rs:428), so launch owns a generic trust check. Game-root discovery is also copied (main.rs:78, 84; launch.rs:196) with two different error strings.
Fix: create one module (`roots.rs`) exposing `trusted_pack_root(supplied:&str) -> Result<PackRoot,String>` and `discovered_game_root()`, and call it from every command and from `play`. Keep each current error string where it is surfaced today, or check whether the frontend matches on them (it only logs them). This module becomes the only place that knows the root came from Steam (see AR-9).

**AR-4 — Minor — main.rs:316-326, 292-315 (`require_confirmation` / `execute_if_confirmed`)**
Problem: production calls `execute_if_confirmed(confirmed, || Ok(()))` and then runs the mutation afterwards through `?`. The tests at safety_tests/cleanup.rs:14-37 check that a closure is or isn't called, which says nothing about how the commands are actually wired. A future edit that reorders the `.await?` would still pass. README ("Unit tests exercise the extracted approve/cancel boundary") overstates what is covered.
Fix: have `require_confirmation` return a zero-size `Confirmed` token, and require `&Confirmed` in `delete_data_at_path`, `delete_everything_at_path` and `restore_optimizations_at_path`, with a `#[cfg(test)] Confirmed::for_test()`. That makes the guarantee compile-time and needs no runtime change.

**AR-5 — Important — overlap guard is asymmetric: optimization/mod.rs:227-232 vs 46-70**
Problem: `archive_status_locked` rejects overlapping Game and Workshop roots. `apply_archive_locked`, `prepare_restore_at_root_locked` and `recover_pending_at_root_locked` do not check this. The UI always fetches status before Apply, but a direct IPC call to `apply_optimizations` skips the guard. This is not a contract violation, because the game root is discovered rather than supplied, but the invariant is enforced in only one place.
Fix: move the check into a `validate_roots(workshop, destination)` helper called from every `*_locked` entry point. For valid layouts this changes nothing, and invalid layouts are already rejected by status. Add a test (TG-4).

**AR-6 — Minor — settings.rs:124-146 depends on `archive::available`**
Problem: `get_launcher_settings` and `set_launcher_settings` call `Bundle::open`, which snapshots and hashes the whole `Launcher.xml` (up to 32 GiB) into temporary storage just to list presets. One UI refresh opens the archive twice: once for status and once for settings. The preferences module also depends on the payload format.
Fix: inject `available: &[u32]` from the caller, as `save_at` and `reconcile_at` already do, so `settings` no longer imports `archive`. A later step can cache allocations per archive identity. This also isolates settings from the archive→HTTP manifest swap (AR-12).

**AR-7 — Minor — discovery.rs:65-84 type inconsistency**
`find_workshop_item` returns a `String` with `/`→`\` conversion, while `pz_install_dir` returns a `PathBuf`. The callers then go back to `Path::new(&detected)`. Return `PathBuf` from both and convert to display or wire form only at the IPC edge (`DetectResp`). `DetectResp.workshop_path` must keep its current backslash form.

## B. Duplicated path and validation logic

**AR-8 — Important — two relative-path validators: paths.rs:145-178 (`NormalizedRelativePath`) vs archive.rs:253-282 (`validate_name`)**
Problem: archive names are checked against Windows reserved names, trailing dots and spaces, `:` (ADS), control characters and `\<>"|?*`. Manifest paths only reject traversal, absolute paths and prefixes. A manifest entry such as `a:stream` or `CON.txt` parses as valid. The owner sidecar limits the exposure today, but the HTTP manifest will be **remote input** and must get the strict rules.
Fix: move the strict checks into `paths::SafeRelativePath::parse` (shared). Have `validate_name` delegate to it. Apply it to the manifest only for *new* manifests if v0.3.0 compatibility could break; in practice the archive already prevents such entries from being written, so applying it everywhere should be behaviour-neutral. Add case-folded duplicate detection in the same place (archive.rs and model.rs each have their own today).

**AR-9 — Seam — the pack layout is rebuilt by hand in four places**
- `paths.rs:180-200`: `workshop/mods/13thPandemic/{Zomboid,Launcher,Launcher/backup/ProjectZomboid}`
- `archive.rs:18-23`: `workshop/mods/13thPandemic/Launcher.xml`
- `paths.rs:185` (`#[cfg(test)] optimization_source_root`, the legacy `ProjectZomboid` dir)
- frontend `src/app.tsx:94` and `:248`: string-concatenates `\mods\13thPandemic\Zomboid` and `\Launcher.xml`

Every native API takes `workshop: &Path` and re-derives `mods/13thPandemic`.
Fix (key decoupling): add `struct PackRoot(PathBuf)`, the canonical `<workshop>\mods\13thPandemic`, with methods `data_root()`, `launcher_root()`, `archive_path()`, `backup_root()`, `manifest_path()`. `MaintenanceLock` stores a `PackRoot` and the reparse-chain check still starts at the workshop. Construct it once in `roots.rs` (AR-3) as `PackRoot::from_workshop(&ws)`. All on-disk paths stay byte-identical. Have `get_optimization_status` / `auto_detect` return the data and archive paths so the frontend stops concatenating them; this is an additive field and keeps the existing payload fields.

Afterwards, the sync engine only needs `PackRoot::launcher_owned(%LOCALAPPDATA%\...)`. Cachedir, Data cleanup, manifest/backup and the lock all follow automatically.

**AR-10 — Seam — settings key is tied to the Workshop path (settings.rs:34-41)**
Preferences are keyed by canonical *workshop* identity. When the root moves to a launcher-owned directory, saved preferences would be lost.
Fix now: keep `identity(workshop)` but route it through `PackRoot::settings_key()`, which today returns the workshop identity. The migration later becomes one function with one test.

## C. Isolating Steam launch from Workshop discovery

**AR-11 — Seam/Important — launch.rs:168-234 (`play`) mixes four concerns**
`play` currently:
1. validates the IPC app id and Workshop id
2. runs Workshop discovery and trust (182-186)
3. handles maintenance lock, pending recovery and settings
4. starts Steam (`steam.exe` probe, 3 s sleep, `-applaunch`) and runs the session watcher

`build_launch_args_with_agent` takes `workshop` and derives cachedir itself (153).
Fix:
- Split into `prepare_session(pack:&PackRoot, game:Option<&Path>) -> SessionLease`. This is the logic currently duplicated by the test-only `prepare_session_lease_at_root` (launch.rs:247-263), which is then deleted.
- Split out `steam::launch(steam_root, appid, cachedir:&Path, use_agent)`.
- Change `build_launch_args_with_agent(appid, cachedir:&Path, use_agent)`.

`play` the command becomes: validate ids → `trusted_pack_root` → `prepare_session` → `steam::launch` → `watch_session_end`. The argument list is unchanged. Steam stays the launcher for PZ after the HTTP migration (PZ is still a Steam app); only step 2 disappears.

## D. Modules that become dead after the HTTP sync engine

**AR-12 — Seam — design the deletion line now**

| Becomes dead | Notes |
| --- | --- |
| `archive.rs` (364 lines), `archive_limits.rs` (491), `zip` dependency | Replaced by the HTTP manifest plus a staged download dir. |
| `discovery::{WORKSHOP_ID, WorkshopId, find_workshop_item, workshop_uri}`, the Workshop branch of `auto_detect_at_root` | |
| `open_workshop` command, `launch::trusted_workshop_id`, frontend Download/`not_found` copy | |
| configuration_tests.rs archive cases (≈ 12 of 16), archive_limits tests | |

| Survives | Notes |
| --- | --- |
| `discovery::{steam_root, parse_libraryfolders, pz_install_dir, APPID}`, all of `optimization/*`, `cleanup.rs`, `paths.rs`, `settings.rs`, `launch.rs` session tracking | |

Seam to add now: the optimization engine already consumes a **directory**. `apply_from_source_locked(maintenance, dest, source_dir, Option<ArchiveIdentity>)` at optimization/mod.rs:72 accepts it, and archive staging (`Bundle::stage`) produces a `TempDir`. Add a small trait `PackSource { fn identity(&self)->String; fn allocations(&self)->Vec<u32>; fn stage(&self, gb:u32)->BackendResult<TempDir>; }` implemented by `archive::Bundle`. Have `apply_archive_locked` and `archive_status_locked` take `&dyn PackSource`. Rename `ArchiveIdentity.sha256` to a generic source identity only via serde alias, so existing manifests still parse. The HTTP engine then implements `PackSource` over its verified cache, and archive.rs can be removed in one commit.

Note: Command names and payloads (`{ workshopPath }`) are contract-frozen. Keep the field name and just carry the pack root in it later, or add new commands; don't reshape the existing ones.

## E. Test organisation and gaps vs the SAFETY CONTRACT

**TG-1 — Important — tests cover test-only copies of production paths**
These test-only items stand in for the production code:
- `optimization::apply_to_root` / `optimization_status_at_root(_locked)` (mod.rs:34-44, 178-217) use the **legacy directory source** `mods/13thPandemic/ProjectZomboid` (`paths::optimization_source_root`, test-only). This is the source AGENTS.md says has "no legacy fallback".
- `safety_tests/status.rs` (2 tests) only exercises the test-only `optimization_status_at_root_locked`, whose state mapping (`NotFound`→`SourceChanged`) differs from production `archive_status_locked`.
- `launch::prepare_session_lease_at_root` re-implements `play`'s prologue.

Fix: keep the directory-source helper but name it as a `PackSource` test double (AR-12) so the tests run the same `*_locked` production functions. Delete or retarget status.rs at `archive_status_locked`. Replace `prepare_session_lease_at_root` with the production `prepare_session` (AR-11).

**TG-2 — Important — contract items without a test**
- **Allocation change after Apply** → `SourceChanged` and Apply refused. Only the archive *hash* change is tested (configuration_tests.rs:121-158).
- **100,000-entry and 32 GiB limits.** archive_limits tests cover the end-record and ZIP64 paths, but no test hits `MAX_ENTRIES` (archive.rs:87, 303) or the expanded-byte cap (archive.rs:170). Make the limits injectable (`Bundle::open_with_limits`) so a 3-entry/limit-2 fixture can prove fail-closed.
- **`play` argv with the agent read from saved settings.** Only the pure argument builder is tested (configuration_tests `both_launch_modes…`). Covered once AR-11 extracts `prepare_session` and the settings read.
- **Settings identity is case-insensitive** on Windows (settings.rs:36-40, `to_lowercase`). No test.
- **`delete_data` with a corrupt preferences file** must still succeed, because cleanup is outside settings. No test.

**TG-3 — Minor — split by origin rather than domain**
Tests are split across `safety_tests/` and `configuration_tests.rs` according to when they were written. configuration_tests.rs mixes archive, preferences, launch and cleanup.
Fix: move into `safety_tests/{archive.rs, settings.rs}` and re-home `both_launch_modes…` into `safety_tests/launch.rs`. Doing this before the HTTP work means the archive file can be deleted wholesale. `helpers::fixture_roots` should also create the `mods/13thPandemic` tree; recovery.rs:`launcher_root` duplicates `paths::launcher_root`.

**TG-4 — Minor — add regression tests for the refactors**
- overlap guard on Apply (AR-5)
- `SafeRelativePath` rejecting `CON`, `a:b` and `x.` in manifest entries (AR-8)
- a frontend assertion that displayed data/archive paths come from native output (AR-9)

**TG-5 — Minor — frontend**
- src/app.test.tsx (682 lines, 27 tests) gives good IPC-shape coverage.
- The `open_path` payload is asserted, but nothing checks that the Data path equals native cachedir: both are computed independently (app.tsx:94 vs launch.rs:153).
- The `qa/preview.tsx` IPC simulator is untested and can drift from the real command shapes. Share the mock between `app.test.tsx` and `qa/preview.tsx`.

## F. Docs that contradict the code

**DOC-1 — Minor — AGENTS.md STRUCTURE / CONVENTIONS**
- AGENTS calls the UI "flat React/TypeScript UI" and says "do not invent a component/service hierarchy". `src/components/` exists with 6 files, including `PrimitiveShowcase.tsx`, which is imported by `SettingsPanel.tsx` and the tests.
- STRUCTURE omits `cleanup.rs`, `error.rs`, `archive_limits.rs`, `src/components/`, `src/setupTests.ts` and `qa/`.

**DOC-2 — Minor — AGENTS.md WHERE TO LOOK / CODE MAP**
- "Detect Steam/Workshop or PZ → `src-tauri/src/main.rs` — Registry lookup, Steam library parsing… live here". The logic actually lives in `discovery.rs`.
- "Change launch behavior → launch.rs, main.rs" is fine.
- The code map lists every command at main.rs. That is correct for the wrappers but hides where the logic is (launch.rs, optimization/, cleanup.rs).

**DOC-3 — Minor — AGENTS.md integrity sidecar**
AGENTS says the sidecar "contains the SHA-256 digest of the exact serialized manifest bytes". The code (optimization/integrity.rs:17-22, `OwnerProof { version, manifest_sha256, manifest }`) also embeds a full copy of the manifest. README.md is correct here; AGENTS.md is stale.

**DOC-4 — Minor — AGENTS.md header / NOTES**
AGENTS says "Branch: release/v0.4.1" and "develop v0.4.1 on release/v0.4.1". That branch does not exist locally; the work is on `feat/self-hosted-pack`, off `main`. The header should reflect the current branch or describe the policy generically.

**DOC-5 — Minor — README "Unit tests exercise the extracted approve/cancel boundary"**
This is technically true, but the test does not cover the production wiring (see AR-4).

**DOC-6 — Minor — AGENTS SAFETY CONTRACT omits implemented safety state**
These files are implemented but not in the contract:
- the `delete-everything.json` / `.tmp` phase marker
- `maintenance.lock`
- `optimizations.pending*` / cleanup markers in `Launcher\`
- the `ProjectZomboid64.exe` running-process refusal on every lock acquisition (optimization/lock.rs:39-46, which also blocks `get_launcher_settings` during play)

README documents them; AGENTS should list them, because the sync engine must treat them as reserved names under `Launcher\`.

---

## Recommended order (all behaviour-preserving)
1. AR-2 + AR-3: single root resolver and single interrupted-delete guard.
2. AR-1: move orchestration out of main.rs.
3. AR-9 + AR-10: introduce `PackRoot` (identical paths) and `settings_key()`.
4. AR-11: split `play` into `prepare_session` + `steam::launch(cachedir)`.
5. AR-8 + AR-5: one strict relative-path validator and a symmetric overlap guard.
6. AR-6 + AR-12: introduce `PackSource`; settings take allocations from the caller.
7. TG-1/TG-3: retarget tests at production `*_locked` paths and regroup by domain; add the TG-2 tests.
8. DOC-1..6.

After steps 1-6 the HTTP sync engine is roughly: a new `PackSource` implementation, a launcher-owned `PackRoot` constructor, a settings-key migration, removal of archive.rs, archive_limits.rs and the Workshop parts of discovery, and the Tauri updater plugin. The optimization, cleanup, lock and session code would need no edits.
