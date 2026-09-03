# v0.4.0 review and release gate

## Requirements under review

- Ship one Windows launcher with default-off, per-Workshop `Enable zbNative agent` and manually selected archive-derived RAM allocation. No Automatic option. Persist outside Data in Tauri app config. Missing presets clear and disable Apply.
- Preserve Play `{ appid, workshopId, workshopPath }` and Apply `{ workshopPath }` IPC. Native code reads preferences. New get/set settings commands use `{ workshopPath }` and `{ workshopPath, useAgent, allocationGb }`; responses use camelCase settings. Optimization status adds `available_allocations`.
- Agent argv inserts `-agentlib:zbNative`, `--` after `-applaunch`, `108600`; cachedir, server (`pz.13thpandemic.net`), port (`16261`) unchanged.
- Require the ZIP at `<workshop>/mods/13thPandemic/Zomboid/Workshop/13thPandemic/Contents/mods/13thPandemic/Launcher.xml`. Map `Launcher/ProjectZomboid/**` to Game root; selected `Launcher/Allocation/<N>GB/ProjectZomboid64.json` to root JSON; every other regular non-preset file relative to `Launcher/`. Exclude unselected presets.
- Validate every entry before installation; reject traversal/absolute/unsafe Windows paths, duplicates, links/reparse points, malformed presets, and file/directory conflicts. Use native Rust ZIP and temporary staging.
- Preserve verified backups, ownership proof, rollback/recovery, and v0.3.0 manifest restore compatibility. Source/allocation changes require Delete Everything before reapply. No standalone Restore UI.
- Delete Data preserves complete Lua/Mods directories and options.ini case-insensitively. Delete Everything clears all Data and automatically restores overwritten originals/removes optimization-created Game files; unrelated Game files stay untouched. Both retain the Data root.
- Explicit user clarification during implementation: **delete** the nested Launcher.xml archive during cleaning, not preserve it as an exception. Preferences/backups remain outside Data. Archive must be downloaded again afterward.
- Update README, AGENTS, DESIGN; preserve existing visual language, shared controls, focus and busy/error behavior.
- Preserve `.codex/`, internal refs, and existing tags. Annotated v0.3.0 at a9884ac; merge safety into main; verify/push main+tags; delete obsolete local/origin release/v0.2.0 and release/v0.3.0; work on release/v0.4.0; synchronize three versions; create v0.4.0 and publish only after review reconciliation.

## Four independent review scopes

1. Native filesystem safety: archive mapping/validation, backups, transactions, legacy restore, cleanup.
2. Frontend integration: exact IPC, persistence, launch modes, selection, locks/races, accessibility.
3. Requirements/tests/docs: missing behavior, regressions, failure coverage, unsupported claims.
4. Release readiness: dependency/version consistency, Windows packaging, refs, artifact provenance.

Each review must be read-only against the same completed diff and report severity, file/line evidence, impact, suggested verification, and limitations. Confirmed material defects block publication; reconcile, fix, test, and re-review critical fixes. Rebuild after source changes.

## Verification record

Implementation snapshot reviewed independently: `193611e..afb5f407c7353841983de207b2b22bf4ce1a361e`. All four reviewers were read-only and received identical requirements and source boundaries.

| Reviewer | Findings | Reconciliation |
| --- | --- | --- |
| Averroes — native safety | P2 ZIP parser could allocate an unbounded declared ZIP64 index before checking the entry limit; focused review found fallback to an older directory bypassed the initial fix. | Reproduced fallback red-first with a two-entry fixture. Added bounded preflight plus a poisoning candidate-seek guard, fixed archive offset, parsed identity/count checks and verified metadata reuse. Bounded central/ZIP64 extension metadata. Ten targeted parser tests cover fallback, comments, valid ZIP32/ZIP64, poison/short-read/cursor behavior and limits. |
| Linnaeus — frontend | P2 malformed optional archive prevented ordinary Play and agent updates; P3 failed save still announced success. | Archive errors now clear RAM/block Apply only; preference corruption still fails closed. Save outcome explicitly distinguishes loaded/saved/failed and retains confirmed values. |
| Aristotle — requirements/tests | Independently confirmed the archive/Play coupling; final review found P3 extension-limit fixture also failed unrelated structural checks. | Deduplicated the Play finding. Rebuilt the extension fixture with real bytes and consistent offsets: exact 64-KiB boundary accepted, one-byte excess rejected specifically for the cap. Native and rendered-IPC tests cover invalid archive, agent updates, stale RAM and error status. |
| Poincare — release | P1 frozen JS/native Tauri dependency versions differed despite a working local installation. | Pinned compatible API/CLI/dialog/opener versions, regenerated and committed the JS lockfile, tested frozen install; native lockfile retained. |

