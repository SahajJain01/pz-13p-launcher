# Frontend / IPC / Accessibility audit — pz-13p-launcher

Branch `feat/self-hosted-pack` @ `277de2e`. This was a read-only review; no repo files were changed.
Baseline: `bun x vitest run` passed 28/28 and `bun run lint` was clean apart from the eslint-plugin-react "React version not specified" warning.
I could not run a production `vite build` to confirm the dev showcase is tree-shaken: the terminal tool refuses to run vite commands.

Note: `src/components/` (ActionButton, PathRow, SettingsPanel, SettingsSection, SettingsIcon, PrimitiveShowcase) holds real UI logic now. AGENTS.md says logic stays in `app.tsx`, so that file is out of date. Line numbers below are for the current tree.

## IPC contract check (TS ↔ Rust)

| Command / event | TS payload | Rust params | Result |
|---|---|---|---|
| auto_detect | `{workshopId}` | `workshop_id` | OK |
| open_workshop | `{workshopId}` | `workshop_id` | OK |
| open_path | `{path}` | `path` | OK |
| resolve_game_root | none | none | OK |
| play | `{appid, workshopId, workshopPath}` | `appid, workshop_id, workshop_path` | OK |
| apply_optimizations / get_optimization_status / delete_data / delete_everything | `{workshopPath}` | `workshop_path` | OK |
| get_launcher_settings | `{workshopPath}` | `workshop_path` | OK |
| set_launcher_settings | `{workshopPath, ...next}` | `workshop_path, use_agent, allocation_gb` | OK by value; uses a spread (FE-9) |
| `pz-session-launched` | reads `cachedir?` | `{cachedir}` | OK |
| `pz-session-ended` | reads `cachedir?, found?` | `{found:false,cachedir}` / `{found:true,cachedir}` | OK |
| Result types | `ApplyResult.already?` and no `applied` | `already: bool, applied: bool` | small type drift (FE-10) |

All payloads match at runtime; I found no field-name drift.

---

## FE-1 — Important (cross-boundary) — `src/app.tsx:134-140`, `src-tauri/src/launch.rs:314-358`
**Problem:** On the `found:false` fallback the UI goes back to `ready` and re-enables every control. The native watcher thread, however, keeps looping in `Waiting` with no exit, and it still holds the `SessionLease`, which owns the `MaintenanceLock`. If PZ never starts (Steam update prompt, user cancels, or a crash before the process shows up), the lock is held until the app restarts. During that time every later `get_launcher_settings`, `get_optimization_status`, `apply`, `delete_*`, `set_launcher_settings` and `play` call fails with a lock-busy error, while the UI says "Ready to play!". If PZ starts late, its real end never reaches the UI either, because `fallback_emitted` suppresses the second `pz-session-ended`. The user can then press Play a second time while the first launch is still pending.
**Fix:**
- Native (preferred): after emitting the fallback, either break and drop the lease, or keep watching and emit a distinct event when the process appears late.
- Frontend (behaviour-preserving): on `found === false`, end the `play` operation but keep a `"waiting"` marker. Show "Game not detected — if it is still starting, wait; otherwise restart the launcher", and keep maintenance disabled until a successful Refresh.

The native owner should decide which one; the frontend option alone only hides the problem.
**Tests:**
- Native (`safety_tests`): `SessionLease` drops the lock after the fallback timeout, using a fake clock.
- FE: after `pz-session-ended {found:false}`, Play becomes enabled and a later `get_optimization_status` rejection is shown, not swallowed.

## FE-2 — Important — `src/app.tsx:178-181, 166, 257`
**Problem:** The console log is the only place errors show up, and the log (`<pre role="log">`) is only mounted while Settings is open, which it is not by default. With Settings closed:
- a rejected `play` (lock busy, interrupted Delete Everything, Steam missing) quietly turns "Playing..." back into "Play";
- a failed `open_workshop` shows nothing;
- listener-binding failures show nothing.

Sighted users see no feedback, and screen-reader users hear nothing.
**Fix:** Add a `lastError` state (or reuse the last log entry), set it in each `catch`, and render it in the main panel as `<p role="alert">`. Clear it when the next operation starts. This doesn't change IPC or locking.
**Test:** Play rejects with "Delete Everything was interrupted" while Settings is closed → `findByRole("alert")` contains that text and the Play button is enabled again.

## FE-3 — Important — `src/app.tsx:119-157, 172`
**Problem:** If listener registration fails, the catch block resets status, but Play stays enabled. The next Play sets `status="playing"` and the `play` operation, and no `pz-session-ended` listener exists to clear them. The UI stays stuck on "Playing..." until restart. The registration-failure path also has no test.
**Fix:** Keep a `sessionListenersReady` state that is set after `Promise.all` resolves. Use it to gate Play: add `!sessionListenersReady` to `disabled` when `status === "ready"`. On registration failure, leave it false and show the FE-2 alert ("Session tracking unavailable; restart the launcher").
**Test:** `listenMock` rejects for `pz-session-ended` → the log/alert shows "Failed to bind session listeners", the Play button is disabled, and `play` is never invoked after a click.

