# v0.4.1 archive-path patch review

## Scope

The distributor's September 3 clarification places the ZIP at `<workshop>/mods/13thPandemic/Launcher.xml`, beside `Zomboid`, not inside Data/Workshop. This patch changes that one required source location without adding a legacy fallback or changing ZIP mapping/validation, backup ownership, automatic restore, launch arguments, preferences, or IPC contracts.

Settings shows the exact expected path, missing-preset guidance, and native optimization errors. Refresh clears a resolved error. Cleaning still only clears Data and, for Delete Everything, undoes manifest-owned Game changes. Consequently the new top-level archive is preserved; old nested copies are deleted. Native confirmation text and documentation explain this scope.

The actual new distributor archive was not available. The installed Steam item remained manifest `4365976961365702`, with the previous loose-file layout and no Launcher.xml. No claim is made that the new real payload has been installed successfully. Tests use synthetic ZIPs and temporary filesystem fixtures.

## Four independent read-only reviews

All four reviewers inspected the completed patch against v0.4.0 commit `7c8539e73862cc3d84bcf20fd2ceed2cd9333211` with the same requirements. Their source reviews did not substitute for the execution evidence below.

| Reviewer | Angle | Outcome |
| --- | --- | --- |
| Mencius | Native filesystem safety, mapping, backups, transactions, legacy restore, cleanup | No actionable findings. Existing safety boundaries remain intact. |
| McClintock | Frontend IPC, persistence, operation states, races, accessibility | No actionable findings. |
| Boole | Requirements, tests, documentation, unsupported claims | P3: an older frontend cleanup test incorrectly removed the now-preserved archive's presets. Fixed the fixture to separate applied state from source availability and assert retained RAM/presets plus successful reapply. Focused read-only re-review confirmed resolution. |
| Zeno | Versions, dependencies, packaging configuration, refs, provenance | No actionable source findings. Final-commit build, artifact hashes, and publication are main-agent verification responsibilities. |

No actionable finding was dismissed. No material safety or required-behavior issue remains unresolved. Final patch release uses `release/v0.4.1`; earlier branches, version tags, main, `.codex/`, and recovery refs are preserved. Package, Cargo, lockfile application entry, and Tauri versions are 0.4.1. Dependency versions are unchanged; bun.lock has no root version entry to update.

## Executed verification

- Red-first: the new frontend missing-path/error tests and four native path/cleanup regressions failed before implementation.
- `bun install --frozen-lockfile`: passed, no dependency/lock changes.
- `bun run lint`: passed (existing ESLint React-version configuration warning).
- `bun x vitest run`: 28 passed, including the reconciled cleanup/reapply regression.
- `bun run build`: TypeScript and production Vite build passed.
- `cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check`: passed.
- `cargo test --manifest-path src-tauri/Cargo.toml`: 99 passed, one process-name test intentionally ignored in the parallel run.
- The ignored `safety_tests::locking::real_project_zomboid_named_process_blocks_native_maintenance` test passed separately. Total: 100 native tests verified.
- `cargo check --manifest-path src-tauri/Cargo.toml`: passed.
- `bun run tauri build`: candidate portable executable, MSI, and NSIS packaging passed. Rebuild from the exact committed patch before publication; publish commit identity and final artifact hashes in provenance.json and SHA256SUMS.txt rather than treating this candidate as the final artifact.
- `bun x react-doctor . --verbose`: 92/100, one SettingsPanel control-flow-complexity warning. Accepted non-blocking maintenance debt: the component renders explicit operation, settings, and source-availability states; no behavior change or suppression added for this patch.

Browser skill QA inspected the explicitly simulated `/qa/preview.html?missing` fixture at 375x812, 768x900, and 1280x900. No horizontal page/panel overflow; the expected archive path wraps, missing-source guidance and cleaning scope are readable, and Apply stays disabled. Keyboard activation of Close and the Settings toggle restores/transfers focus correctly. Browser IPC is mocked and makes no Game/Data changes.

Computer Use QA launched the built Windows candidate with real Steam discovery. Settings showed the corrected top-level archive path and the missing-archive state. Both Delete Data and Delete Everything native dialogs displayed the new preservation scope. Each was cancelled in its own native dialog; the console reported `Operation cancelled; no files were changed`, and controls unlocked. No Apply, destructive confirmation, or Play was executed against real Game/Data folders. The application was closed before final packaging.

## Limitations

The distributor's new Launcher.xml still needs end-to-end validation once supplied by Steam or the distributor. Archive mapping, rejection, backup/rollback, and restore were verified with fixtures, including the existing legacy-manifest suite. Actual game startup/server connection and MSI/NSIS installation/uninstallation were not performed. Artifacts are unsigned. Prior v0.4.0 audit evidence remains historical in RELEASE-REVIEW.md; this file records only the patch's review and executed checks.
