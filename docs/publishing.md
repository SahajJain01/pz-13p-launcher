# Publishing the modpack and the launcher (server owner guide)

This guide is for the server owner. It covers the jobs you repeat: publishing a new modpack
release after you update the server's mods, checking it, cleaning up old releases, and
publishing a new launcher version. It also covers the two signing keys, how to keep them
safe, how to change the pack key, and what to do when something is lost.

The one-time server setup (folders, DNS, firewall, Caddy, running Caddy as a Windows service)
and the list of error messages with their fixes are in [hosting-windows.md](hosting-windows.md).
Do the setup first. How the current server is actually set up, what to back up and how to move
it to another PC: [server-runbook.md](server-runbook.md). This guide assumes the same folder
layout:

```text
C:\pz13p\caddy\       caddy.exe, the Caddyfile and data\ (Caddy's certificates)
C:\pz13p\site\        the web root (players download from here)
C:\pz13p\publisher\   pz13p-distributor.exe (the Distributor app), pz13p-publish.exe, publish.bat, publish.toml
C:\pz13p\keys\        pack-signing.key and pack-signing.pub (never inside site\ or the pack folder)
C:\pz13p\pack\        your pack folder: the master copy of the modpack (section 0)
```

All commands below are typed in a **Command Prompt** (Start → type `cmd` → Enter). You do not
need administrator rights for publishing.

## What you need

| | |
| --- | --- |
| Windows | Windows 10, 64-bit |
| Free memory | **2 GB free RAM** while publishing (a safe floor). The first publish of the full pack peaked at **1.21 GiB** in testing with v0.5.0 (before v0.5.0's memory fix it was 1.79 GiB); `verify` peaked at 826 MiB. |
| Free disk | Reserve **30 GB** for `C:\pz13p\site`. The first release takes about **8 GB** (the full pack compresses from 10.9 GiB to 7.2 GiB in 227 pieces). Each later release adds roughly the compressed size of the files that changed, until you prune (section 5). |
| Time | First publish of the full pack: about **19 minutes** on an 8-core test machine (slower on fewer cores). Later publishes compress only changed files, but still re-read the whole pack folder to find the changes, so expect a few minutes. `verify` of the full pack: about 2 minutes. |
| Upload | Every player who installs from scratch downloads about **7.7 GB**. Updates download only what changed. |

These figures were measured on Linux (`docs/qa/v0.5.0-e2e-evidence.md`), not on your server,
so treat them as a guide.

## 0. Your pack folder (the master copy)

The **pack folder** (`pack` in `publish.toml`, `--pack` on the command line) is your own master
copy of the modpack: exactly the files every player should have. It is the same folder you used
to upload the modpack to the Steam Workshop. Whatever is in it is what players get; whatever is
not in it is removed from players' installs on the next update (only files the modpack itself
installed earlier, never their saves or their own files).

It must contain this layout (the publisher prints which layout it found):

```text
C:\pz13p\pack\
  mods\13thPandemic\
    Launcher.xml                      the optimization archive (required by the launcher)
    Zomboid\Mods\...                  the mods
    Zomboid\Lua\...                   default Lua settings (installed only when a player lacks them)
    Zomboid\options.ini               default options (installed only when a player lacks it)
    ...                               everything else the modpack ships
```

