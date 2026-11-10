# Hosting the pack on a Windows 10 server

This is the server owner's guide. The launcher downloads the modpack and its own updates from a
folder of plain files on your server. [Caddy](https://caddyserver.com) serves that folder over
HTTPS. There is no database and no server-side code. Publishing a new pack means double-clicking
`publish.bat`.

You need:

- the Windows 10 server, reachable from the internet on TCP ports **80** and **443**;
- a DNS name for it, for example `cdn.13thpandemic.net`;
- disk space: about 10 GB for the first release, plus roughly the size of whatever changed for
  each later release (until you prune);
- from the launcher developer: `pz13p-publish.exe`, `publish.bat`, `publish.example.toml` and
  `Caddyfile.example` (the `publisher/` folder of the repository plus the built exe).

## 1. Folder layout

Use one folder for everything. This guide uses `C:\pz13p`:

```text
C:\pz13p\
  caddy\        caddy.exe, Caddyfile, access.log
  site\         the web root Caddy serves (the publisher writes here)
    channel\stable.json         which release is live (signed)
    manifests\<release>.json.zst
    packs\<sha256>.pack         ~32 MiB pieces of the pack, never changed once written
    launcher\latest.json        launcher self-update
    launcher\<version>\...      launcher installers
    .publisher\                 publisher lock and history (not served)
  publisher\    pz13p-publish.exe, publish.bat, publish.toml
  keys\         pack-signing.key (secret; never inside site\)
```

`pack` (the folder you publish) is wherever the game server's copy of the modpack lives, for
example the server's Steam Workshop folder
`...\steamapps\workshop\content\108600\<item id>`. The publisher also accepts a folder that
contains `mods\13thPandemic`, or the `13thPandemic` folder itself, and prints which one it found.

## 2. DNS

At your DNS provider, create an **A record** for the name (for example `cdn`) pointing at the
server's public IPv4 address. If the server has a public IPv6 address you can add an AAAA record
too. If you use Cloudflare, set the record to **DNS only** (grey cloud) so Caddy can obtain its
certificate and players download straight from your server.

If the server is behind a home/office router, forward TCP 80 and 443 from the router to the
server.

## 3. Firewall

In an **administrator** PowerShell:

```powershell
New-NetFirewallRule -DisplayName "Caddy HTTP"  -Direction Inbound -Protocol TCP -LocalPort 80  -Action Allow
New-NetFirewallRule -DisplayName "Caddy HTTPS" -Direction Inbound -Protocol TCP -LocalPort 443 -Action Allow
```

Port 80 is needed for certificate issuance and the HTTP-to-HTTPS redirect; the launcher itself
only uses HTTPS.

## 4. Install Caddy

1. Download Caddy for **Windows amd64** from <https://caddyserver.com/download> (standard
   build, no plugins needed).
2. Rename the file to `caddy.exe` and put it in `C:\pz13p\caddy\`.
3. Copy `Caddyfile.example` to `C:\pz13p\caddy\Caddyfile`. Change `cdn.13thpandemic.net` to your
   DNS name and, if you did not use `C:\pz13p`, the `root` and `log` paths.
4. Test it in a command prompt:

   ```bat
   cd C:\pz13p\caddy
   caddy.exe validate --config Caddyfile
   caddy.exe run --config Caddyfile
   ```

   Open `https://cdn.13thpandemic.net/` in a browser from another network (a phone on mobile
   data works). A 404 page with a valid padlock means Caddy and the certificate work (the site
   folder is still empty). Stop it with Ctrl+C.

