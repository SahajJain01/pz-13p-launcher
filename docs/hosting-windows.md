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
launcher uses for partial downloads, are built in), never serves `.publisher\` or temp files,
marks packs and manifests as cacheable forever and the channel as always-revalidate, and only
gzips the small JSON files. Do **not** add `encode` for `/packs` or `/manifests`.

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

If it prints **PUBLISH FAILED**, nothing changed for players: the previous release stays live.
Fix what the message says and run it again. Common messages:

- *path(s) cannot be published*: a file name Windows or the launcher cannot use (for example
  `NUL.txt`, a name ending in a dot or space, or a `:`). Rename or remove the listed files.
- *another pz13p-publish run is using this site*: a publish or prune is already running; wait.
- *does not verify with this signing key*: `publish.toml` points at a different key than the one
  that signed the live release.
- *changed while publishing*: a file was modified during the publish; wait for the server's mod
  update to finish, then run again.

The first publish of the full pack takes a while (all ~10 GB are compressed at high zstd level);
later publishes only compress changed files.

Options (command prompt, `pz13p-publish.exe publish --help`): `--dry-run` reports what would be
published without writing anything; `--release <id>` sets the release name (default is the UTC
time, `YYYYMMDD-HHMMSS`); `--force` publishes even if nothing changed.

Check from outside: `https://cdn.13thpandemic.net/channel/stable.json` shows the new `release`.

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

## 10. Launcher updates

When the developer sends a new launcher build (a folder with `... _x64-setup.exe` and
`... _x64-setup.exe.sig`):

```bat
cd C:\pz13p\publisher
pz13p-publish.exe launcher --bundle C:\path\to\nsis --site C:\pz13p\site --version 0.5.0 --base-url https://cdn.13thpandemic.net --notes "What changed"
```

It copies the installer and signature to `site\launcher\<version>\` and replaces
`site\launcher\latest.json` last. Running launchers offer the update on their next start.

## 11. Backups and moving servers

Back up `C:\pz13p\keys\` (most important), `C:\pz13p\publisher\publish.toml` and
`C:\pz13p\caddy\Caddyfile`. The `site` folder can be rebuilt by publishing again, but copying it
keeps players' downloads incremental. To move servers, copy `C:\pz13p` to the new machine,
repeat steps 3–5 and point the DNS record at the new address.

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