A folder that contains `mods\13thPandemic`, or the `13thPandemic` folder itself, both work.
`mods\13thPandemic\Launcher\` is the launcher's own state and is never published.

Rules:

- **Never point `pack` at a folder Steam manages**, such as
  `...\steamapps\workshop\content\108600\<item id>`. Steam can change or delete it at any time
  (an update, a verify, an unsubscribe), and the Workshop item can no longer hold this pack.
  Keep your master copy in your own folder, for example `C:\pz13p\pack`.
- Never put keys (`*.key`, `*.pem`, `*.p12`, `*.pfx`) or `pack-signing.key` in the pack folder.
  Everything in it is sent to every player. `publish` refuses to run and lists such files, and
  refuses a `signing_key` inside the pack folder.
- When you change the server's mods, change them **in the master copy**, then copy the same
  mods to the game server (or point the game server at the same files). How the mod files
  reach the game server is up to your server setup; the launcher only cares that the master
  copy and the game server match.

**Updating the modpack, in order:**

1. Update the master copy (`C:\pz13p\pack`): add, replace or remove mods and their files.
2. Run a dry run and read it:
   `pz13p-publish.exe publish --config publish.toml --dry-run`. Check the `Pack folder:` line
   (the right folder?) and the added/changed/removed counts (what you expect?).
3. Publish (section 3). Players' launchers now show **Update**.
4. Update the game server's mods the same way and restart the game server.
5. Tell players to open the launcher and click **Update**.

**Going live the first time, in order:**

1. One-time server setup: [hosting-windows.md](hosting-windows.md) sections 1 to 5.
2. Create the pack key (section 1) and send the **public** key to the launcher developer.
3. The developer builds launcher v0.5.0 with the production values (section 6a).
4. Publish the modpack (section 3), then check it with `verify` (section 4).
5. Publish the launcher (section 6b).
6. Tell players to download and run the v0.5.0 setup once.

## 1. One-time: the pack-signing key

The launcher only installs a modpack release signed with your private key. Create the key once:

```bat
cd C:\pz13p\publisher
pz13p-publish.exe keygen --out C:\pz13p\keys --site C:\pz13p\site
```

It writes:

- `C:\pz13p\keys\pack-signing.key`: the **secret** key. Never share it, never put it in
  `site\` or in the pack folder.
- `C:\pz13p\keys\pack-signing.pub`: the public key. It also prints it on screen.

Send the **public** key (the printed line, or the `.pub` file) to the launcher developer. It is
built into the launcher (an entry of `pack_public_keys` in `src-tauri/distribution.json`).
`keygen` refuses to overwrite an existing key, and refuses an `--out` folder inside the site
(add `--site` so it can check before the first publish).

On Windows, `keygen` removes inherited permissions from `pack-signing.key` and gives **only the
account that ran `keygen`** full control (not Administrators). If it printed a warning instead,
right-click the file → Properties → Security and leave only your account. Because only that
account can read it, copy the key to another machine with a normal copy (Explorer, `copy`), not
with a tool that keeps permissions (`robocopy /COPYALL`); otherwise the new machine's account
cannot read it until you take ownership and run
`icacls C:\pz13p\keys\pack-signing.key /grant:r %USERNAME%:F`.

Then **back up `pack-signing.key` now** (see [Key custody](#7-key-custody-and-backups)).

## 2. One-time: `publish.toml`

1. Copy `publish.example.toml` to `publish.toml` in `C:\pz13p\publisher\`.
2. Open it in Notepad and set the three paths:
   - `pack`: your pack folder, the master copy (section 0), for example `C:\pz13p\pack`.
   - `site`: `C:\pz13p\site`.
   - `signing_key`: `C:\pz13p\keys\pack-signing.key`.
3. Leave `seed_globs` alone unless the developer asks you to change it. Files that match it
   (`Zomboid\options.ini` and everything under `Zomboid\Lua\`) are installed only when a player
   does not have them yet, so the players' own settings survive updates.
4. Leave `previous_public_key` commented out. It is only used while changing the pack key
   (section 7a).

Keep the single quotes around Windows paths, as in the example file.

## Publishing with the Distributor app

The **Distributor** (`pz13p-distributor.exe`) is the normal way to publish. It is a window in
the launcher's style that runs the same publisher as `publish.bat` (same format, same checks,
same site lock and history), and reads and writes the same `publish.toml` next to it. Publish
on the server itself (over Remote Desktop when you are away).

**Setup.** Put `pz13p-distributor.exe` in `C:\pz13p\publisher\`, next to `publish.toml`.
Nothing is installed: copying the whole `C:\pz13p\publisher\` folder to another PC keeps it
working (Windows 10 already has the WebView2 runtime it needs). Start it by double-clicking.
If there is no `publish.toml` yet, pressing **Change…** next to a path creates one from the
example (comments included); the app only changes `pack`, `site` and `signing_key`, and keeps
`seed_globs`, `previous_public_key` and your comments.

**Publish.**

1. Check the **Live release** card: the release players get now (its signature is checked with
   your key), and the free space on the site drive.
2. Check the three paths under **Settings** (pack folder, site folder, signing key). Each says
   **OK** or what is wrong.
3. Press **Scan**. It reads and hashes the whole pack folder (a progress bar shows files, bytes
   and speed) and writes nothing. It then shows how many files were added, changed and removed
   (with the lists), how much new data would be stored, and the pack-folder layout line. A
   yellow warning appears when `mods\13thPandemic\Launcher.xml` is missing (players cannot
   use Optimize) or older than files in a `mods\13thPandemic\Launcher\` folder next to it
   (that folder is never published; rebuild `Launcher.xml` first). Warnings do not block.
4. Press **Publish**. It cannot be started twice. The ending is shown in the window and matches
   the three `publish.bat` endings in section 3: **Release … is live**; **LIVE BUT
   INCOMPLETE** (players already get the release; fix the error shown and press **Publish**
   again to finish the bookkeeping; a no-change retry then says **Bookkeeping finished**
   when it has recorded the live release in the publish history); or **Publish failed**
   (nothing changed for players; the error says why, for example another publish holding
   the site lock). If the scan found no
   changes, **Publish** stays off and **Publish anyway…** (the CLI's `--force`) asks first.
5. **Verify live release** runs the same check as section 4 and shows its result line.

**Clean up old releases** does section 5: set how many releases to keep (default 3), press
**Preview** (deletes nothing), then **Delete…** (asks first). When the publish history is
incomplete it deletes nothing and shows the list; after checking it, use **Accept history and
delete…**, exactly like `prune --accept-history`.

Closing the window during a publish or clean-up asks first; closing then is safe (players keep
the release that is live, and you can run it again), except during the few seconds the
channel is switched, when the app asks you to wait. The **Publisher log** at the bottom shows
the publisher's own notes and warnings.

**Building the app (maintainers).** Run `bun run distributor:exe` to build the frontend and
cross-build the portable Windows exe with embedded assets. Release builds without Tauri's
`custom-protocol` feature are refused rather than shipping a blank window that tries the
localhost dev server. For development, run `bun run distributor:dev` (Vite) and, separately,
`PZ13P_DISTRIBUTOR_CONFIG=<publish.toml> cargo run --manifest-path src-tauri/Cargo.toml -p pz13p-distributor`.
Debug builds still use the dev server; no `custom-protocol` feature is needed.

The rest of this guide describes the command-line publisher, which stays available for scripts
and for anything the app does not do (keygen, launcher updates, key rotation).

## 3. Publish a modpack release

Do this after you have updated the master copy, in the order in section 0.

1. Make sure your changes to the master copy have **finished** (a file that changes during a
   publish stops it with "changed while publishing").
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

Common `error:` lines and their fixes are listed in
[hosting-windows.md, "Publisher messages"](hosting-windows.md#7-publisher-messages-and-fixes).

5. Check from any browser: `https://<your DNS name>/channel/stable.json` shows the new
   `release` id.