What the Caddyfile does: serves `C:\pz13p\site` as static files (Range requests, which the
launcher uses for partial downloads, are built in), answers 404 for anything whose name starts
with a dot (`.publisher\`, temp files, any other dot-folder) and for key files (`*.key`,
`*.pem`, `*.p12`, `*.pfx`), sends packs and manifests as `application/octet-stream` and the JSON
files as `application/json`, marks packs and manifests as cacheable forever and the channel as
always-revalidate, and only gzips the small JSON files. Do **not** add `encode` for `/packs` or
`/manifests`.

The service in the next step runs as the LocalSystem account, which has its own certificate
storage, so Caddy obtains the certificate once more the first time the service starts. That is
expected.

## 5. Run Caddy as a Windows service

Caddy should start with Windows and keep running when you log off. Pick one:

**Option A: built-in Windows service** (administrator command prompt):

```bat
sc.exe create caddy start= auto binPath= "C:\pz13p\caddy\caddy.exe run --config C:\pz13p\caddy\Caddyfile"
sc.exe failure caddy reset= 86400 actions= restart/5000/restart/5000/restart/5000
sc.exe start caddy
```

(The space after each `=` is required by `sc.exe`.) Stop/start later with `sc.exe stop caddy` /
`sc.exe start caddy`; after editing the Caddyfile, restart the service. Remove it with
`sc.exe delete caddy`.

**Option B: NSSM** (<https://nssm.cc>), if you prefer a GUI and log capture:

```bat
nssm install caddy C:\pz13p\caddy\caddy.exe run --config C:\pz13p\caddy\Caddyfile
nssm set caddy AppDirectory C:\pz13p\caddy
nssm start caddy
```

Either way, check `services.msc` shows **caddy** as Running with startup type Automatic.

## 6. One-time: create the signing key

The launcher only accepts a pack signed with your private key. In a command prompt:

```bat
cd C:\pz13p\publisher
pz13p-publish.exe keygen --out C:\pz13p\keys
```

It writes `C:\pz13p\keys\pack-signing.key` (secret) and `pack-signing.pub`, and prints the
**public key**. Send the public key (not the `.key` file) to the launcher developer; it is built
into the launcher. `keygen` refuses to overwrite an existing key.

**Where the key may live.** Everything inside `C:\pz13p\site` can be downloaded by anyone, so
the key must never be inside it. The tool enforces this:

- `keygen` refuses an `--out` folder inside a folder that looks like a site (one with
  `.publisher\`, `channel\stable.json`, or `packs\` and `manifests\`). Add
  `--site C:\pz13p\site` to have it check against your site even before the first publish.
- `publish` refuses a `signing_key` inside the site. The check resolves the real path, so
  `..`, links/junctions and differences in upper/lower case do not get around it.
- `publish` and `launcher` refuse to run while any key file (`*.key`, `*.pem`, `*.p12`,
  `*.pfx`) is anywhere in the site. If that happens, move the file out; if it was
  `pack-signing.key`, treat the key as leaked (see below).

On Windows the tool tries to restrict `pack-signing.key` to your user account (`icacls`). This is
best effort: if it prints a warning, right-click the file → Properties → Security and make sure
only your account (and Administrators) can read it.

**Back up the key now**: copy `pack-signing.key` to a USB stick or a password manager and keep
it somewhere other than this server. If you lose it, you cannot publish packs the existing
launchers accept; the developer has to ship a launcher update with a new public key and every
player has to install it. If it leaks, tell the developer so the key can be replaced.

## 7. Configure publishing

1. Put `pz13p-publish.exe`, `publish.bat` and `publish.example.toml` in `C:\pz13p\publisher\`.
2. Copy `publish.example.toml` to `publish.toml` in the same folder and set:
   - `pack`: the game server's copy of the modpack (see the layout section);
   - `site`: `C:\pz13p\site`;
   - `signing_key`: `C:\pz13p\keys\pack-signing.key`.
   Leave `seed_globs` as it is unless the developer says otherwise. Files matching it
   (`options.ini`, `Zomboid\Lua\...`) are only installed when a player does not have them yet, so
   player settings survive updates.

## 8. Publish a pack update

After you update the game server's mods:

1. Double-click `C:\pz13p\publisher\publish.bat`.
2. It reads the live release, scans and hashes the pack (a progress line every couple of
   seconds), compresses only what changed, writes new packs and the manifest, and switches
   `channel\stable.json` to the new release **last**. Players see the new release only after
   that final switch, and never a half-written one.
3. At the end it prints the release id, how many files were added/changed/removed and how much
   new data was written. If nothing changed it says so and publishes nothing.

`publish.bat` checks the program's exit code exactly and shows one of three endings:

- **Publish finished** (code 0): done.
- **THE NEW RELEASE IS LIVE, but the publisher could not finish its bookkeeping** (code 2): the
  error line says `release <id> IS LIVE; post-publish bookkeeping failed`. Players already get
  the new release, but the last step (re-reading the channel or saving
  `site\.publisher\history.json`) failed, for example because the disk is full or antivirus
  locked the file. Fix the cause and run `publish.bat` (or `prune`) again; it puts the release
  back in the history ("note: the live release was missing from the publish history ... added it
  back"), so a later prune still counts it.
- **PUBLISH FAILED - exit code N** (any other code). If an `error:` line is shown above it, nothing
  changed for players; the previous release stays live. If there is no `error:` line, the
  publisher crashed (for example code 101, or a large negative Windows crash code): run `verify`
  (below) to see which release is live, then publish again.

Fix what the message says and run it again. Common messages:

- *path(s) cannot be published*: a file name Windows or the launcher cannot use (for example
  `NUL.txt`, a name ending in a dot or space, or a `:`). Rename or remove the listed files.
- *another pz13p-publish run is using this site*: a publish or prune is already running; wait.
- *does not verify with this signing key*: `publish.toml` points at a different key than the one
  that signed the live release.
- *changed while publishing*: a file was modified during the publish; wait for the server's mod
  update to finish, then run again.
- *is inside the site folder* / *contains key files*: a key is in (or `signing_key` points into)
  the web root. Move it out (see section 6).

The first publish of the full pack takes a while (all ~10 GB are compressed at high zstd level);
later publishes only compress changed files.

Options (command prompt, `pz13p-publish.exe publish --help`): `--dry-run` reports what would be
published without writing anything; `--release <id>` sets the release name (default is the UTC
time, `YYYYMMDD-HHMMSS`; use lower case only: an id with upper-case letters is refused, and
ids are compared ignoring case like Windows file names, so an id that was already published, or
whose `manifests\<id>.json.zst` already exists, in any mix of case, is refused, because a
manifest is never replaced); `--force` publishes even if nothing changed.

Check from outside: `https://cdn.13thpandemic.net/channel/stable.json` shows the new `release`.

Check the whole release end to end (after the first publish, after restoring a backup and after
moving servers):

```bat
cd C:\pz13p\publisher
pz13p-publish.exe verify --site C:\pz13p\site --public-key C:\pz13p\keys\pack-signing.pub
```

`verify` does what a launcher does: it checks the channel signature with the public key, the
manifest hash, every pack's size and SHA-256, and unpacks every file against its hash. It prints
`Release ... verified` or names the damaged file. It only reads.

When a publish writes a new release, it first re-checks the SHA-256 of every live pack the new
release reuses (this adds a read of those packs to that publish). A damaged pack is never
reused: its files are stored again. `--dry-run` and a run that finds no changes check existing
packs by size only and read none of them, so they stay fast; a pack damaged without a size
change (bit rot) is caught by `verify`, and `publish --force` then repairs the site.

## 9. Prune old releases

Old packs stay on disk so players still updating from an older release keep working. Every month
or so, free space with:

```bat
cd C:\pz13p\publisher
pz13p-publish.exe prune --site C:\pz13p\site --keep 3 --dry-run
pz13p-publish.exe prune --site C:\pz13p\site --keep 3
```

`--dry-run` lists what would be deleted. `prune` keeps the newest N releases (always including
the live one) and every pack they use, and deletes older manifests, unused packs and leftover
temp files. Do not prune right after publishing with `--keep 1`; keep at least 2 so players in
the middle of an update can finish.

Only releases that actually went live count toward N (they are listed in
`site\.publisher\history.json`). A manifest left behind by a publish that failed before its
final switch was never seen by players; prune reports it as "never published" and deletes it
without counting it. If the live release is missing from `history.json` (a publish was
interrupted right after its final switch), publish and prune add it back first, so it is never
mistaken for a "never published" manifest.

**If `history.json` is lost.** When `history.json` is missing (for example the site was copied
without the `.publisher` folder), unreadable, or lists no release at all while manifests exist,
the publisher cannot tell older real releases from leftovers of failed publishes, and it never
guesses from file dates. This holds whether or not `channel\stable.json` still exists. Publish
and prune apply the same rule: they record only the live release (if any), mark the history
incomplete (`"incomplete": true` in `history.json`) and print `warning: release history was
missing` (or `... was unreadable` / `... was empty`; an unreadable file is first saved as
`.publisher\history.unreadable-<time>.json`). While the
history is incomplete, prune deletes **no** release or pack, only leftover temp files. Every
publish and prune run prints the same list: the releases in the history and the manifests that
are not in it. Prune prints:

```text
warning: the publish history is incomplete (release history was missing); no release or pack was deleted.
  Releases in the history: 20261110-090000.
  Manifests not in the history (kept): 20261020-090000, 20261101-090000. They may be real older releases or leftovers of failed publishes; the publisher cannot tell them apart.
```

Publish prints `warning: the publish history is incomplete (...)` followed by the same two
lines.

To resolve it, best restore `site\.publisher\history.json` from a backup. Otherwise, wait until
players have moved to a release in the history (normally one or two publishes later), check the
list printed by an earlier publish or prune, and run:

```bat
pz13p-publish.exe prune --site C:\pz13p\site --keep 3 --accept-history --dry-run
pz13p-publish.exe prune --site C:\pz13p\site --keep 3 --accept-history
```

`--accept-history` clears the incomplete mark and treats only the releases listed in the history
as real: every manifest not in it is deleted as "never published", together with the packs only
it used. It only takes effect once an earlier run (a publish, or a prune without `--dry-run`)
has saved the incomplete mark, so you have seen the list first. Given in the same run that
finds the history incomplete, it is ignored: prune prints the list, saves the mark, deletes
nothing (not even temp files) and asks you to check the list and run it again. Do not put
`--accept-history` in a scheduled task. Keep `.publisher\` whenever you copy or move the site
(section 11).

If Caddy is in the middle of sending a pack, Windows may not let prune delete it. Prune then
prints `warning: could not delete ...`, carries on with everything else, and exits with an
error that says how many files were left. Run it again later; the next run removes them.

## 10. Launcher updates

When the developer sends a new launcher build (a folder with `... _x64-setup.exe` and
`... _x64-setup.exe.sig`):

```bat
cd C:\pz13p\publisher
pz13p-publish.exe launcher --bundle C:\path\to\nsis --site C:\pz13p\site --version 0.5.0 --base-url https://cdn.13thpandemic.net --notes "What changed"
```

It copies the installer and signature to `site\launcher\<version>\` and replaces
`site\launcher\latest.json` last. Running launchers offer the update on their next start.

- `--version` must be a version such as `0.5.0` or `0.5.0-beta.1`, and the installer's file
  name must contain it (`..._0.5.0_x64-setup.exe`, which is how Tauri names it). A mismatch is
  refused, because it would make every launcher install the same build over and over.
- A version that was already published is never replaced silently: installers are cached as
  "never changes". Running the same command again with the same files is fine; a different
  build under the same version is refused. Give the new build a new version number (preferred),
  or add `--force` if you really must replace it.

## 11. Backups and moving servers

Back up `C:\pz13p\keys\` (most important), `C:\pz13p\publisher\publish.toml` and
`C:\pz13p\caddy\Caddyfile`. The `site` folder can be rebuilt by publishing again, but copying it
keeps players' downloads incremental; copy it whole, including the `site\.publisher\`
folder (the publish history, see section 9). To move servers, copy `C:\pz13p` to the new machine,
repeat steps 3–5 and point the DNS record at the new address. Keep `keys\` outside `site\` on
the new machine too, and run `pz13p-publish.exe verify` (section 8) once the copy is done.

## Building the publisher (developer)

From the repository on Linux (needs `cargo-xwin` and llvm-21, as for the launcher's Windows
check):

```bash
PATH=/usr/lib/llvm-21/bin:$PATH cargo xwin build --release \
  --manifest-path src-tauri/Cargo.toml -p pz13p-publish --target x86_64-pc-windows-msvc
# -> src-tauri/target/x86_64-pc-windows-msvc/release/pz13p-publish.exe
```

or natively on Windows: `cargo build --release --manifest-path src-tauri\Cargo.toml -p
pz13p-publish`. Ship the exe with the files in `publisher/`.