No actionable finding was dismissed as unsupported. At `7216d5f`, frontend, requirements and release reviewers reported no remaining actionable findings; native review correctly held publication for the fallback bypass. Frontend and release reviewers cleared `6c00dd0`; native and requirements reviewers cleared the final code `2224c8cf0b930daaf6d3ab06e58a0a0df08c3525`, including the strengthened cap fixture and short-read/EOF/probe handling. All four review angles have no remaining actionable findings. Reviewers were source/diff reviewers, not independent operators of the UI or packaging tools.

Executed after initial reconciliation: frozen Bun install, ESLint, 26 Vitest tests, TypeScript/Vite production build, Rust formatting, 90 native tests (one process-name integration test excluded from the parallel run), and Cargo check all passed. After fallback hardening at `6c00dd0`, 95 native tests and Cargo check passed. The excluded process test also passed separately with `--ignored --test-threads=1`. Filesystem tests used temporary fixtures only. Final-patch results and artifact hashes are recorded in release evidence, separately from these checkpoints.

Final code checkpoint `2224c8c`: all ten targeted parser tests and all 96 parallel-suite native tests passed (one process test separately verified); formatting and Cargo check passed. The final documentation-only commit records these outcomes. Rebuild from that exact release commit, complete launcher smoke, and publish fresh SHA-256 sums with the v0.4.0 assets. Earlier installers must not be uploaded.

Browser skill QA used the explicitly simulated `/qa/preview.html` fixture: 375x812, 768x1024 and 1280x900 layouts inspected without horizontal overflow; narrow stacked paths, scrollable Settings, keyboard focus ring/navigation and close-focus restoration checked. This is browser evidence, not native filesystem integration evidence.

Computer Use smoke: the preliminary Windows release launched with real Steam/Workshop discovery. The Delete Everything native dialog displayed the archive-deletion/automatic-restore scope. Cancellation was verified in Console as `Operation cancelled; no files were changed`, with actions unlocked. No real Game/Data files were mutated and no game session was started. A disposable Cargo-example dialog harness failed Windows loader startup because it lacked Common Controls v6 resource linkage; the release binary had the resource and displayed the real dialog. The unused harness was removed rather than shipped.

React Doctor: 92/100, one non-blocking SettingsPanel control-flow-complexity warning (accepted maintenance debt). Bun audit fixes removed 48 advisories from the dev/build dependency tree. One low-severity esbuild dev-server advisory remains: [GHSA-g7r4-m6w7-qqqr](https://github.com/evanw/esbuild/security/advisories/GHSA-g7r4-m6w7-qqqr). It concerns esbuild's Windows `servedir` HTTP API; this project uses Vite's server and esbuild transforms/contexts, not that API, and esbuild is not shipped in the launcher. Retain Vite's supported esbuild range rather than force an incompatible 0.x override; do not start an esbuild file server from this checkout.

Limitations: the real nested modpack archive was unavailable on this PC, so mapping/install/restore were verified with synthetic ZIP/tempfile fixtures, not the distributor's payload. Actual Steam game startup/server connection and installation/uninstallation of MSI/NSIS were not exercised. Artifacts are unsigned. Browser mocks, preliminary packaging and jsdom tests do not substitute for final-commit packaging or native-dialog evidence. Final commit/tag and artifact SHA-256 hashes belong in the published release and checksum asset.

The merge baseline (193611e) passed lint, 21 frontend tests, 73 native tests (one process test intentionally excluded from the parallel suite), production build, Rust fmt and check. This is baseline evidence, not a claim that v0.4.0 is released.
