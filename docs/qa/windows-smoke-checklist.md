# Windows smoke checklist (v0.4.2)

Automated gates run on Linux: Vitest (jsdom), `cargo test`, clippy, and a
`cargo xwin` compile of the Windows target. None of them run WebView2, the native
dialogs, Windows-only tests, or the real Steam flow. Work through this list on a
Windows 10/11 machine before publishing, and record the results (date, commit,
installer SHA-256, pass/fail, notes) in the release notes, separately from the
automated results.

**Never point maintenance actions at a real Game or Data folder.** Use a throwaway
Steam library, or a copy of the Workshop item and a copy of the Project Zomboid
install folder, for every step that mutates files.

## 1. Native tests on Windows

- [ ] `cargo test --manifest-path src-tauri/Cargo.toml` passes on Windows. This runs
      the `cfg(windows)` tests that Linux compiles out:
      - junction/reparse rejection: `archive_and_preferences_reject_filesystem_links`,
        `reparse_chain_keeps_the_supplied_windows_drive_prefix`. The production
        reparse-attribute check (`FILE_ATTRIBUTE_REPARSE_POINT`) only fires on Windows, so
        every reparse rejection in the suite is only truly exercised by this run.
      - `manifest_relative_paths_reject_windows_drive_absolute_inputs`,
        `manifest_rejects_case_equivalent_windows_relative_paths`
      - `preferences_identity_is_case_insensitive_on_windows`
      - `restore_retries_cleanup_after_an_observable_filesystem_cleanup_failure`
- [ ] `cargo test --manifest-path src-tauri/Cargo.toml -- --ignored` with Project Zomboid
      closed: `real_project_zomboid_named_process_blocks_native_maintenance` copies the test
      binary to a temporary `ProjectZomboid64.exe`, runs it, and expects `GameRunning`.
- [ ] NS-7 lock reparse: in a scratch Workshop copy, replace
      `mods\13thPandemic\Launcher\maintenance.lock` with a symlink or junction pointing
      outside the pack (`mklink`, elevated prompt). Refresh/Apply/Delete must fail with an
      unsafe-path error and must not create or modify the link target. Repeat for
      `%APPDATA%\com.administrator.tauri-app\launcher-settings.lock` (Settings must fail).

## 2. Installer

- [ ] `bun run tauri build` produces only the NSIS `*-setup.exe`.
- [ ] Fresh install starts, and the app title, icon and publisher are correct.
- [ ] On a machine with an earlier MSI install: the MSI must be uninstalled first
      (README "What's new"). Confirm saved preferences survive the switch.

## 3. WebView2, CSP and IPC

- [ ] No CSP violations in the WebView2 devtools console (release build:
      `bun run tauri build --debug` enables devtools).
- [ ] Auto-detect runs on startup and fills the Workshop/Game/Data paths.
- [ ] Opening Settings loads preferences and optimization status (IPC under the strict
      `connect-src ipc: http://ipc.localhost`).
- [ ] Refresh re-runs detection; Download opens the Workshop page in Steam.
- [ ] The Open buttons open the Game, Workshop and Data folders in Explorer.
- [ ] Fonts and styles render (no inline styles are needed under `style-src 'self'`).

## 4. Native dialogs

- [ ] Delete Data: the native confirm dialog appears. **Cancel** changes no files and is
      only logged (no red alert). **OK** clears Data except `Lua`, `Mods`, `options.ini`.
- [ ] Delete Everything: Cancel changes nothing; OK clears Data and restores the
      (scratch) Game folder's optimized files.
- [ ] Both dialogs are modal to the launcher window and keyboard-operable.

## 5. Launch and session

- [ ] Play with the agent off and on: check the Steam launch options in Process
      Explorer or Task Manager's command-line column match the README argv.
- [ ] While playing, Apply, Delete and Settings save are disabled; after the game exits
      the UI returns to Ready.
- [ ] Waiting state: start Play with Steam unable to launch the game (for example,
      offline mode with no cached login). After two minutes the UI shows
      "Waiting for game..." with actions disabled. Then either start the game (it should
      track it and return to Ready on exit) or fully exit Steam and restart the launcher.
- [ ] With the game running, any maintenance action reports "Project Zomboid is running".

## 6. Keyboard and layout

- [ ] Escape closes Settings and returns focus to the Settings toggle.
- [ ] Escape while the RAM `<select>` dropdown is open closes only the dropdown, not
      Settings (WebView2 native select behaviour; jsdom cannot test this).
- [ ] Tab order and visible focus through main panel and Settings.
- [ ] Browser layout via `bun run dev` and `http://localhost:1420/qa/preview.html` at
      375, 768 and 1280 px widths: no overflow or clipped controls, Settings usable at
      each width, alerts visible (one at a time).
