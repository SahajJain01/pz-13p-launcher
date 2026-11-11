# Windows smoke checklist (v0.5.0)

Automated gates run on Linux: Vitest (jsdom), `cargo test` (launcher, `pack-core`,
`pz13p-publish`), clippy, and a `cargo xwin` compile of the Windows target. None of them run
WebView2, the native dialogs, Windows-only tests, NTFS/Defender behaviour, the NSIS installer,
the updater, Caddy on Windows, or the real Steam flow. Work through this list on a Windows 10/11
machine (and the Windows 10 server for section 9) before publishing, and record the results
(date, commit, installer SHA-256, pass/fail, timings, notes) in the release notes, separately
from the automated results.

**Never point maintenance actions at a real Game or Data folder.** Use a throwaway install
folder, a throwaway Steam library or a copy of the Workshop item, and a copy of the Project
Zomboid install folder for every step that mutates files. Use a staging site and staging keys
for sync and self-update tests unless a step says "production".

Staging builds: the committed `distribution.json` / updater endpoint point at
`http://127.0.0.1:8787` and carry the staging pack and updater public keys, all of which a
release build refuses, so staging installers are built with `bun run tauri build --debug`. Every `tauri build` needs `TAURI_SIGNING_PRIVATE_KEY` (and
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`) set.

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
      - `windows_install_roots_validate_in_canonical_form` (verbatim `\\?\C:\` roots, forbidden
        roots in plain form against verbatim candidates)
      - `windows_long_paths_use_backslashes_only`
      - the Windows branches of the sharing-violation retry tests (codes 5/32/33 in the
        launcher, 32/33 in the publisher) and of the publisher's case-insensitive key
        containment.
- [ ] `cargo test --manifest-path src-tauri/Cargo.toml -- --ignored real_project_zomboid`
      with Project Zomboid closed: `real_project_zomboid_named_process_blocks_native_maintenance`
      copies the test binary to a temporary `ProjectZomboid64.exe`, runs it, and expects
      `GameRunning`. (The other ignored tests are data-driven drivers and benchmarks; see
      `docs/qa/v0.5.0-e2e-evidence.md`.)
- [ ] NS-7 lock reparse: in a scratch install folder, replace
      `mods\13thPandemic\Launcher\maintenance.lock` with a symlink or junction pointing
      outside the pack (`mklink`, elevated prompt). Update, Verify files, the optimization
      status loaded after Refresh, and Apply/Delete where reachable must fail with an
      unsafe-path error and must not create or modify the link target. Repeat for
      `%APPDATA%\com.administrator.tauri-app\launcher-settings.lock` (Settings must fail).

## 2. Installer and launcher self-update

- [ ] `bun run tauri build` (with the signing key in the environment) produces only the NSIS
      `*-setup.exe` and its `.sig`. Without `TAURI_SIGNING_PRIVATE_KEY` the build fails at
      the signing step. A release build with the staging `http://` values fails in `build.rs`;
      so does one with an `https://` URL but the committed staging pack key or staging
      updater pubkey (message names the staging key).
- [ ] Fresh install starts, and the app title and icon are correct. Settings > Apps shows
      publisher `administrator` (Tauri's default, kept so the MSI migration below works).
- [ ] Upgrade over a v0.4.2 `setup.exe` install: install v0.4.2, save a preference, run the
      v0.5.0 setup. Expect an in-place upgrade (one entry in Settings > Apps showing 0.5.0).
      After Import, the saved agent/RAM preference is still loaded for the new install folder.
- [ ] Upgrade over a v0.4.1 MSI install: install the `.msi`, save a preference, run the v0.5.0
      setup. Expect the MSI to be removed automatically, then one entry showing 0.5.0.
- [ ] The uninstaller's **Delete application data** checkbox: unchecked keeps
      `%APPDATA%\com.administrator.tauri-app\launcher-settings.json`; checked removes it. The
      install folder (modpack and saves) is not removed either way.
- [ ] Self-update, passive install and relaunch: publish version N+1 to the staging site
      (`pz13p-publish launcher ... --base-url http://127.0.0.1:8787`, debug builds), start
      version N. The banner "Launcher update N+1 available" appears without blocking Play.
      **Update now** shows download progress, then the NSIS installer runs in passive mode
      (progress window, no questions), and the launcher restarts as N+1 under the same
      per-user install. **Later** hides the banner until the next start.
- [ ] Update check failures are log lines only, never alerts, and Play still works: stop the
      server (offline), serve a `latest.json` whose installer returns **404**, and serve an
      installer whose `.sig` does not match (**bad signature**). The last two raise one alert
      "Launcher update failed: ... The current launcher keeps working" after Update now; the
      installer is not run.
- [ ] `prepare_self_update` refusal: start Play (session active) and, from a second launcher
      window or after reloading the webview (Ctrl+R in a debug build), press Update now.
      Expect "Launcher update refused: ..." (`E_BUSY` or `E_GAME_RUNNING`), no installer run,
      and the game session unaffected. Repeat while an Update or Verify files runs in another
      launcher process.
- [ ] Update now with a corrupt `%APPDATA%\com.administrator.tauri-app\launcher-settings.json`
      (replace its content with `{`): the native probe still runs (it checks the default
      install folder), Update now installs, and the corrupt file is unchanged.
- [ ] Production TLS for the updater: a release build pointed at the production
      `https://` host checks for updates through the Windows certificate store (Caddy's
      Let's Encrypt certificate) and honours the Windows **system proxy** (set one in
      Settings > Network > Proxy and confirm the request goes through it).

## 3. Install folder, install and sync

- [ ] First run without a Workshop copy: the default folder is
      `%LOCALAPPDATA%\13thPandemic`. **Change folder** opens the native folder picker; a
      cancelled picker keeps the default. **Install** downloads, then shows Play.
- [ ] Choose a new install folder: refused for a non-empty folder, a drive root (`D:\`), a
      network drive or UNC path, a USB stick, `C:\Program Files\x`, `C:\Windows\x`, a OneDrive
      folder, a folder inside a Steam library or the game folder, names ending in a dot or
      space, and reserved names (`CON`, `NUL`, `COM1`, `COM¹`, `LPT0`, `CONIN$`). An empty folder
      on a second fixed drive is accepted.
- [ ] Recreate a deleted install folder: after an install, delete the whole install folder in
      Explorer, then Refresh and click **Install**. The folder is recreated and the modpack
      downloaded again. Before anything is installed, **Change folder** works again once the
      folder is empty or missing; after an install it is refused.
- [ ] Long paths: use an install folder with a long path (for example
      `C:\Users\<you>\AppData\Local\<120-character folder name>\13thPandemic`) so many pack
      files exceed 260 characters. Install, Verify files and Update succeed without enabling the
      Windows long-path setting.
- [ ] NTFS full install timing (production pack or a full-size staging copy): record wall time
      per phase (Checking, Scanning, Downloading, Installing) and peak memory in Task Manager.
      Reference on Linux/ext4: 139 s total, 79 s installing, 568 MiB. Record the same for a
      no-op Refresh/Update and for Verify files (Linux: 4.6 s and 43.6 s).
- [ ] Defender sharing violations and FlushFileBuffers: run the full install with Microsoft
      Defender real-time protection **on**. No "being used by another process" failures (the
      launcher retries Windows error codes 5/32/33), and the flush phase before Installing does
      not take minutes. Note the time difference with real-time protection off, if allowed.
- [ ] Cancel during Downloading, then Install again: the second run reuses the downloaded
      blobs (the download total shrinks) and finishes.
- [ ] Interrupted update: kill the launcher in Task Manager during Installing. On restart the
      main button says Update ("The last modpack update did not finish"), Play is refused even
      offline, and Update finishes it.
- [ ] Update: publish a changed release to the staging site, Refresh. The button shows Update;
      Play is refused with "A modpack update is available"; Update downloads only the changed
      files; a seed file you edited (`Zomboid\options.ini`) keeps your edit.
- [ ] Offline: stop the staging server. An installed, complete modpack shows the offline
      warning and Play works. Install, interrupted Update and Repair are disabled.
- [ ] Delete Data then **Repair**: the main button shows Repair, Play is refused, Repair (and
      only then Play) works. Kill the launcher during a Delete Data on a large Data folder: the
      install still shows Repair on the next start.
- [ ] Pack sync TLS against production: Install from the production `https://` host
      (Let's Encrypt certificate via Caddy) works. Then with an antivirus HTTPS scanner (Avast,
      AVG, Kaspersky, ESET or Bitdefender web shield) or Fiddler with its root installed into
      the Windows certificate store: Install/Update/Verify still work (pack sync uses the
      Windows certificate store through the platform verifier, like the updater). With an
      untrusted certificate (for example Fiddler **without** its root installed) the sync fails
      at once with a certificate error and is not retried.
- [ ] Pack sync and the **system proxy**: with only a Windows system proxy configured
      (Settings > Network > Proxy > manual proxy, no `HTTPS_PROXY` variable) on a network that
      requires it, Install works and the proxy sees the requests. A PAC script ("Use setup
      script") or a per-scheme `http=...;https=...` list is not supported (expected: offline).
- [ ] Verify files while the channel is rolled back: publish r2, install it, re-point the
      staging channel at the older r1 (`channelOlder`). Play stays allowed, Update is not
      offered, and Settings > **Verify files** is enabled and repairs a deleted modpack file
      without changing the installed release (still r2).
- [ ] Corrupt install state: replace `<install folder>\.pack\installed.json` with `{`. Refresh:
      the main button says **Install** (no crash, no "could not read" alert); Play
      is refused with `E_STATE_CORRUPT` text naming the file and Verify files. Delete Data and
      Delete Everything still work. Verify files (or Install) rebuilds the state
      (`installed.json.corrupt` kept beside it) and Play works again.

## 4. Import from a real Workshop copy

- [ ] On a machine subscribed to the real Workshop item (or a full copy of it in a throwaway
      Steam library), the first-run panel offers **Import from Steam Workshop copy**. Import
      copies the modpack and the saves, then the sync downloads (almost) nothing. Record the
      import time and the first sync time (Linux: 208 s and 41 s for 11.7 GB).
- [ ] The imported files keep the Workshop copy's modification times (compare a few files'
      "Date modified" in Explorer). Cancel an import, start it again: already copied files are
      not copied again.
- [ ] skippedLinks UI: put a junction inside the Workshop copy's `mods\13thPandemic` (scratch
      copy). The import skips it, the launcher shows the skipped count before the "you can
      unsubscribe" text, and nothing is copied through the junction.
- [ ] After a successful import, the main panel shows the notice that unsubscribing deletes the
      Workshop copy, including its saves (copied) and anything played there afterwards.
- [ ] Power-loss durability of the import (optional, VM only): hard-reset the VM during an
      import, then import again; every copied file matches the source (imports flush copies
      before renaming them into place).
- [ ] Workshop copy with optimizations applied (scratch Game copy): Import and Apply are refused
      with "still has optimizations applied"; **Restore original game files on the old Workshop
      copy** shows the native confirm dialog, restores, and the import runs again.
- [ ] Workshop copy in a Steam library reached through a junction: Import and Apply are
      refused with the linked-folder message, which warns that unsubscribing deletes the saves
      in the Workshop copy.
- [ ] After the import, the old Workshop copy has a new
      `mods\13thPandemic\Launcher\maintenance.lock` (expected) and nothing else changed.

## 5. WebView2, CSP and IPC

- [ ] No CSP violations in the WebView2 devtools console of a debug bundle
      (`bun run tauri build --debug`, devtools enabled). Also run the release bundle
      and confirm it renders styled and IPC works under the same CSP.
- [ ] `bun run tauri dev` renders styled with working HMR (edit `src/app.css`, see the
      change without a reload).
- [ ] Opening Settings loads preferences, optimization status and the installed/available
      releases (IPC under the strict `connect-src ipc: http://ipc.localhost`).
- [ ] The Open buttons open the Install, Data and Game folders in Explorer.
- [ ] Fonts and styles render (no inline styles are needed under `style-src 'self'`).

## 6. Native dialogs

- [ ] Delete Data: the native confirm dialog appears. **Cancel** changes no files and is
      only logged (no red alert). **OK** clears Data except `Lua`, `Mods`, `options.ini`.
- [ ] Delete Everything: Cancel changes nothing; OK clears Data and restores the
      (scratch) Game folder's optimized files.
- [ ] Restore original game files on the old Workshop copy: Cancel changes nothing; OK
      restores the scratch Game folder and leaves the Workshop copy's Data alone.
- [ ] All dialogs are modal to the launcher window and keyboard-operable.

## 7. Launch and session

- [ ] Play with the agent off and on: check the Steam launch options in Process
      Explorer or Task Manager's command-line column match the README argv, with
      `-cachedir=<install folder>\mods\13thPandemic\Zomboid`.
- [ ] While playing, Apply, Delete, Update, Verify files, Update now and Settings save are
      disabled; after the game exits the UI returns to Ready.
- [ ] Waiting state: start Play with Steam unable to launch the game (for example,
      offline mode with no cached login). After two minutes the UI shows
      "Waiting for game..." with actions disabled. Then either start the game (it should
      track it and return to Ready on exit) or fully exit Steam and restart the launcher.
- [ ] Start Project Zomboid directly from Steam (not from the launcher) while the launcher
      is idle, then Refresh, Update, open Settings, or Apply: expect "Project Zomboid is
      running". Pressing Play in this state reports "Project Zomboid is already running.
      Close it before launching again."

## 8. Keyboard and layout

- [ ] Escape closes Settings and returns focus to the Settings toggle.
- [ ] Escape while the RAM `<select>` dropdown is open closes only the dropdown, not
      Settings (WebView2 native select behaviour; jsdom cannot test this).
- [ ] Tab order and visible focus through the main panel, the first-run panel, the progress
      panel (Cancel), the launcher update banner and Settings. Focus is not lost when a task
      ends and its controls disappear: after **Later** it is on the main button; after a
      Settings restore of the old Workshop copy, or when a Verify started from Settings ends,
      it is on Settings' Close button.
- [ ] Verify files started from Settings in the 800 px window: the progress bar and Cancel
      appear inside Settings (Modpack section) and Cancel works.
- [ ] Startup with the update host black-holed (firewall rule dropping it): for up to 10 s the
      main button says **Checking...**, never **Install**, for an installed player.
- [ ] Only one `role="alert"` is visible in Settings at a time, and the two Refresh buttons
      (main panel and Settings) have distinct accessible names.
- [ ] Browser preview via `bun run dev` and `http://localhost:1420/qa/preview.html` at
      **375, 768 and 1280 px**: no overflow or clipped controls, Settings usable at each width,
      alerts visible (one at a time). Check each `?state=`: `first-run` (and `&legacy`),
      `legacy-applied`, `installed`, `update`, `updating` (progress and Cancel),
      `interrupted`, `offline`, `rollback`, `offline-first`, `apply-refused`, `repair`,
      `ready` (then Play for playing/waiting), and `&launcher-update` (offer, download
      progress, installing). See the top of `qa/preview.tsx` for the parameters.

## 9. Hosting and publishing (owner's Windows 10 server)

Follow `docs/hosting-windows.md` and `docs/publishing.md` literally; note every step that was
unclear.

- [ ] Caddy runs as a Windows service (`sc.exe` or NSSM), starts after a reboot, and serves
      `https://<host>/` with a valid **Let's Encrypt** certificate (also after the service's
      first start under LocalSystem re-issues it).
- [ ] The launcher's TLS against that host works for both the pack sync and the updater
      (sections 2 and 3).
- [ ] Caddy rules: a Range request on a pack returns 206 with no `Content-Encoding`;
      `/channel/stable.json` is `no-cache`; `/.publisher/history.json`, `/keys/x.key`,
      `/x.KEY`, and any dot-folder return **404**. Put a test `pack-signing.key` copy inside
      the site: it is not downloadable, and `publish` / `launcher` refuse to run until it is
      removed.
- [ ] `keygen --out C:\PZ13P\SITE\keys --site C:\pz13p\site` is refused (case-insensitive
      containment). `icacls` restriction of `pack-signing.key` succeeds or prints a warning.
- [ ] `publish.bat` **three endings**: (a) a normal publish ends with "Publish finished" and
      exit 0; (b) "THE NEW RELEASE IS LIVE, but the publisher could not finish its
      bookkeeping" with exit 2 (for example make `site\.publisher\history.json` read-only
      before the run), and running it again repairs the history; (c) "PUBLISH FAILED - exit
      code 1" with an `error:` line (for example a file named `NUL.txt` in the pack), and the
      previous release stays live.
