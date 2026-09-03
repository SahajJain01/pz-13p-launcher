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

Pending final reconciliation. Required gates: lint, Vitest, production build, Rust fmt/tests/check, Tauri packaging, real-browser layouts and keyboard at 375/768/1280px, Windows native-dialog and launcher smoke checks. Only temporary fixtures may be mutated during tests. Artifact hashes and final commit/tag will be recorded with release evidence.

The merge baseline (193611e) passed lint, 21 frontend tests, 73 native tests (one process test intentionally excluded from the parallel suite), production build, Rust fmt and check. This is baseline evidence, not a claim that v0.4.0 is released.
