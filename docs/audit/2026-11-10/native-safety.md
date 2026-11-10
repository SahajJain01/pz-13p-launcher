# Native safety audit: `src-tauri/src/**`

Branch `feat/self-hosted-pack`. This was a read-only review; no repo files were changed. Line numbers refer to the current checkout.

**Test baseline:** `cargo test` **does not build on Linux**. `winreg` is an unconditional dependency (`Cargo.toml:31`), and on Linux it hits `compile_error!("OS not supported")`. I used a scratch `CARGO_TARGET_DIR`. Because of this, none of the native tests in this report were executed. See NS-12.

Severity scale: Critical (contract broken in a normal flow) / Important (data loss or contract gap in a plausible flow) / Minor / Seam (migration enabler).

No Critical findings. The manifest, owner sidecar, rollback and confirmation logic is careful, and most error paths fail closed.

---

## Important

### NS-1: A pending manifest without its owner sidecar deletes the backups without rolling back the Game folder
- **File:** `optimization/store.rs:211-213` (also `:237-239`), which reaches `remove_pending_state` → `remove_backups` (`:286-304`).
- **Problem:** Apply runs in this order:
  1. `write_pending`: write the pending manifest and the owner temp, then commit the owner.
  2. `install`: overwrite Game files.

  If `optimizations.owner` disappears (AV quarantine, the user, or a partial copy) while `optimizations.pending.json` exists *after* install has started, the next `has_state`/`has_pending`/`recover_pending` call silently runs `remove_pending_state`. That **deletes the verified backup set**, but the overwritten Game files stay optimized, so the originals are permanently lost. The contract says "Missing … sidecars fail closed". Here the missing sidecar becomes a destructive cleanup. Test `integrity.rs:203` covers only a forged `Created` entry, where nothing is lost.
- **Fix (keeps the contract):** in the `pending_exists && !owner_exists && !owner_temporary_exists` branch, return `InvalidManifest("pending manifest ownership sidecar is missing")` and leave the backup set untouched. This matches the committed-manifest branch at `:214-216`. If auto-discard has to stay for the forged case, only discard when the backup root is absent or empty, so nothing restorable is ever deleted.
- **Test:** apply with one `Overwritten` entry, then convert to pending (`recovery.rs:16` helper), then delete `optimizations.owner`, then call `recover_pending_at_root`. Assert an `Err`, that the backup file still exists with its original bytes, and that the Game file is unchanged.

### NS-2: Destructive commands run blocking filesystem work on the async runtime
- **File:** `main.rs:183-194`, `:214-226`, `:260-272`.
- **Problem:** `restore_optimizations`, `delete_data` and `delete_everything` are `async` commands. After the dialog they call `*_at_path` directly: full Data-tree walks, `remove_dir_all`, SHA-256 of every Game file. Every other heavy command uses `native_task` (`spawn_blocking`). A large Data folder stalls a Tokio worker, and with it IPC/event delivery (`pz-session-*`).
- **Fix:** `native_task(move || delete_data_at_path(&workshop_path)).await`, and the same for the other two. Payloads and confirmation ordering are unchanged.
- **Test:** none needed natively. A frontend test that already asserts a single invoke stays valid.

### NS-3: The Play session lease can hold the maintenance lock until the launcher exits
- **File:** `launch.rs:319-339`.
- **Problem:** after `SESSION_STARTUP_TIMEOUT` the watcher emits `pz-session-ended {found:false}` but keeps looping on `Waiting` with the `MaintenanceLock` held. This is intentional: tests `launch.rs:104/131` cover a late PZ start. But if PZ never starts (the user cancels a Steam update or the launch fails), every Apply, Status, Settings and Delete call returns `MaintenanceBusy` ("Another launcher instance…") until the launcher restarts. The UI shows "ready".
- **Fix (needs a product decision):** add a second bound, e.g. release after 10–15 min with no process, and keep the existing fallback event. At minimum, return a distinct error such as `SessionActive` ("Waiting for Project Zomboid to start…") instead of the misleading multi-instance message.
- **Test:** `SessionTracker`/`SessionLease` unit test with an injected clock: no process for N ticks after the hard deadline produces `Ended` and drops the lease.

### NS-4: Delete Data requires a PZ install even when nothing is pending
- **File:** `main.rs:228-232`.
- **Problem:** `delete_data_at_path` calls `discovered_game_root()?` unconditionally. If PZ is uninstalled or the library moved, Delete Data fails with "Could not locate ProjectZomboid install directory", although `delete_data_at_roots` only needs the root when `has_pending_state_locked` is true. `delete_everything_at_path` (`:281-288`) already resolves it lazily.
- **Fix:** pass `discovery::pz_install_dir(&discovery::steam_root())` as an `Option`. `delete_data_at_roots` already errors with `NotFound` when pending recovery needs it.
- **Test:** `delete_data_at_roots(workshop, None)` with no state clears Data. A test already exists via `delete_data_at_root`; add one covering the command wrapper's lazy resolution.

