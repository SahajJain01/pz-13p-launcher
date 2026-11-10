# Plan: v0.4.2 audit fixes and migration seams

Spec: `docs/superpowers/specs/2026-11-10-self-hosted-pack-design.md` (section "Order of work", step 2)
Findings: `docs/audit/2026-11-10/{native-safety,frontend-ipc,architecture-tests,deps-packaging}.md`
Branch: `feat/self-hosted-pack`. Tasks run sequentially (they touch shared files).

## Global constraints

- Behaviour-preserving: AGENTS.md SAFETY CONTRACT stays true. Command names, payload shapes, event
  names, launch argv, cachedir, manifest/backup/owner locations, cleanup scopes and Delete
  confirmation behaviour are unchanged unless a task below says otherwise for a confirmed bug.
- Native tests use `tempfile` fixtures only. Never touch real Steam/Workshop/Game/Data folders.
- Do not delete `archive.rs`/`archive_limits.rs`/`zip`: `Launcher.xml` stays the optimization source
  in the self-hosted design (spec overrides AR-12 / AR-6 "PackSource").
- Do not change the bundle identifier `com.administrator.tauri-app` (DP-3) or the Cargo package name.
- Do not tighten manifest path validation in a way that could reject existing v0.3.0/v0.4.x
  manifests (AR-8: share code only where semantics are identical).
- Gates per task (all must pass): `export PATH=$HOME/.bun/bin:$PATH`;
  `bun x vitest run` (run 3x for flakiness), `bun run lint`, `bun run build`,
  `cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check`,
  `cargo test --manifest-path src-tauri/Cargo.toml`, `cargo check --manifest-path src-tauri/Cargo.toml`,
  `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets` (no new warnings), and the Windows cross-check
  `PATH=/usr/lib/llvm-21/bin:$PATH cargo xwin check --manifest-path src-tauri/Cargo.toml --target x86_64-pc-windows-msvc --all-targets`.
  Linux is the dev host; Windows-only code must stay behind `cfg(windows)` with non-Windows stubs.
- Commit per task on the branch with a conventional message. Never push.

## Task 1: Make every gate run on Linux

- NS-12 / DP-7: move `winreg` to `[target.'cfg(windows)'.dependencies]`; gate registry code in
  `discovery.rs` with `cfg(windows)` and a non-Windows fallback (e.g. `steam_root()` returns the
  conventional Linux/Proton-free empty result) without changing Windows behaviour.
- Get `cargo test` compiling and passing on Linux. Tests that are inherently Windows-only (junctions,
  reparse attributes, Windows path conversion) get `#[cfg(windows)]`, not deletion. Report the
  pass/skip counts.
- Fix the flaky frontend test `preserves download/open Workshop and refresh behavior` (fails ~1/3
  runs): find the root cause (timing/act/listener ordering), fix the test or the code, prove with
  10 consecutive passing runs.
- DP-4: upgrade dev tooling to clear `bun audit` critical/high advisories (vite, eslint,
  typescript-eslint within range; vitest to a fixed major if needed). All gates must still pass.

## Task 2: Native safety fixes

NS-1 (fail closed: never discard backups when the owner sidecar is missing; return an error and
keep pending state), NS-2 (run delete/restore filesystem work via `native_task`/spawn_blocking
after the confirmation), NS-4 (Delete Data resolves the Game root only when pending state needs
recovery), NS-10/AR-5 (apply/restore use the same Game/Workshop overlap guard as status),
NS-6/NS-7 (open hashed files and lock files with the no-reparse helpers), NS-8 (only NotFound is
"missing"), NS-11 (preserve error causes/labels), NS-13 (refresh only processes, not `new_all`),
NS-14 (iterative or depth-bounded tree walk). NS-3 is handled in Task 4 together with FE-1.
NS-5 and NS-9: document or fix only if behaviour-preserving and cheap. Each fix gets a test that
fails before and passes after.

## Task 3: Architecture refactor and migration seams

In this order (architecture-tests.md "Recommended order"): AR-2 + AR-3 (single trusted-root
resolver used by every command and `play`, single interrupted-delete guard, break the
optimization↔cleanup cycle); AR-1 (move Delete Everything / Delete Data / restore orchestration from
`main.rs` into a `maintenance` module; `main.rs` becomes thin command wrappers); AR-9 (`PackRoot`
newtype in `paths.rs` producing the identical on-disk paths; remove hand-built layout strings,
expose display paths to the frontend via existing data rather than new commands only if no payload
changes); AR-10 (`settings_key()` seam, same stored keys); AR-11 (split `play` into
`prepare_session` and `steam::launch(cachedir, use_agent)`, identical argv); AR-4, AR-7 if cheap.
TG-1 / TG-4: retarget tests at production paths where test-only copies exist. No behaviour change.

## Task 4: Frontend, IPC and accessibility

FE-1 + NS-3 (ruling: keep the native lease after `found:false` because it protects against a late
game start, as README documents; but the UI must not show "Ready" while the lease is held: show a
waiting state that explains a launcher restart clears it, and native must emit the real
`pz-session-ended` when a late-started game exits); FE-2 (surface Play/Download/Apply/Delete errors
in the main panel, not only the console); FE-3; FE-4 (log as list with polite live region for new
entries only); FE-5; FE-6..FE-14. Keep existing IPC payloads exactly. Add tests for each.

## Task 5: Packaging and dependencies

DP-1 (strict CSP compatible with Tauri 2 IPC; verify `bun run build` and that `tauri.conf.json`
parses), DP-5 (drop unused JS plugin packages), DP-6 (drop unused `tauri-plugin-opener` Rust plugin
and `opener:default` capability if nothing uses it; keep dialog permissions per AGENTS.md), DP-8
(`[profile.release]` with lto/codegen-units/strip/panic as appropriate for Tauri), DP-9 (description
/authors only; keep package name), DP-10 (.envrc self-allow removal; flake webkitgtk_4_1),
DP-11 minor bumps if gates pass. Pin bundle targets to `nsis` (DP-2 prep). Version bump all three
manifests to `0.4.2`.

## Task 6: Tests and docs

TG-2 missing contract tests (allocation change requires restore, entry/size limits via small
synthetic limits if parameterisable, `play` reads saved settings through `prepare_session`).
DOC-1..DOC-6: update AGENTS.md (structure incl. `src/components/`, module map, sidecar description,
branch, lock/marker files) and README (v0.4.2, test commands that now run on Linux).