## FE-4 — Important (a11y) — `src/components/SettingsPanel.tsx:329`
**Problem:** The whole console is one growing text node in `<pre role="log" aria-live="polite">{props.log}</pre>`. Replacing that node makes many screen readers (NVDA, and Narrator on WebView2) read the entire log again on every append, rather than just the new line. Separately, `role="log"` already implies `aria-live="polite"`, so the explicit attribute is redundant.
**Fix:** Store log entries as `string[]` and render `{entries.map((e, i) => <div key={i}>{e}</div>)}`, so updates only add nodes. Drop the redundant `aria-live`. Keep the visual `pre` styling through CSS (`white-space: pre-wrap`).
**Test:** After two operations, `getByRole("log").children` has length 2 and the first child is the same DOM node as before the second operation.

## FE-5 — Important (a11y/UX) — `src/app.tsx:231, 236`; `ActionButton.tsx:25`
**Problem:**
1. When status is `ready` but `get_launcher_settings` failed (corrupt preferences fail closed by design), Play is disabled. The main message still says "Ready to play! Click Play…" and gives no reason or recovery step outside the closed panel.
2. `.message` is not a live region, so status changes (ready → playing → ready) are never announced.
3. `ActionButton` sets the native `disabled` attribute when `busy`. The button the user just pressed (Play, Apply, Delete) becomes disabled, and Chromium/WebView2 then moves focus to `<body>`. Keyboard users lose their place on every operation.

**Fix:**
1. Pick the message from a small `Record`-style mapping: if `status==="ready" && !launcherSettings`, show "Launcher settings could not be loaded. Open Settings and Refresh."
2. Add `aria-live="polite"` to `.message`.
3. For `busy`, use `aria-disabled="true"` plus a no-op click guard instead of `disabled`, and keep `disabled` for real unavailability. The `beginOperation` ref guard already stops re-entry, so behaviour stays the same.

**Tests:** settings rejection → the message text explains the reason; after clicking Play with the keyboard, `document.activeElement` is still the Play button and it has `aria-busy="true"`.

## FE-6 — Minor — `src/app.tsx:200-215`
**Problem:** Delete Data and Delete Everything only refresh status on success. A failure after partial mutation (an interrupted Delete Everything, or an error during restore) leaves the old "Applied · N files" summary on screen, even though the native side has changed. Apply already refreshes on failure (line 194).
**Fix:** Call `await refreshOptimizationStatus(workshopPath)` in the delete `catch` as well, still inside the lock. A native cancellation doesn't mutate anything, so refreshing after it is harmless. The convention ("refresh after success") is still met.
**Test:** `delete_everything` rejects → `get_optimization_status` is called again and the new state is rendered.

## FE-7 — Minor — `src/app.tsx:160-170, 237, 241`
**Problem:** Opening the Workshop page reuses the `"refresh"` operation, so the Refresh button shows busy while Steam opens, and the main button gets `aria-busy` with the label "Download". This is cosmetic, but it makes the busy state misleading.
**Fix:** Add `"openWorkshop"` to `NativeOperation` and use it in `busy={operation === "play" || operation === "refresh" || operation === "openWorkshop"}` for the main button only.
**Test:** While `open_workshop` is pending, the Refresh button is disabled but `aria-busy="false"`.

## FE-8 — Minor (a11y) — `src/app.tsx:271-279, 245-268`
**Problems:**
- The toggle has both `aria-pressed` and `aria-expanded`. These are two different patterns (toggle button vs. disclosure), and some screen readers announce both; `aria-expanded` is enough.
- `aria-controls="settings-panel"` points at an element that doesn't exist while collapsed, because the panel is rendered conditionally. That is an invalid IDREF.
- Escape doesn't close the panel.
- The toggle comes after the panel in DOM order, so after opening, Shift+Tab from Close goes back through the main panel, and the toggle is the last tab stop.

**Fix:** Remove `aria-pressed`. Render the panel region always and set `hidden={!showSettings}`, or only set `aria-controls` while open. Add `onKeyDown` with Escape → `onClose` on the panel `<aside>`. Optionally move the toggle wrapper before the region in the DOM and keep the CSS position.
**Test:** The existing disclosure test asserts `aria-pressed` is absent. Pressing Escape inside the panel closes it and focuses the toggle.

## FE-9 — Minor (IPC hygiene) — `src/app.tsx:220`
**Problem:** `invoke("set_launcher_settings", { workshopPath, ...next })` forwards whatever is on `next`. `LauncherSettings` objects come straight from native responses (FE-10 has no runtime validation), so any extra field would be sent as well. This conflicts with the "exact payloads" convention, and `qa/preview.tsx:377` already shows the drift: the mock stores `workshopPath` inside its settings object.
**Fix:** Send `{ workshopPath, useAgent: next.useAgent, allocationGb: next.allocationGb }` explicitly. In the QA mock, destructure in the same way.
**Test:** The existing exact-payload test still passes. Add a case where the settings object has an extra key, and assert it is not sent.