Options, if you ever need them (`pz13p-publish.exe publish --help`):

- `--dry-run`: report what would be published, write nothing.
- `--release <id>`: choose the release name. The default is the UTC time,
  `YYYYMMDD-HHMMSS`. Use lower case only. A name that was already used (in any mix of
  upper/lower case) is refused, because a published release is never replaced.
- `--force`: publish even when nothing changed (also repairs a site whose packs were damaged).
- `--previous-public-key <file or key>`: only while changing the pack key (section 7a).

To publish without double-clicking (same thing `publish.bat` runs):

```bat
cd C:\pz13p\publisher
pz13p-publish.exe publish --config publish.toml
```

When a publish writes a new release, it first re-checks the SHA-256 of every live pack the new
release reuses; a damaged pack is never reused (its files are stored again). `--dry-run` and a
run that finds no changes check existing packs by size only, so they stay fast; a pack damaged
without a size change is caught by `verify`, and `publish --force` then repairs the site.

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
  [hosting-windows.md, "If history.json is lost"](hosting-windows.md#if-historyjson-is-lost).
  Never put `--accept-history` in a scheduled task.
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

**Normally the developer does this step** and sends you the build folder (it holds
`PZ 13th Pandemic_<x.y.z>_x64-setup.exe` and `PZ 13th Pandemic_<x.y.z>_x64-setup.exe.sig`).
Keep every build folder you publish, with the SHA-256 of the installer, off the server (see
section 7b).

To build it yourself you need a Windows build machine with a clone of the repository and the
tools in the README's [Development → Prerequisites](../README.md#prerequisites): Rust (MSVC
toolchain) with the Visual Studio C++ build tools, WebView2 (part of Windows 10/11), and Bun.
The NSIS installer tooling is downloaded by the launcher build (`bun run release:launcher`) itself. Run `bun install`
once in the repository.

**Production values (handover).** The committed files hold staging values for a local test
server. Every value below changes from staging to production once, before the first production
build. A release build (`bun run release:launcher`, no `--debug`) **refuses** the staging values: a
plain `http://` or loopback `base_url`/endpoint, the committed staging pack public key, and the
committed staging updater public key. Staging test builds use
`bun run tauri build --debug -- -p tauri-app`, which accepts them.