---

## Minor

### NS-5: The path-based TOCTOU window remains for mutations other than open
- **File:** `paths.rs:137-175`, used by `transaction.rs:44,90,195`, `store.rs:396,415`, `cleanup.rs:243,248`.
- **Problem:** the "ensure → act → ensure" pattern detects a swapped junction *after* `create_dir_all`, `rename`, `remove_file` or `remove_dir_all`. In `open_write_no_reparse` (`paths.rs:204-208`), `create(true)` can create an empty file under a junction swapped in after the first check. It is rejected afterwards, but the file stays outside the root. The truncate is correctly deferred. `remove_dir_all` is safe: std does not follow junctions since 1.58.1. Exploiting this needs a racing local attacker, so the risk is low.
- **Fix (no behaviour change):** document the residual window in `paths.rs`. Longer term, use handle-relative operations (`cap-std` `Dir`, or `NtCreateFile` with `RootDirectory`) for the Game root.
- **Test:** none practical. Keep the existing junction tests (Windows-only).

### NS-6: `hash_file` follows reparse points
- **File:** `optimization/inventory.rs:73-91`.
- **Problem:** it uses `File::open` without `FILE_FLAG_OPEN_REPARSE_POINT`. The callers check components first, so this is only a TOCTOU read (it leaks a hash, not data). Backup verification (`transaction.rs:186,247`) could hash a swapped target.
- **Fix:** `hash_file_in(root, path)` built on `paths::open_read_no_reparse`. All callers already know the root.
- **Test:** on Windows, a symlink at the destination makes `destination_state` return `Err`. This already passes via `ensure_*`; the new test should assert on the handle path.

### NS-7: Lock files open through reparse points before they are checked
- **File:** `optimization/lock.rs:31-38`, `settings.rs:53-60`.
- **Problem:** `create(true)` without the reparse flag, followed by `reject_reparse`. A symlink raced in can create or open the target before rejection.
- **Fix:** call `paths::set_open_reparse_point` (make it `pub(crate)`) plus `reject_open_handle_reparse` on the lock handle. Same semantics.
- **Test:** on Windows, `maintenance.lock` as a symlink makes `acquire` return `Err`, and the link target is not created.

### NS-8: `ensure_existing_components_safe` treats any metadata error as "missing"
- **File:** `paths.rs:160`.
- **Problem:** `while symlink_metadata(existing).is_err()` walks upwards on `PermissionDenied` and similar errors too, so the canonical check runs on an ancestor instead of failing.
- **Fix:** loop only on `ErrorKind::NotFound` and propagate other errors as `BackendError::io("inspect", …)`.
- **Test:** hard to build portably. A unit test via a non-UTF-8 or overlong path is acceptable, or document the behaviour.

### NS-9: "Read" helpers mutate state
- **File:** `cleanup.rs:71-123` (`read_delete_everything_state` renames and deletes), `store.rs:36-68` (`has_state`/`has_pending` call `repair_publication`, which can delete backups; see NS-1), `optimization/mod.rs:232` (`get_optimization_status` runs `recover_pending`, which rolls back Game files).
- **Problem:** this is by design (recovery tests rely on it), but the names hide mutation. Status polling from the UI can mutate the Game folder without confirmation, and `delete_everything_at_path` (`main.rs:278`) "reads" the state twice.
- **Fix:** rename to `load_or_recover_*` / `recover_and_check_*`. In `delete_everything_at_path`, pass the already-loaded state into `delete_everything_locked_with_hook` instead of re-reading. Both changes are behaviour-neutral.
- **Test:** existing recovery tests cover this. Add one asserting status recovery is idempotent: two calls give the same result and the second performs no mutation.

### NS-10: The Game/Workshop overlap check exists only in Status
- **File:** `optimization/mod.rs:227-231`. It is missing in `apply_from_source_locked` (`:72-80`) and `prepare_restore_at_root_locked` (`:279-284`).
- **Problem:** if the roots overlap, Apply could overwrite `Launcher/backup` or the manifest. `starts_with` is also case-sensitive, while identities elsewhere use `identities_match`. This is unreachable with Steam layouts today, but becomes plausible with a launcher-owned root (see SEAM-3).
- **Fix:** extract `ensure_roots_disjoint(workshop, destination)` and call it in Apply, restore preparation and status. Compare components case-insensitively on Windows.
- **Test:** `apply_to_root(workshop, workshop/mods/13thPandemic)` returns `Err` with no files written.

