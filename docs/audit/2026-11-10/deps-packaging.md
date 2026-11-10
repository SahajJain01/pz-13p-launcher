# Dependencies / Versioning / Packaging / Provenance audit — pz-13p-launcher

Branch `feat/self-hosted-pack` @ `277de2e`. Read-only; no repo edits. Tools run: `cargo metadata --no-deps`, `cargo tree -d --target all`, `cargo tree -i`, `bun outdated` (bun 1.4.4), `bun audit`. **`cargo audit` / `cargo deny` are not installed — Rust advisory scan was skipped**; Rust advisory status is therefore unverified.

## Verified OK
- Version sync: `package.json:4`, `src-tauri/Cargo.toml:3`, `tauri.conf.json:4` all `0.4.1`; `cargo metadata` reports `tauri-app 0.4.1`.
- Both lockfiles tracked (`bun.lock`, `src-tauri/Cargo.lock`, 507 packages); `.gitignore` ignores the legacy `bun.lockb` only.
- Tauri JS/Rust pairs aligned: `@tauri-apps/plugin-dialog` 2.7.2 ↔ `tauri-plugin-dialog` 2.7.2, `plugin-opener` 2.5.4 ↔ 2.5.4, `@tauri-apps/api` 2.11.1 ↔ `tauri` 2.11.5 (same minor), CLI 2.11.4.
- `zip =8.6.0` exact pin with minimal features matches the AGENTS.md "dependency-upgrade gate" policy; `junction =2.0.0` is Windows dev-only.
- `windows_subsystem = "windows"` set for release (`main.rs:1`).

## Findings

### DP-1 — Important — `src-tauri/tauri.conf.json:22-24`
**Problem:** `"csp": null` disables Content-Security-Policy entirely. The frontend has no `innerHTML`/remote content today, so impact is latent. A self-update feature will add more IPC surface, and any future XSS would then have unrestricted script/connect access to IPC.
**Fix:** Set a strict CSP. Tauri injects nonces/hashes for bundled assets automatically. Example: `"default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: asset: http://asset.localhost; connect-src ipc: http://ipc.localhost"`. Verify with `bun run tauri build` and a Windows smoke run, because WebView2 uses `http://ipc.localhost`.

### DP-2 — Important — no updater prerequisites (`Cargo.toml:20-35`, `package.json:14-20`, `tauri.conf.json:26-36`, `capabilities/default.json`)
**Problem:** None of the following exists:
- `tauri-plugin-updater` (Rust) or `@tauri-apps/plugin-updater` (JS)
- `tauri-plugin-process` (needed for relaunch)
- a `plugins.updater` block with `pubkey` and `endpoints`
- `bundle.createUpdaterArtifacts`
- `updater:*` / `process:*` capability permissions
- any minisign key-management process

AGENTS.md also says no CI, release automation, signing, or publishing exists. An updater cannot be added just by adding the plugin.
**Fix (when implementing):**
1. Generate a key with `bun run tauri signer generate`. Keep the private key and password off-repo (env `TAURI_SIGNING_PRIVATE_KEY[_PASSWORD]` at build time). Commit only the public key in `plugins.updater.pubkey`.
2. Add HTTPS-only `endpoints` (static `latest.json` or a server). Set `bundle.createUpdaterArtifacts: true`.
3. Register the plugin with `#[cfg(desktop)]`. Grant only `updater:default` (+ `process:allow-restart` if relaunching from JS), or drive it entirely from Rust and grant nothing.
4. Choose a single installer format for updates. On Windows, `targets: "all"` builds both MSI and NSIS, and the updater installs whichever format `latest.json` points to. Pick one (NSIS recommended for per-user installs) and set `plugins.updater.windows.installMode`.
5. Document the key-loss and rotation procedure: a lost private key means existing installs can never auto-update.
6. Optionally add Authenticode signing (`bundle.windows.certificateThumbprint`/`signCommand`) to reduce SmartScreen friction. Minisign does not replace this.