| File | Setting | Staging (committed) | Production | How to get the production value |
| --- | --- | --- | --- | --- |
| `src-tauri\distribution.json` | `base_url` | `http://127.0.0.1:8787` | `https://<your DNS name>` (no trailing path) | your DNS name (hosting-windows.md §2) |
| `src-tauri\distribution.json` | `channel` | `stable` | `stable` | unchanged |
| `src-tauri\distribution.json` | `pack_public_keys` | `["EM7VDzLV…Db0="]` (staging key) | `["<public key from keygen>"]`; during a key change `["<old>", "<new>"]` (1 to 4 keys) | `pz13p-publish keygen` prints it; it is also in `pack-signing.pub` (section 1) |
| `src-tauri\tauri.conf.json` | `plugins.updater.endpoints` | `["http://127.0.0.1:8787/launcher/latest.json"]` | `["https://<your DNS name>/launcher/latest.json"]` (must be `base_url` + `/launcher/latest.json`) | derived from `base_url` |
| `src-tauri\tauri.conf.json` | `plugins.updater.pubkey` | the staging minisign key `982DF172212A042F` | the production updater public key (base64 of the `.pub` file) | `bun x tauri signer generate -w <path>\updater.key` writes `updater.key` and `updater.key.pub`; paste the `.pub` content |
| environment at build time | `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | staging `updater.key` (developer's machine only) | the production `updater.key` and its password | the same `tauri signer generate` run |

The staging private keys never leave the developer's staging machine and are never committed.

Then:

1. Raise the version number in `package.json`, `src-tauri\Cargo.toml` and
   `src-tauri\tauri.conf.json` (the same number in all three, always higher than the last
   published one: launchers never install an older or equal version). The build rewrites
   `src-tauri\Cargo.lock` too: commit both lockfiles (`bun.lock`, `src-tauri\Cargo.lock`) and
   tag the release.
2. In PowerShell, put the updater private key in the environment and build (the key path is
   wherever you keep the updater key on the build machine; it does not have to be
   `C:\pz13p\keys`):

   ```powershell
   $env:TAURI_SIGNING_PRIVATE_KEY = Get-Content -Raw C:\keys\updater.key
   $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = '<the key password>'
   bun run release:launcher
   ```

   `release:launcher` is `tauri build -- -p tauri-app`: it builds only the launcher package.
   A plain `bun run tauri build` would also build every other workspace member, and the
   Distributor's release build refuses to build without its embedded frontend
   (`distributor/dist`), so it fails. Cross-building from Linux uses
   `bun run release:launcher:xwin` (`--runner cargo-xwin --target x86_64-pc-windows-msvc`;
   the installer then lands in `src-tauri/target/x86_64-pc-windows-msvc/release/bundle/nsis/`).
   Every launcher build needs these two variables, because each build also signs the installer
   for self-update. Without them the build fails at the signing step.
3. The signed installer is in `src-tauri\target\release\bundle\nsis\`. It is not
   Authenticode-signed, so Windows SmartScreen warns on the first manual install.
4. Work through `docs/qa/windows-smoke-checklist.md` before publishing it.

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
of the pack folder, out of the repository, out of chat and e-mail.

| | Key 1: pack-signing key | Key 2: launcher updater key |
| --- | --- | --- |
| File | `pack-signing.key` (from `pz13p-publish keygen`) | `updater.key` + its password (from `bun x tauri signer generate -w <path>`) |
| Signs | every modpack release (`channel\stable.json`) | every launcher installer (`.sig`) |
| Who holds it | the server owner (on the publishing server) | whoever builds the launcher |
| Public half lives in | `src-tauri\distribution.json` (`pack_public_keys`) | `src-tauri\tauri.conf.json` (`plugins.updater.pubkey`) |
| If it is **lost** | You cannot sign new modpack releases with it. Players keep playing the live release. Change to a new key with a launcher update (section 7a; it needs only the old **public** key), which works as long as key 2 is safe. No modpack release can be published until the switch. | Existing launchers can no longer update themselves. Every player has to download and run a new setup by hand. |
| If it **leaks** | Someone who can also change your site's files could publish a modpack players' launchers accept. Change the key (section 7a, leak variant) and tell the developer. | Someone who controls your site could push their own launcher to players. Tell the developer at once; a new updater key needs a manual reinstall by every player. |

Back up both keys **today**:

- Copy `C:\pz13p\keys\` (and the updater key and its password, if you build the launcher) to a
  USB stick kept somewhere else, or into a password manager.
- Do not keep the only copy on the server.

Also back up `C:\pz13p\publisher\publish.toml`, `C:\pz13p\caddy\Caddyfile`,
`C:\pz13p\caddy\data\` (Caddy's certificates and ACME account), your pack folder (the master
copy) and, if you can, the whole `C:\pz13p\site\` folder **including** `site\.publisher\` (the
publish history). The site can be rebuilt by publishing again, but a copy keeps players'
downloads small. Keep every published launcher build folder (installer + `.sig`) off the
server too.

### 7a. Changing the pack key (rotation)

The launcher accepts a release signed by **any** key in its `pack_public_keys` list (up to 4).
That makes a planned key change possible without any player being locked out:

1. Create the new key in a new folder, keeping the old one:
   `pz13p-publish.exe keygen --out C:\pz13p\keys\new --site C:\pz13p\site`.
2. The developer ships a launcher update whose `pack_public_keys` is `["<old>", "<new>"]`
   (section 6a), and you publish it (section 6b). Releases are still signed with the old key.
3. Wait until (nearly) all players have the new launcher (it updates itself on start; a week or
   two is usually enough). Players on an older launcher who come back later can still play;
   they get the next launcher update first, then the pack.
4. Switch publishing to the new key. In `publish.toml` set
   `signing_key = 'C:\pz13p\keys\new\pack-signing.key'` and
   `previous_public_key = 'C:\pz13p\keys\pack-signing.pub'` (the old public key), then publish.
   Without `previous_public_key` the publisher refuses to replace a channel the old key signed.
   The note "the live channel ... is signed by the previous pack key" confirms the switch.
5. Remove the `previous_public_key` line again, and `verify` with the new public key:
   `pz13p-publish.exe verify --site C:\pz13p\site --public-key C:\pz13p\keys\new\pack-signing.pub`.
6. With a later launcher update, drop the old key: `pack_public_keys` = `["<new>"]`. Then move
   the new key files to `C:\pz13p\keys\` (or update `publish.toml`) and back them up.

**Leak variant:** if the old key leaked, do steps 1, 2 and 4 to 6 without waiting in step 3,
and make the launcher update of step 2 list **only** the new key. Players on launchers that
still trust the old key are exposed until they update; there is no way around that.

### 7b. Disaster runbook

**The server's disk is lost (site gone).**

1. Set up the replacement server: [hosting-windows.md](hosting-windows.md) sections 1 to 5.
2. Restore `C:\pz13p\keys\`, `publish.toml`, the Caddyfile and `C:\pz13p\caddy\data\` from the
   backup, and your pack folder (master copy).
3. If you have a backup of `C:\pz13p\site\` (with `.publisher\`), restore it and run `verify`.
   Done.
4. Otherwise publish again: `pz13p-publish.exe publish --config publish.toml --force` (about
   19 minutes for the full pack). Players re-download only files that differ from what they
   have.
5. Publish the current launcher again from its kept build folder:
   `pz13p-publish.exe launcher --bundle <kept nsis folder> --site C:\pz13p\site --version <current> --base-url https://<host>`.
   Until you do, launchers just skip the update check (self-update is off, Play still works).