### NS-11: Error information is lost or mislabelled
- `settings.rs:61`: `try_lock().map_err(|_| MaintenanceBusy)` drops real I/O errors. Fix: match `TryLockError::WouldBlock` the way `lock.rs:47` does.
- `settings.rs:72,80,90,103`, `archive*.rs invalid()`: preference and archive errors use `InvalidPath`, so the UI shows "Unsafe path: Invalid preferences…". Fix: add `BackendError::InvalidSettings(String)` and keep the Display text otherwise.
- `lock.rs:41`: when PZ is running, the error is `MaintenanceBusy` ("Another launcher instance…"). Fix: add a `GameRunning` variant.
- `launch.rs:214`: a failed spawn of the bootstrap `steam.exe` is discarded with `let _ =`. Fix: log it, or fold it into the later launch error.
- All commands flatten `BackendError` into `String`, so the frontend can only detect `Cancelled` by matching text. Optional: serialize `{kind, message}`, coordinated with the frontend.
- **Tests:** a unit test for each Display string. The settings lock contention test should assert `MaintenanceBusy` only for `WouldBlock`.

### NS-12: Native tests are Windows-only to build
- **File:** `Cargo.toml:31`, `discovery.rs:5,37-41`.
- **Fix:** move `winreg` to `[target.'cfg(windows)'.dependencies]` and gate `steam_root_from_registry` with `#[cfg(windows)]`, plus a non-Windows stub returning `None`. Note: `has_windows_reparse_attribute` is `false` off Windows, so junction tests only prove themselves on Windows. Keep running them there.
- **Test:** this change is what lets `cargo test` run on Linux (the existing Nix dev shell).

### NS-13: `System::new_all()` runs on every maintenance acquisition
- **File:** `lock.rs:60`, `launch.rs:206,315`.
- **Problem:** it refreshes disks, networks and components on every Status/Settings call and on each Play.
- **Fix:** use `System::new()` followed by `refresh_processes()`. Same observable behaviour.
- **Test:** existing `ensure_process_names_allow_maintenance` tests.

### NS-14: Unbounded recursion in `reject_reparse_tree`
- **File:** `paths.rs:87-100`.
- **Problem:** recursion depth equals tree depth. A deeply nested Data folder (Windows supports long paths) can overflow the stack inside `spawn_blocking`, which aborts the process. It also stats every file twice.
- **Fix:** an iterative stack like the one in `inventory.rs:24-58`, using `entry.file_type()`.
- **Test:** build a 2,000-level-deep tree in a tempdir and assert that `clear_data_root` returns `Ok`/`Err` without crashing.

---

## Duplication, dead code and simplification (behaviour-preserving)

- **NS-15: duplicated helpers.**
  - `store::has_state`/`has_pending` (`store.rs:36-68`) differ only in the return expression. Extract `fn active_state(workshop) -> BackendResult<(bool /*pending*/, bool /*committed*/, bool /*cleanup*/)>`.
  - `launch::ensure_session_start_is_safe` (`launch.rs:236-245`) duplicates `optimization::ensure_no_interrupted_delete_locked` (`mod.rs:143-154`) almost word for word. Call the latter.
- **NS-16: Data-root scan logic appears twice.**
  - `cleanup::preflight_clear_data_root` and `clear_data_root` (`cleanup.rs:212-291`) repeat the root inspection, canonicalisation, `read_dir` collection, type check and preserve test.
  - Extract `plan_data_clear(root, mode) -> Vec<(PathBuf, Kind)>`. Preflight returns `len()`, and clear iterates the plan with the existing per-entry rechecks.
  - Also, `clear_data_root` runs `reject_reparse_tree` over every entry (`:226-228`) and again per removed entry (`:242`). The first pass already covers the second, but keep the second as the TOCTOU recheck.
- **NS-17: the Delete Everything state has a dead `Option`.**
  - `validate()` requires `removed.is_some()` (`cleanup.rs:62`), so `unwrap_or(result.removed)` and `unwrap_or(0)` (`main.rs:389,393`) are dead, and the actual `result.removed` is discarded.
  - Keep the serde shape but expose `fn removed(&self) -> u64`. Document that the planned count is reported on purpose (test `recovery.rs:408` depends on it).
- **NS-18: the same atomic-publish pattern exists in three places.**
  - `write_pending` (`store.rs:121-149`), `write_delete_everything_state` (`cleanup.rs:147-177`) and `integrity::write_temporary`/`commit_temporary` all do "create_new temp → write+fsync → ensure → rename".
  - Extract `paths::publish_new(root, temp, final, bytes)`.
  - The literal `"optimizations.pending.tmp"` appears 4× (`store.rs:106,126,154,300`). Move it to `model.rs` as `PENDING_TEMP_FILE`.
  - Parent-directory fsync after rename is absent everywhere. On NTFS this matters less, but note it.