### DP-3 — Important (latent) — `tauri.conf.json:5` identifier `com.administrator.tauri-app`
**Problem:** The identifier is a scaffold placeholder. It is also load-bearing for compatibility:
- Persisted settings live in `app_config_dir()` = `%APPDATA%\com.administrator.tauri-app\launcher-settings.json` (`settings.rs:30`; AGENTS.md SAFETY CONTRACT).
- WebView2 user data lives under `%LOCALAPPDATA%\com.administrator.tauri-app`.
- The NSIS/MSI install identity and the updater's in-place upgrade target are tied to identifier/productName. *Unverified:* the exact derivation (NSIS manufacturer/registry key and WiX upgradeCode) needs checking against the Tauri bundler source before any change.

Changing the identifier in an update would orphan saved per-Workshop settings. It could also install side-by-side instead of upgrading, leaving two launchers and breaking the updater chain.
**Fix:** **Do not change it** for the first updater release. Treat identifier and productName as frozen. If a rename is ever wanted, ship it with an explicit migration:
- copy `launcher-settings.json` from the old config dir, with fail-closed validation
- add an installer hook to uninstall the old product
- pin `bundle.windows.wix.upgradeCode` explicitly before the first MSI release so it never drifts

Recording the frozen identifier in AGENTS.md is recommended.

### DP-4 — Important — npm dev toolchain advisories (`bun.lock`; `package.json:22-36`)
**Problem:** `bun audit` reports 20 advisories (2 critical, 7 high, 9 moderate, 2 low). All are in **dev/build-only** packages; none ship in the bundle:
- tinypool 1.1.1 via vitest: 2× critical prototype-pollution→RCE (GHSA-5gmw-xhrv-c9v3, GHSA-85c8-ppgw-ccpr)
- vite 7.3.5: dev-server issues, several Windows-specific launch-editor issues
- esbuild 0.27.7: Windows dev-server file read
- vitest/@vitest/mocker 3.2.6
- brace-expansion, minimatch, js-yaml (eslint), source-map-js (postcss)

The Vite dev server is relevant because the project develops and smoke-tests on Windows.
**Fix:**
1. `bun update` within ranges: vite→7.3.8, eslint→9.39.x, typescript-eslint→8.72.x. Commit `bun.lock`.
2. Plan vitest 3→≥4.1.12 to clear the tinypool/mocker advisories. This is a major bump, so run the full frontend test gate.
3. Re-run `bun audit` until no critical/high advisories remain.

### DP-5 — Minor — unused JS dependencies (`package.json:18-19`, `27-28`)
**Problem:**
- `@tauri-apps/plugin-opener` and `@tauri-apps/plugin-dialog` are runtime `dependencies` but are never imported in `src/`. Only `@tauri-apps/api/core` and `/event` are used, and dialogs are invoked natively from Rust (`main.rs:23,300-310`).
- `@typescript-eslint/eslint-plugin` and `@typescript-eslint/parser` duplicate what the `typescript-eslint` meta-package (used in `eslint.config.js`) already provides.
- `eslint.config.js:1` imports `@eslint/js`, which is not declared. It resolves only transitively through `eslint`, which is fragile under strict installers.

**Fix:** Remove the two unused plugin JS packages. Remove the two `@typescript-eslint/*` packages. Add `@eslint/js` as an explicit devDependency at the same version as `eslint`.

### DP-6 — Minor — unused Rust plugin and over-broad capabilities (`main.rs:456`, `Cargo.toml:22`, `capabilities/default.json:8-10`)
**Problem:**
- `tauri_plugin_opener` is registered, but Rust opens URLs and paths with the `open` crate (`main.rs:33,50`, `discovery.rs:89`). `OpenerExt` is never used.
- Granting `opener:default` therefore exposes JS-callable `open_url` (http/https/mailto/tel) and reveal-item-in-dir with no consumer.
- `dialog:allow-open` and `dialog:allow-confirm` are also not needed for Rust-side `DialogExt` calls, since capabilities gate only webview IPC. The frontend never calls the dialog JS API.

**Fix:** Drop `tauri-plugin-opener` (crate + registration) and `opener:default`. Note that AGENTS.md currently *mandates* keeping `dialog:allow-open` and `dialog:allow-confirm`, so removing them needs a documented contract change. At minimum, drop the opener grant. `core:default` is acceptable.

