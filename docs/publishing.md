# Publishing the modpack and the launcher (server owner guide)

This guide is for the server owner. It covers the jobs you repeat: publishing a new modpack
release after you update the server's mods, checking it, cleaning up old releases, and
publishing a new launcher version. It also covers the two signing keys and how to keep them
safe.

The one-time server setup (folders, DNS, firewall, Caddy, running Caddy as a Windows service)
is in [hosting-windows.md](hosting-windows.md). Do that first. This guide assumes the same
folder layout:

```text
C:\pz13p\caddy\       caddy.exe and the Caddyfile
C:\pz13p\site\        the web root (players download from here)
C:\pz13p\publisher\   pz13p-publish.exe, publish.bat, publish.toml
C:\pz13p\keys\        pack-signing.key and pack-signing.pub (never inside site\)
```

All commands below are typed in a **Command Prompt** (Start → type `cmd` → Enter). You do not
need administrator rights for publishing.

## What you need

| | |
| --- | --- |
| Windows | Windows 10, 64-bit |
| Free memory | **2 GB free RAM** while publishing. The first publish of the full pack peaked at 1.79 GiB in testing; `verify` peaked at 826 MiB. |
| Free disk | About **8 GB** in `C:\pz13p\site` for the first release (the full pack compresses from 10.9 GiB to 7.2 GiB in 227 pieces). Each later release adds roughly the compressed size of the files that changed, until you prune. |
| Time | First publish of the full pack: about **18 minutes** on an 8-core test machine (slower on fewer cores). Later publishes compress only changed files, but still re-read the whole pack folder to find the changes, so expect a few minutes. `verify` of the full pack: about 2 minutes. |
| Upload | Every player who installs from scratch downloads about **7.7 GB**. Updates download only what changed. |

These times were measured on Linux (`docs/qa/v0.5.0-e2e-evidence.md`), not on your server, so
treat them as a guide.

## 1. One-time: the pack-signing key

The launcher only installs a modpack release signed with your private key. Create the key once:

```bat
cd C:\pz13p\publisher
pz13p-publish.exe keygen --out C:\pz13p\keys --site C:\pz13p\site
```

It writes:

- `C:\pz13p\keys\pack-signing.key`: the **secret** key. Never share it, never put it in
  `site\`.
- `C:\pz13p\keys\pack-signing.pub`: the public key. It also prints it on screen.

Send the **public** key (the printed line, or the `.pub` file) to the launcher developer. It is
built into the launcher (`pack_public_key` in `src-tauri/distribution.json`). `keygen` refuses
to overwrite an existing key, and refuses an `--out` folder inside the site.

Then **back up `pack-signing.key` now** (see [Key custody](#7-key-custody-and-backups)).

## 2. One-time: `publish.toml`

1. Copy `publish.example.toml` to `publish.toml` in `C:\pz13p\publisher\`.
2. Open it in Notepad and set the three paths:
   - `pack`: the server's copy of the modpack, for example the server's Steam Workshop folder
     `...\steamapps\workshop\content\108600\<item id>`. A folder that contains
     `mods\13thPandemic`, or the `13thPandemic` folder itself, also works.
   - `site`: `C:\pz13p\site`.
   - `signing_key`: `C:\pz13p\keys\pack-signing.key`.
3. Leave `seed_globs` alone unless the developer asks you to change it. Files that match it
   (`Zomboid\options.ini` and everything under `Zomboid\Lua\`) are installed only when a player
   does not have them yet, so the players' own settings survive updates.

Keep the single quotes around Windows paths, as in the example file.

## 3. Publish a modpack release

Do this right after you update the server's mods, so players and server match.

1. Make sure the server's mod update has **finished** (a file that changes during a publish
   stops it with "changed while publishing").
2. Double-click `C:\pz13p\publisher\publish.bat`.
3. Wait. It prints a progress line every couple of seconds while it reads and hashes the pack,
   then compresses only new or changed files, writes them to `site\packs\`, writes the release
   list to `site\manifests\`, and switches `site\channel\stable.json` to the new release
   **last**. Players never see a half-written release: until that last switch they keep
   getting the previous one.
4. Read the ending. `publish.bat` shows one of three:

| Ending | Exit code | What it means | What to do |
| --- | --- | --- | --- |
| **Publish finished.** | 0 | The new release is live. If nothing had changed, it says "No changes" and publishes nothing. | Nothing. Players get it the next time they open the launcher (it shows **Update**). |
| **THE NEW RELEASE IS LIVE, but the publisher could not finish its bookkeeping.** | 2 | Players already get the new release, but saving the publish history failed (disk full, antivirus holding the file, ...). | Fix the cause the `error:` line names, then double-click `publish.bat` again. It adds the missing release back to the history. |
| **PUBLISH FAILED - exit code N** | anything else | With an `error:` line above it: nothing changed for players, the previous release is still live. Without one (for example code 101): the publisher crashed. | Fix what the `error:` line says and run it again. After a crash, run `verify` (section 4) first to see which release is live. |

Common `error:` lines and fixes are listed in [hosting-windows.md §8](hosting-windows.md#8-publish-a-pack-update).

5. Check from any browser: `https://<your DNS name>/channel/stable.json` shows the new
   `release` id.