- **NS-19: backup verification runs three times per entry.**
  - `restore_entry` calls `preflight_entry`, which hashes the backup, then re-hashes the backup (`transaction.rs:185-192`) and the destination twice (`:163,169/202`).
  - The second backup hash adds nothing over the first. Drop `:185-192` and keep the pre-copy `ensure_*` checks.
  - Better: copy from the backup through one verified handle, so the copied bytes are the ones that were hashed.
- **NS-20: small cleanups.**
  - `main.rs:428-433` `trusted_workshop_from_detected` and `:435-441` `parse_workshop` are single-call wrappers.
  - `error.rs:64-71` has a separate `Cancelled =>` arm that can be merged into the `None` arm.
  - `discovery.rs:53` compiles the regex on every call (use a `LazyLock`).
  - `discovery.rs:76` converts to a `String` with `/`→`\` and every caller converts back to `Path`. Return `PathBuf`.
- **NS-21: `open_path` fails when Data doesn't exist yet.**
  - `main.rs:62` canonicalizes `workshop_zomboid_root`, which errors before the first Play.
  - The fix is to skip allowed roots that are missing, using `filter_map(... .ok())`. Opening the Game or Workshop root then still works.
  - Test: `trusted_open_path_from_roots(game, game, workshop_without_data)` returns `Ok`.

---

## Archive / Workshop (to be deleted): safety-only

- I found no genuine safety bugs.
  - `validate_name` rejects `:` (ADS), reserved names, trailing dot or space, `\` and control characters.
  - Raw central records are re-scanned for reparse/link attributes and duplicates.
  - `unwrap`s at `archive.rs:222,306,313-315` and `archive_limits.rs:12-18` are infallible (fixed-size buffers).
  - Staging uses `TempDir` with `create_new` and no-reparse opens.
- One residual gap: duplicate detection uses `to_lowercase()` (Unicode) while NTFS uses its upcase table. The edge cases are rare and harmless, because `create_new` in staging fails on a real collision anyway.

---

## Migration seams (Workshop → launcher-owned install root)

- **SEAM-1: `paths.rs` already centralises every derived path.**
  - `workshop_zomboid_root`, `launcher_root`, `optimization_backup_root` and `MODPACK_DIR`/`LAUNCHER_DIR` (`paths.rs:9-70`) are the only places the `mods/13thPandemic` layout is spelled out. `archive::source_path` and `optimization_source_root` (test-only) are the exceptions.
  - Introduce `struct InstallRoot(PathBuf)` (canonical, validated) with methods `data()`, `launcher()`, `backups()`. The rest of the code takes `&Path` workshop values, so this is mostly a type swap.
- **SEAM-2: root trust is decided in one function.**
  - `main.rs:417-426` `trusted_workshop` (Steam detection + `launch::validate_workshop_path`) and `launch.rs:180-186` (Play duplicates it).
  - Replace both with `trusted_install_root(supplied)` that compares against the launcher-config value instead of Steam discovery. `open_path` (`main.rs:36-51`) needs the same swap.
  - Settings identity (`settings.rs:34-41`) keys on `root_identity`, so existing per-Workshop preferences will not migrate automatically. Plan a one-time key rewrite, or key on a fixed install ID.
- **SEAM-3: lock and manifest anchoring.**
  - `MaintenanceLock::acquire` canonicalises the root and creates `Launcher/` (`lock.rs:21-27`). Everything downstream uses `maintenance.workshop()`, so this is the single choke point.
  - The manifest stores only `destination_root` (the Game root), not the source root. Manifests survive a root move only if `Launcher/` moves with them. Decide whether manifest, owner and backup move to the new root, or whether you require Delete Everything before migrating.
  - Add NS-10 (roots disjoint) before the new root can live near the Game folder.
- **SEAM-4: the archive boundary is narrow.**
  - `optimization/mod.rs:46-70` (`Bundle::open`/`stage`/`sha256`/`allocations`), `mod.rs:233-241` and `settings.rs:125,135` (`archive::available`) are the only consumers.
  - A synced-pack source can implement the same three-method surface. `apply_from_source_locked` already takes any staged directory plus `ArchiveIdentity`, which could become a `{pack_version, sha256, allocation_gb}` identity, keeping `#[serde(default)]` for older manifests.
- **SEAM-5: steps to drop with Workshop discovery.**
  - `discovery::find_workshop_item`/`WorkshopId`/`workshop_uri`, `open_workshop`, the `auto_detect` Workshop branch, and `trusted_workshop_id` in `launch.rs:270-280`.
  - Keep `steam_root`/`pz_install_dir`/`parse_libraryfolders`: Game-root discovery and `steam.exe` launch still need them.
  - The `-cachedir` derivation (`launch.rs:153`) goes through `workshop_zomboid_root`, so it moves automatically with SEAM-1. That is a contract change: AGENTS.md pins the canonical cachedir, so update AGENTS.md alongside the code.
