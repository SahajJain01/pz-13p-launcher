# Hosting the pack on a Windows 10 server

This is the server owner's guide. The launcher downloads the modpack and its own updates from a
folder of plain files on your server. [Caddy](https://caddyserver.com) serves that folder over
HTTPS. There is no database and no server-side code. Publishing a new pack means double-clicking
`publish.bat`.

You need:

- the Windows 10 server, reachable from the internet on TCP ports **80** and **443**;
- a DNS name for it, for example `cdn.13thpandemic.net`;
- disk space: reserve **30 GB** for the site. The first release takes about 8 GB (7.2 GiB), and
  each later release adds roughly the compressed size of whatever changed (until you prune);
- from the launcher developer: `pz13p-publish.exe`, `publish.bat`, `publish.example.toml` and
  `Caddyfile.example` (the `publisher/` folder of the repository plus the built exe).

## 1. Folder layout

Use one folder for everything. This guide uses `C:\pz13p`:

```text
C:\pz13p\
  caddy\        caddy.exe, Caddyfile, access.log, data\ (certificates; back it up)
  site\         the web root Caddy serves (the publisher writes here)
    channel\stable.json         which release is live (signed)
    manifests\<release>.json.zst
    packs\<sha256>.pack         ~32 MiB pieces of the pack, never changed once written
    launcher\latest.json        launcher self-update
    launcher\<version>\...      launcher installers
    .publisher\                 publisher lock and history (not served)
  publisher\    pz13p-publish.exe, publish.bat, publish.toml
  keys\         pack-signing.key (secret; never inside site\ or pack\)
  pack\         your master copy of the modpack (what you publish)
```

`pack` (the folder you publish) is your own master copy of the modpack, for example
`C:\pz13p\pack`: the folder you uploaded to the Workshop, containing `mods\13thPandemic\...`.
Never use a folder Steam manages (`...\steamapps\workshop\content\108600\<item id>`). See
[publishing.md §0](publishing.md#0-your-pack-folder-the-master-copy).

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
   DNS name, `owner@example.com` to an e-mail address you read (Let's Encrypt sends certificate
   expiry and problem notices there) and, if you did not use `C:\pz13p`, the `root`, `storage`
   and `log` paths.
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

Certificates and Caddy's ACME account are stored in `C:\pz13p\caddy\data` (the `storage` line
in the Caddyfile), not in the profile of the account the service runs as. Without that line a
service running as LocalSystem keeps them in
`C:\Windows\System32\config\systemprofile\AppData\Roaming\Caddy`, which ordinary backups miss
and which is lost when the service account changes. Back up `C:\pz13p\caddy\data` with the keys.

If you add an AAAA (IPv6) record, the server must accept ports 80 and 443 on IPv6 too, or
certificate issuance and some players' downloads fail.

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

**Optional hardening.** Both options run Caddy as LocalSystem, which is more than it needs
(Windows has no privileged ports). To run it as its own low-privilege virtual account instead
(administrator command prompt, after creating the service with Option A):

```bat
sc.exe config caddy obj= "NT SERVICE\caddy"
icacls C:\pz13p\site /grant "NT SERVICE\caddy:(OI)(CI)RX"
icacls C:\pz13p\caddy /grant "NT SERVICE\caddy:(OI)(CI)M"
sc.exe stop caddy
sc.exe start caddy
```

Do not grant it access to `C:\pz13p\keys`.

## 6. Next: keys and publishing

The jobs you repeat are in [publishing.md](publishing.md), which assumes the layout above:

1. [Your pack folder](publishing.md#0-your-pack-folder-the-master-copy): what to publish and
   the order of a modpack update (master copy → publish → game server → players).
2. [Create the pack-signing key](publishing.md#1-one-time-the-pack-signing-key) once
   (`keygen --out C:\pz13p\keys --site C:\pz13p\site`) and send the public key to the
   developer.
3. [Configure `publish.toml`](publishing.md#2-one-time-publishtoml), then
   [publish](publishing.md#3-publish-a-modpack-release), [verify](publishing.md#4-check-a-release-with-verify),
   [prune](publishing.md#5-prune-old-releases) and
   [publish launcher updates](publishing.md#6-publish-a-launcher-update).
4. [Key custody, key changes and the disaster runbook](publishing.md#7-key-custody-and-backups).

**Where keys may live.** Everything inside `C:\pz13p\site` can be downloaded by anyone, and
everything inside the pack folder is sent to every player, so keys must be in neither. The tool
enforces this (the checks resolve the real path, so `..`, links/junctions and differences in
upper/lower case do not get around them):

- `keygen` refuses an `--out` folder inside a folder that looks like a site (one with
  `.publisher\`, `channel\stable.json`, or `packs\` and `manifests\`), and inside `--site`.
- `publish` refuses a `signing_key` inside the site or inside the pack folder.
- `publish` and `launcher` refuse to run while any key file (`*.key`, `*.pem`, `*.p12`,
  `*.pfx`) is anywhere in the site, and `publish` refuses a pack folder that contains one.

## 7. Publisher messages and fixes

Fix what the `error:` line says and run it again. Common messages:

- *path(s) cannot be published*: a file name Windows or the launcher cannot use (for example
  `NUL.txt`, a name ending in a dot or space, or a `:`). Rename or remove the listed files.
- *another pz13p-publish run is using this site*: a publish or prune is already running; wait.
- *does not verify with this signing key*: `publish.toml` points at a different key than the one
  that signed the live release. If you are changing the pack key on purpose, add the old public
  key as `previous_public_key` ([publishing.md §7a](publishing.md#7a-changing-the-pack-key-rotation)).
- *verifies neither with this signing key nor with --previous-public-key*: both keys are wrong
  for the live channel; check the paths.
- *changed while publishing*: a file was modified during the publish; wait for your changes to
  the pack folder to finish, then run again.
- *is inside the site folder* / *contains key files*: a key is in (or `signing_key` points into)
  the web root. Move it out (section 6); if it was `pack-signing.key`, treat the key as leaked.
- *is inside the pack folder* / *look like private keys*: a key is in (or `signing_key` points
  into) the pack folder. Move it out; if it was ever published, treat it as leaked.
- *release ... IS LIVE; post-publish bookkeeping failed* (exit code 2): players already get the
  new release, but re-reading the channel or saving `site\.publisher\history.json` failed (disk
  full, antivirus holding the file). Fix the cause and run `publish.bat` (or `prune`) again; it
  puts the release back in the history ("note: the live release was missing from the publish
  history ... added it back"), so a later prune still counts it.
- No `error:` line and a code such as 101 or a large negative number: the publisher crashed.
  Run `verify` to see which release is live, then publish again.

### If history.json is lost

When `history.json` is missing (for example the site was copied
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
`--accept-history` in a scheduled task. Keep `.publisher\` whenever you copy or move the site.

## 8. Backups and moving servers

What to back up and the full recovery sequence (disk lost, keys lost) are in
[publishing.md §7 and §7b](publishing.md#7b-disaster-runbook). In short: back up
`C:\pz13p\keys\` (most important), `publish.toml`, the Caddyfile, `C:\pz13p\caddy\data\`, the
pack folder and, if you can, `C:\pz13p\site\` **including** `site\.publisher\`.

To move servers, copy `C:\pz13p` to the new machine (copy `keys\` with a normal copy, see
[publishing.md §1](publishing.md#1-one-time-the-pack-signing-key)), repeat sections 3 to 5, point
the DNS record at the new address, and run `pz13p-publish.exe verify` once the copy is done.
Keep `keys\` outside `site\` on the new machine too.

The actual setup of the current server and a step-by-step move procedure with copy-paste
PowerShell commands are in [server-runbook.md](server-runbook.md).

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