Options, if you ever need them (`pz13p-publish.exe publish --help`):

- `--dry-run`: report what would be published, write nothing.
- `--release <id>`: choose the release name. The default is the UTC time,
  `YYYYMMDD-HHMMSS`. Use lower case only. A name that was already used (in any mix of
  upper/lower case) is refused, because a published release is never replaced.
- `--force`: publish even when nothing changed (also repairs a site whose packs were damaged).

To publish without double-clicking (same thing `publish.bat` runs):

```bat
cd C:\pz13p\publisher
pz13p-publish.exe publish --config publish.toml
```

## 4. Check a release with `verify`

Run this after the first publish, after restoring a backup, after moving servers, and whenever
a player reports a download error:

```bat
cd C:\pz13p\publisher
pz13p-publish.exe verify --site C:\pz13p\site --public-key C:\pz13p\keys\pack-signing.pub
```

It does exactly what a launcher does: checks the signature on `channel\stable.json`, the
release list's hash, every pack's size and SHA-256, and unpacks every file and checks it. It
only reads. It ends with `Release <id> verified: <N> files (...), <N> packs (...)`, or names
what is damaged. If something is damaged, run `pz13p-publish.exe publish --config publish.toml
--force` to store it again, then `verify` once more.

## 5. Prune old releases

Old packs stay on disk so players who are still updating from an older release can finish.
About once a month, free the space:

```bat
cd C:\pz13p\publisher
pz13p-publish.exe prune --site C:\pz13p\site --keep 3 --dry-run
pz13p-publish.exe prune --site C:\pz13p\site --keep 3
```

The first line only lists what would be deleted. The rules:

- `--keep N` keeps the newest N releases that actually went live (always including the live
  one) and every pack they use. Keep at least **2**, never prune with `--keep 1` right after a
  publish: players in the middle of an update need the previous release. `--keep 0` is refused.
- A release only counts if it is in the publish history, `site\.publisher\history.json`.
  A release list left behind by a publish that failed before its last switch was never seen by
  players: prune reports it as "never published" and deletes it without counting it.