### DP-7 — Minor — Rust duplicates and stale crates (`Cargo.toml:26,31`)
**Problem:**
- `cargo tree -d` shows the usual Tauri-ecosystem duplicates: windows-* 0.42/0.48/0.52/0.53, syn 1/2/3, thiserror 1/2, toml_edit ×3, getrandom ×3. These are transitive and not actionable.
- Direct `winreg = "0.52"` duplicates `winreg 0.55` already in the graph (via `tauri-build → tauri-winres → embed-resource`, build-only).
- `sysinfo = "0.30"` (0.30.13) is several minors behind and pulls an older `windows` crate.
- `tempfile` is a normal dependency. It is legitimately used at runtime (`settings.rs:100`, `archive.rs:13`), so no change there.

**Fix:** Optionally bump `winreg` to 0.55 and `sysinfo` to current, with `cargo test` and a Windows smoke test. Low priority. Install `cargo-audit` (or `cargo-deny`) and run it before release, since that gate is currently absent.

### DP-8 — Minor — no release profile (`src-tauri/Cargo.toml`, absent)
**Problem:** There is no `[profile.release]`, so the build uses defaults: larger binary, no LTO, symbols not stripped. Size matters for updater download payloads.
**Fix:** Add `[profile.release]` with `codegen-units = 1`, `lto = true`, `opt-level = "s"` (or 3), and `strip = true`. Avoid `panic = "abort"` unless backend error paths are confirmed not to rely on unwinding (spawn_blocking/JoinError handling at `main.rs:91,300`). Rebuild and smoke-test.

### DP-9 — Minor — placeholder package metadata (`Cargo.toml:2,4-5`, `package.json:2`, `tauri.conf.json:26-36`)
**Problem:**
- Crate and package names are `tauri-app`; `description = "A Tauri App"`; `authors = ["you"]`.
- The bundle has no `publisher`, `copyright`, `shortDescription`/`longDescription`, or `windows` section (`webviewInstallMode`, `nsis.installMode`).
- `targets: "all"` builds MSI + NSIS on Windows.

The NSIS publisher, the installer "Publisher" field, and the exe metadata are all derived from these placeholders, which is poor provenance for a distributed binary.
**Fix:** Set `description`, `authors`, `bundle.publisher`, and `bundle.copyright`. Restrict `targets` to `["nsis"]` (or `["msi"]`) to match the updater choice (DP-2). Keep `identifier`, `productName` and the binary name unchanged. Note: changing the Cargo package name changes `tauri-app.exe` and may affect NSIS uninstall/update paths, so verify before changing.

### DP-10 — Minor — dev shell and tooling hygiene (`.envrc:2`, `flake.nix:5,18,25`, `package.json:11-12`)
**Problem:**
- `.envrc` runs `direnv allow` from inside itself. That self-authorizes and defeats direnv's trust prompt.
- No `flake.lock` is committed, so the dev shell is not reproducible.
- `nixos-24.05` is EOL. Its `webkitgtk` attribute is the 4.0 ABI, while Tauri 2 needs `webkitgtk_4_1`. `nodejs_20` is EOL.
- `"test": "vitest"` is watch mode. AGENTS.md uses `bun x vitest run` for gates, so this is a footgun for automation.
- `"lint": "eslint . --ext .ts,.tsx"`: `--ext` is redundant under flat config.

**Fix:** Remove line 2 of `.envrc`. Commit `flake.lock`. Move to a supported nixpkgs with `webkitgtk_4_1` and `nodejs_22`. Add a `"test:run": "vitest run"` script. Drop `--ext`. All of this is optional dev shell; it does not affect Windows production.

### DP-11 — Minor — minor-version drift of Tauri packages
**Problem:** Upstream is at `@tauri-apps/api`/CLI 2.12.4, plugin-dialog 2.8.4, and plugin-opener 2.7.3. Rust uses caret `"2"` ranges, and the JS side pins exactly. Bumping one side without the other triggers the CLI's version-mismatch build error.
**Fix:** When adding the updater, bump all Tauri crates and JS packages together in one commit, then run `cargo update -p tauri -p tauri-build -p tauri-plugin-dialog …` so the lockfile major/minor pairs match.

## Not checked
- Rust advisories: cargo-audit is not installed.
- Real Windows packaging/installer behavior.
- License compliance of the dependency tree.