- [ ] Publish while a client downloads `/channel/stable.json` in a loop: the channel rename
      succeeds (sharing-violation retries) and clients only ever see the old or the new
      release.
- [ ] Prune while a pack is being downloaded: expect `warning: could not delete ...`, a
      non-zero exit, and convergence on the next run.
- [ ] Record the first full publish's time and peak memory (Task Manager) and `verify` time on
      the server (Linux reference with v0.5.0: 19 min, 1.21 GiB; verify 1 min 47 s,
      826 MiB).
- [ ] Pack key rotation on the staging site: build a debug launcher with
      `pack_public_keys: [old, new]`; it accepts releases signed by either. `publish` with the
      new key is refused while the live channel is old-key signed, and succeeds with
      `--previous-public-key <old .pub>` (prints the "signed by the previous pack key" note);
      the launcher then updates normally. A launcher listing only the old key refuses the new
      channel (`E_PACK_INTEGRITY`) until it updates itself.
- [ ] `publish` refuses a `signing_key` inside the pack folder and a pack folder containing a
      `*.key`/`*.pem`/`*.p12`/`*.pfx` file (lists them; nothing written).
- [ ] Caddy with the example global block: `C:\pz13p\caddy\data` holds the certificate after
      the first start (not the LocalSystem profile); after the optional `NT SERVICE\caddy`
      hardening the service still starts and renews.