6. Run `verify`.

**Lost pack key (key 1), updater key safe.** Players keep playing the live release. Follow
section 7a: the launcher update with the new key still installs itself (it is signed with the
updater key), and step 4 needs only the old **public** key (`pack-signing.pub`; the developer
also has it in `distribution.json`). You cannot publish a modpack release until step 4, so do
not wait long in step 3. A launcher that has not updated yet refuses the new release until it
updates itself on its next start.

**Lost updater key (key 2).** Existing launchers cannot update themselves any more. Generate a
new updater key, build a launcher with the new `plugins.updater.pubkey`, publish it, and tell
every player to download and run the new setup by hand once.

**Both keys lost.** As above for both: a new launcher with the new pack key and the new updater
key, installed by hand by every player.

## 8. Quick reference

| Task | Command |
| --- | --- |
| Publish the modpack | open `pz13p-distributor.exe`: **Scan**, then **Publish** (or double-click `publish.bat`) |
| See what would be published | `pz13p-publish.exe publish --config publish.toml --dry-run` |
| Check the live release | `pz13p-publish.exe verify --site C:\pz13p\site --public-key C:\pz13p\keys\pack-signing.pub` |
| Free disk space | `pz13p-publish.exe prune --site C:\pz13p\site --keep 3` (try `--dry-run` first) |
| Publish a launcher version | `pz13p-publish.exe launcher --bundle <nsis folder> --site C:\pz13p\site --version <x.y.z> --base-url https://<host> --notes "<text>"` |
| Change the pack key | section 7a (`--previous-public-key` / `previous_public_key`) |
| Help for any command | `pz13p-publish.exe <command> --help` |

Exit codes of `pz13p-publish.exe`: `0` success, `1` error (an `error:` line says why), `2` the
new modpack release is live but its bookkeeping failed (publish again), `101` crash.