## FE-10 — Minor (type drift) — `src/app.tsx:15-23`, `SettingsPanel.tsx:216-223`
**Problem:**
- The TS `ApplyResult` marks `already` as optional and omits `applied: bool`, but Rust always serializes both.
- `DetectionResult`, `OptimizationStatus` and `LauncherSettings` are cast with `invoke<T>` and never validated. If the native side sends an unknown `state` string, `labels[status.state]` returns `undefined`, and the UI shows "undefined · N files".

**Fix:** Align the types (`already: boolean; applied: boolean`). In `optimizationSummary`, fall back to `"Unknown state"` when the label lookup misses.
**Test:** `get_optimization_status` returns `state: "weird"` → the summary shows "Unknown state · 0 files".

## FE-11 — Minor — `src/app.tsx:93-97`, `src/app.tsx:248`
**Problem:** The Data path (`\mods\13thPandemic\Zomboid`) and the archive path (`\mods\13thPandemic\Launcher.xml`) are rebuilt in the frontend from string literals. That duplicates native path policy. If `workshop_path` ever ends with a separator, the displayed paths get doubled separators (`open_path` canonicalizes, so this is display only).
**Fix:** Define `DATA_SUFFIX`/`ARCHIVE_SUFFIX` constants once, and trim trailing `\\`/`/` before joining. Long-term, have `auto_detect` or the status response return these paths. That would be a payload addition and would need coordinated native work.
**Test:** `workshop_path` ending in `\` → the Data Folder input shows a single separator.

## FE-12 — Minor (StrictMode / dev only) — `src/components/PrimitiveShowcase.tsx:175-177`; `src/main.tsx`
**Problem:**
- The `installAdapter` effect runs on every mount, and twice under StrictMode, so it installs `react-scan`/`react-grab` again each time the Settings panel is opened.
- The loader also accepts `react-scan`'s `scan` export. AGENTS.md only describes the `installReactDevTools()` contract.
- No test renders `<App/>` inside `<React.StrictMode>`, so the double-effect paths (auto-detect guarded by a ref, listener disposal) are only covered by reasoning. I traced both and they look correct: the ref survives the effect replay, and the `disposed` flag unlistens late registrations.

**Fix:** Keep a module-level `Set` of installed adapter names and skip any that are already installed. Wrap one App test in StrictMode.
**Test:** Render `<StrictMode><App/></StrictMode>` → `auto_detect` is invoked exactly once, `listen` is called twice per event (mount and replay), and after unmount no listeners remain.

## FE-13 — Minor — `src/app.tsx:176-177` (race)
**Problem:** `pz-session-ended` and the `play` invoke reply travel on separate channels. If the session ends before the invoke settles (a very short session), the log reads "Game session ended…" followed by "Launch command sent. Waiting for Project Zomboid to exit…". The state is still correct, since `setStatus` only goes from playing to ready, but the log is misleading.
**Fix:** Before logging "Launch command sent…", check `operationInFlight.current === "play"`.
**Test:** The mock fires `pz-session-ended` before resolving `play` → the "Waiting for Project Zomboid to exit" line is absent.

## FE-14 — Minor (test hygiene) — `src/app.test.tsx:465, 530, 551, 576, 628, 632, 653`
**Problem:** The test suite prints `console.info("MANUAL_QA …")` lines. These are evidence strings that the tests don't assert, and they clutter the CI output.
**Fix:** Remove them, or turn them into real `expect` assertions. Record QA evidence separately, as the release gate requires.

## Test gaps (summary)
- Registration failure for either session listener (FE-3).
- `play` rejection path: status goes back to ready and the error is visible with Settings closed (FE-2).
- `open_workshop` rejection and `open_path` rejection being logged.
- `found:false` fallback followed by later IPC (FE-1).
- StrictMode rendering (FE-12).
- Delete Everything failure triggering a status refresh (FE-6).
- Keyboard focus after busy (FE-5) and Escape closing Settings (FE-8).

## Simplifications (no behaviour change)
- `refreshOptimizationStatus` re-fetches `get_launcher_settings` straight after `set_launcher_settings` has already returned the saved value. Pass a `skipSettings` flag, or split it into two helpers.
- In the `handleDelete` label/command/operation triple, replace the ternaries with a `Record<"data" | "everything", {label, command, op, successSuffix}>`, matching the `Record` convention.
- `register(Promise.resolve().then(() => listen(...)))`: the `Promise.resolve().then` wrapper is only there to turn a synchronous throw from `listen` into a rejection. Leave a comment saying so, or use `(async () => listen(...))()`.