- If `history.json` is lost, unreadable or empty while releases exist, the publisher will not
  guess which releases were real. Prune then deletes **nothing** (except leftover temp files)
  and prints the list of releases it found. Restore `history.json` from a backup if you can.
  Otherwise follow the two-step `--accept-history` procedure in
  [hosting-windows.md §9](hosting-windows.md#9-prune-old-releases). Never put
  `--accept-history` in a scheduled task.
- If two release files on disk differ only in upper/lower case (only possible if someone
  created or renamed files by hand), prune refuses to run until you remove the extra one.
- If Caddy is sending a pack at that moment, Windows may refuse to delete it. Prune prints
  `warning: could not delete ...`, finishes everything else and exits with an error. Run it
  again later.

## 6. Publish a launcher update

The launcher updates itself: on start it checks `site\launcher\latest.json`, shows "Launcher
update <version> available" with **Update now** / **Later**, and installs the new version
silently and restarts. You publish a new launcher version like this.

### 6a. Get a signed installer

Either the developer sends you the build folder (it holds `PZ 13th Pandemic_<x.y.z>_x64-setup.exe`
and `PZ 13th Pandemic_<x.y.z>_x64-setup.exe.sig`), or you build it yourself on a Windows build
machine:

1. **One-time production settings** (in the repository; the build refuses wrong values):
   - `src-tauri\distribution.json`: `base_url` = `https://<your DNS name>`, `channel` =
     `stable`, `pack_public_key` = the public key from section 1.
   - `src-tauri\tauri.conf.json`: `plugins.updater.endpoints` =
     `["https://<your DNS name>/launcher/latest.json"]` (the same host as `base_url`) and
     `plugins.updater.pubkey` = the **updater** public key (section 7, key 2).
2. Raise the version number in `package.json`, `src-tauri\Cargo.toml` and
   `src-tauri\tauri.conf.json` (the same number in all three, always higher than the last
   published one: launchers never install an older or equal version).
3. In PowerShell, put the updater private key in the environment and build:

   ```powershell
   $env:TAURI_SIGNING_PRIVATE_KEY = Get-Content -Raw C:\keys\updater.key
   $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = '<the key password>'
   bun run tauri build
   ```

   Every `tauri build` needs these two variables, because each build also signs the installer
   for self-update. Without them the build fails at the signing step. A release build also
   fails on purpose if `distribution.json` or the updater endpoint still uses `http://`
   (test builds against a local test server use `bun run tauri build --debug` instead).
4. The signed installer is in `src-tauri\target\release\bundle\nsis\`.
5. Work through `docs/qa/windows-smoke-checklist.md` before publishing it.

### 6b. Put it on the site

Copy that `nsis` folder to the server, then:

```bat
cd C:\pz13p\publisher
pz13p-publish.exe launcher --bundle C:\path\to\nsis --site C:\pz13p\site --version 0.5.0 --base-url https://cdn.13thpandemic.net --notes "What changed"
```

It copies the installer and its `.sig` to `site\launcher\<version>\` and replaces
`site\launcher\latest.json` last. Check `https://<your DNS name>/launcher/latest.json` shows
the new version. Running launchers offer the update on their next start.

- The installer's file name must contain the version (`..._0.5.0_x64-setup.exe`); a mismatch is
  refused.
- A version that is already published is never silently replaced. Re-running with the same files
  is fine. A different build needs a new version number (or `--force`, only if you really must).
- Launchers older than v0.5.0 have no self-update. Players on v0.4.x download and run the
  v0.5.0 setup once by hand; from then on updates arrive in the launcher.

## 7. Key custody and backups

There are two different private keys. Keep both **off** the web server's `site\` folder, out
of the repository, out of chat and e-mail.

| | Key 1: pack-signing key | Key 2: launcher updater key |
| --- | --- | --- |
| File | `pack-signing.key` (from `pz13p-publish keygen`) | `updater.key` + its password (from `bun x tauri signer generate -w <path>`) |
| Signs | every modpack release (`channel\stable.json`) | every launcher installer (`.sig`) |
| Who holds it | the server owner (on the publishing server) | whoever builds the launcher |
| Public half lives in | `src-tauri\distribution.json` (`pack_public_key`) | `src-tauri\tauri.conf.json` (`plugins.updater.pubkey`) |
| If it is **lost** | You cannot publish modpack releases that existing launchers accept. A launcher update with a new public key is needed (still possible while key 2 is safe), and the site has to be switched to the new key with the developer's help. | Existing launchers can no longer update themselves. Every player has to download and run a new setup by hand. |
| If it **leaks** | Someone who can also change your site's files could publish a modpack players' launchers accept. Tell the developer so the key can be replaced. | Someone who controls your site could push their own launcher to players. Tell the developer at once. |

Back up both keys **today**:

- Copy `C:\pz13p\keys\` (and the updater key and its password, if you build the launcher) to a
  USB stick kept somewhere else, or into a password manager.
- Do not keep the only copy on the server.
- On Windows, `keygen` tries to restrict `pack-signing.key` to your account. If it printed a
  warning, right-click the file → Properties → Security and leave only your account and
  Administrators.

Also back up `C:\pz13p\publisher\publish.toml`, `C:\pz13p\caddy\Caddyfile` and, if you can,
the whole `C:\pz13p\site\` folder **including** `site\.publisher\` (the publish history). The
site can be rebuilt by publishing again, but a copy keeps players' downloads small. Moving to a
new server is covered in [hosting-windows.md §11](hosting-windows.md#11-backups-and-moving-servers).

## 8. Quick reference

| Task | Command |
| --- | --- |
| Publish the modpack | double-click `publish.bat` |
| See what would be published | `pz13p-publish.exe publish --config publish.toml --dry-run` |
| Check the live release | `pz13p-publish.exe verify --site C:\pz13p\site --public-key C:\pz13p\keys\pack-signing.pub` |
| Free disk space | `pz13p-publish.exe prune --site C:\pz13p\site --keep 3` (try `--dry-run` first) |
| Publish a launcher version | `pz13p-publish.exe launcher --bundle <nsis folder> --site C:\pz13p\site --version <x.y.z> --base-url https://<host> --notes "<text>"` |
| Help for any command | `pz13p-publish.exe <command> --help` |

Exit codes of `pz13p-publish.exe`: `0` success, `1` error (an `error:` line says why), `2` the
new modpack release is live but its bookkeeping failed (publish again), `101` crash.
