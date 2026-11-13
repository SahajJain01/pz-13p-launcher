# Server runbook: the 13th Pandemic pack host

This page records **how the pack host is actually set up** and **how to move it to another PC**.
The general guides explain the why:

- [hosting-windows.md](hosting-windows.md): one-time setup (folders, Caddy, firewall, service).
- [publishing.md](publishing.md): publishing, keys, key changes, disaster recovery.

All PowerShell blocks are for an **administrator PowerShell** (Start, type `powershell`,
right-click **Windows PowerShell**, **Run as administrator**), logged in as the owner account.
Paste a whole block at once. Nothing on this page is a password or a private key; never paste
those into chat or e-mail.

## 1. What runs where

Current server: PC **ZOMPC**, Windows 10 Pro 22H2, owner account **ZOMBOY**, LAN IP
**192.168.1.69**, behind the ZTE router at **192.168.1.1**.

| Part | What it is | Where |
| --- | --- | --- |
| Address | `13thpandemic.mywire.org`, a free Dynu dynamic DNS name (owner's dynu.com account). Points at the home internet's public IPv4 (dynamic, currently 171.239.135.145). Players' game also connects to it (port 16261). | dynu.com |
| Router | Port forwards TCP **80** and TCP **443** to the server's LAN IP, plus the game server's UDP ports. Remote (WAN) admin **off**. | 192.168.1.1 |
| Web server | Caddy 2.11.9, Windows service `caddy` (automatic start, restarts on failure, runs as `NT SERVICE\caddy`). Gets and renews the HTTPS certificate (Let's Encrypt) by itself. | `C:\pz13p\caddy\` (`caddy.exe`, `Caddyfile`, `data\` = certificates, `access.log`) |
| Firewall | Rules **Caddy HTTP** and **Caddy HTTPS** (TCP 80/443 inbound). IIS was removed (it held port 80). | Windows Defender Firewall |
| Website | What players download: `channel\`, `manifests\`, `packs\`, `launcher\`, `index.html`, `.publisher\` (publish history and lock, never served). | `C:\pz13p\site\` |
| Publisher | `13th Pandemic Distributor.exe` (the Distributor app; the docs call it `pz13p-distributor.exe`), `pz13p-publish.exe`, `publish.bat`, `publish.toml`, `publish.example.toml` | `C:\pz13p\publisher\` |
| Signing key | `pack-signing.key` (secret) and `pack-signing.pub`. Only ZOMBOY, hermes and SYSTEM can read the folder. | `C:\pz13p\keys\` |
| Master pack | The modpack exactly as players get it. **Source of truth.** | `C:\pz13p\pack\mods\13thPandemic\` |
| Logs | Spare log folder | `C:\pz13p\logs\` |
| Shortcuts | Desktop: **13th Pandemic Distributor** and **Modpack master folder** | ZOMBOY's desktop |
| Remote help (optional) | Tailscale (machine shared with the developer) and a local admin `hermes` for WinRM, firewall rule **WinRM over Tailscale** (only 100.64.0.0/10). | see section 7 |

## 2. Daily use: updating the modpack

1. Change the mods in the master folder (desktop shortcut **Modpack master folder**). Finish all
   copying first.
2. Open **13th Pandemic Distributor** and press **Scan**. Check the added / changed / removed
   lists are what you expect.
3. Press **Publish** and wait for **Release ... is live**. If it says **LIVE BUT INCOMPLETE** or
   **Publish failed**, see [publishing.md, "Publishing with the Distributor app"](publishing.md#publishing-with-the-distributor-app).
4. Put the same mods on the game server and restart it.
5. Tell players to open the launcher and click **Update**.

About once a month: **Clean up old releases** in the Distributor (keep 3; **Preview** first).

## 3. Backups

| What | Why | How often |
| --- | --- | --- |
| `C:\pz13p\keys\pack-signing.key` (+ `.pub`) | **Most important.** Without it no new modpack release can be published until the developer ships a new launcher ([publishing.md §7](publishing.md#7-key-custody-and-backups)). | Once now, on **two** offline copies (a USB stick kept away from the PC, and a password manager). It never changes. |
| `C:\pz13p\pack\` | The master copy. Everything else can be rebuilt from it. | After every modpack change |
| `C:\pz13p\site\` **including** `site\.publisher\` | Saves players re-downloading and keeps the publish history. | After every publish |
| `C:\pz13p\caddy\` (`Caddyfile`, `data\`) | Certificates and settings; avoids re-issuing the certificate. | Monthly |
| `C:\pz13p\publisher\publish.toml` | Your publisher settings. | When it changes |

Simplest: copy the whole `C:\pz13p` folder to an external drive (formatted NTFS or exFAT, at
least 40 GB free). Plug it in, check its drive letter in Explorer (here `E:`), and run, as
ZOMBOY in an administrator PowerShell, **not while publishing**:

```powershell
$dest = 'E:\pz13p-backup'
robocopy C:\pz13p $dest /MIR /COPY:DAT /R:1 /W:1 /XF access*.log /NP /LOG:C:\pz13p\logs\backup.log
"robocopy exit code: $LASTEXITCODE (0 to 7 = OK, 8 or more = some files failed, see C:\pz13p\logs\backup.log)"
```

`/MIR` makes `E:\pz13p-backup` an exact copy: files you deleted on the PC are deleted from the
backup too. Use this folder only for this backup. `/COPY:DAT` copies data, attributes and times
but not permissions, so **the key on the drive is readable by anyone who has the drive**: keep
the drive somewhere safe.

## 4. Moving to a new PC

Do the steps in order. Players see the site down only between steps 2 and 7. Nothing changes
for players as long as the address stays `13thpandemic.mywire.org`.

**Step 1. Prepare the new PC.**

- Windows 10 or 11, 64-bit, all updates installed, logged in as the owner account (an
  administrator).
- Free space on `C:`: at least **30 GB plus the size of the master pack** (about 11 GB today),
  so about 45 GB.
- WebView2 (needed by the Distributor; built into Windows 11 and up-to-date Windows 10). Check:

  ```powershell
  Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -ErrorAction SilentlyContinue | Select-Object pv
  ```

  A version number means it is there. Nothing printed: install the "Evergreen Bootstrapper"
  from <https://developer.microsoft.com/microsoft-edge/webview2/>.
- Ports 80 and 443 must be free (IIS or another web server would block Caddy):

  ```powershell
  Get-NetTCPConnection -LocalPort 80,443 -State Listen -ErrorAction SilentlyContinue
  ```

  Nothing printed is good. If something is listed and it is IIS, remove it and reboot:
  `Disable-WindowsOptionalFeature -Online -FeatureName IIS-WebServerRole`.
- Give the new PC a fixed LAN IP: in the router, reserve an address for it (DHCP reservation /
  static lease). Find its current address with:

  ```powershell
  Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -notlike '127.*' } | Select-Object IPAddress, InterfaceAlias
  ```

**Step 2. Stop Caddy on the old PC** (so it does not start again later):

```powershell
Stop-Service caddy
sc.exe config caddy start= disabled
```

Do not publish from the old PC after this.

**Step 3. Copy `C:\pz13p` to the external drive** (on the old PC, as ZOMBOY, so the key can
be read):

```powershell
robocopy C:\pz13p E:\pz13p-move /E /COPY:DAT /R:1 /W:1 /NP /LOG:E:\pz13p-move.log
"robocopy exit code: $LASTEXITCODE (0 to 7 = OK, 8 or more = failed, see E:\pz13p-move.log)"
Test-Path E:\pz13p-move\keys\pack-signing.key
```

The last line must print `True`. If it says `False`, the key was not readable: check you are
logged in as ZOMBOY.

**Step 4. Copy it onto the new PC and lock the key folder** (new PC, drive letter may differ):

```powershell
robocopy E:\pz13p-move C:\pz13p /E /COPY:DAT /R:1 /W:1 /NP /LOG:E:\pz13p-restore.log
"robocopy exit code: $LASTEXITCODE (0 to 7 = OK)"
icacls C:\pz13p\keys /inheritance:r /grant:r "$($env:USERNAME):(OI)(CI)F" "SYSTEM:(OI)(CI)F"
icacls C:\pz13p\keys\pack-signing.key
```

The last line should list only your account and `NT AUTHORITY\SYSTEM`. Afterwards delete
`E:\pz13p-move` or keep the drive locked away (it holds the key unprotected).

**Step 5. Recreate the Caddy service and the firewall rules** (new PC):

```powershell
sc.exe create caddy start= auto binPath= "C:\pz13p\caddy\caddy.exe run --config C:\pz13p\caddy\Caddyfile"
sc.exe failure caddy reset= 86400 actions= restart/5000/restart/5000/restart/5000
sc.exe config caddy obj= "NT SERVICE\caddy"
icacls C:\pz13p\site /grant "NT SERVICE\caddy:(OI)(CI)RX"
icacls C:\pz13p\caddy /grant "NT SERVICE\caddy:(OI)(CI)M"
New-NetFirewallRule -DisplayName "Caddy HTTP"  -Direction Inbound -Protocol TCP -LocalPort 80  -Action Allow
New-NetFirewallRule -DisplayName "Caddy HTTPS" -Direction Inbound -Protocol TCP -LocalPort 443 -Action Allow
& C:\pz13p\caddy\caddy.exe validate --config C:\pz13p\caddy\Caddyfile
```

The last line must end with `Valid configuration`. Do **not** give `NT SERVICE\caddy` access to
`C:\pz13p\keys`. (Background: [hosting-windows.md §3 to §5](hosting-windows.md#5-run-caddy-as-a-windows-service).)

**Step 6. Router.** Open <http://192.168.1.1> (from inside the house only). In the port
forwarding page, change every forward that points at the old IP (192.168.1.69) to the new PC's
LAN IP: TCP 80, TCP 443, and the game server's UDP ports if the game server moves too. Leave
remote/WAN administration **off**.

**Step 7. Address (Dynu).** If the new PC uses the same internet line, the public IP does not
change and there is nothing to do. Otherwise, or to be sure, compare:

```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
"Public IP: " + (Invoke-RestMethod https://api.ipify.org)
Resolve-DnsName 13thpandemic.mywire.org -Type A | Select-Object Name, IPAddress
```

Both must show the same IPv4 address. If not, update it at dynu.com. Whatever keeps Dynu
updated today must keep running: if it is the **Dynu IP Update Client** on the old PC, install
it on the new PC (and remove it from the old one); if it is the router's DDNS page, nothing to
do. In the Dynu domain settings keep **IPv6 off** (no AAAA record): the server cannot answer on
IPv6, and an AAAA record breaks the certificate and some players' downloads.

**Step 8. Start Caddy and check from outside:**

```powershell
Start-Service caddy
Get-Service caddy
```

It must say `Running`. Then, on a **phone using mobile data** (Wi-Fi off), open
<https://13thpandemic.mywire.org/channel/stable.json>. It must show text with `"release"` and a
padlock, no certificate warning. (Testing from a PC in the house may fail even when everything
works, because many routers do not loop back to their own public address.)

**Step 9. Check the site with the Distributor.** Open
`C:\pz13p\publisher\13th Pandemic Distributor.exe`, check the three paths under Settings say
**OK**, and press **Verify live release**. It must end with `Release ... verified`.

**Step 10. Desktop shortcuts** (normal or admin PowerShell, as the owner account):

```powershell
$shell = New-Object -ComObject WScript.Shell
$desktop = [Environment]::GetFolderPath('Desktop')
$s = $shell.CreateShortcut("$desktop\13th Pandemic Distributor.lnk")
$s.TargetPath = 'C:\pz13p\publisher\13th Pandemic Distributor.exe'
$s.WorkingDirectory = 'C:\pz13p\publisher'
$s.Save()
$s = $shell.CreateShortcut("$desktop\Modpack master folder.lnk")
$s.TargetPath = 'C:\pz13p\pack\mods\13thPandemic'
$s.Save()
```

**Step 11. Game server.** Move it following its own setup, forward its UDP ports to the new LAN
IP (step 6) and make sure it uses the same mods as the master folder. Players keep connecting to
`13thpandemic.mywire.org` port 16261; the launcher passes that address to the game.

**Step 12. Clean up the old PC** once the new one has worked for a few days and you have a fresh
backup from the new PC (section 3): remove the service (`sc.exe delete caddy`), and wipe `C:\pz13p` (it contains the key).

## 5. If the address (domain) ever changes

The address `13thpandemic.mywire.org` is **built into the launcher** (where it downloads the
pack and its own updates, and the server players connect to). A new address therefore needs a
new launcher build from the developer. In order:

1. Get the new name working on this server (Dynu or another DNS provider), add it to the
   `Caddyfile` next to the old one, restart Caddy, check it on a phone.
2. The developer builds a launcher with the new address and you publish it **on the old
   address** ([publishing.md §6b](publishing.md#6b-put-it-on-the-site)). Running launchers
   update themselves from the old address.
3. Keep the old address working for some weeks so late players still get the update. Players
   on a launcher older than the update must reinstall by hand once the old address is gone.

## 6. Troubleshooting

**The site cannot be reached** (launcher says it cannot check for updates; phone test fails).
Check in this order:

1. Is Caddy running? `Get-Service caddy`. If `Stopped`: `Start-Service caddy`. If it stops
   again, run it by hand to see the error, then press Ctrl+C and start the service again:

   ```powershell
   Stop-Service caddy -ErrorAction SilentlyContinue
   & C:\pz13p\caddy\caddy.exe run --config C:\pz13p\caddy\Caddyfile
   ```

2. Is it listening? `Get-NetTCPConnection -LocalPort 80,443 -State Listen` must list both ports.
   If another program holds them, stop that program (IIS: see step 1 of section 4).
3. Did the PC's LAN IP change (after a router reset)? Compare `Get-NetIPAddress` with the
   router's port forwards (section 4, steps 1 and 6).
4. Did the public IP change and Dynu not follow? Section 4, step 7.
5. Are the firewall rules there? `Get-NetFirewallRule -DisplayName "Caddy*" | Select-Object DisplayName, Enabled`.

**Certificate warning in the browser.** Usually Caddy could not renew the certificate: port 80
not forwarded, Dynu pointing at the wrong IP, or an AAAA (IPv6) record at Dynu. Fix those, then
`Restart-Service caddy` and wait a few minutes. Also check the PC's clock is correct. Never
delete `C:\pz13p\caddy\data` to "fix" it; Let's Encrypt limits how often a new certificate can
be issued.

**Distributor errors.** The window says what is wrong. The meanings and fixes are in
[publishing.md, "Publishing with the Distributor app"](publishing.md#publishing-with-the-distributor-app)
and [hosting-windows.md §7](hosting-windows.md#7-publisher-messages-and-fixes). A failed publish
never breaks what players have: the previous release stays live.

**Disk full.** Check free space with `Get-PSDrive C`. Run **Clean up old releases** in the
Distributor (keep 3), and delete old files in `C:\pz13p\logs\`. A full disk during a publish
can end in **LIVE BUT INCOMPLETE**: free space, then press **Publish** again.

## 7. Security notes

- **The signing key is the crown jewel.** Anyone who can log in to this PC as an administrator
  (including other technicians with remote access) can take ownership of `C:\pz13p\keys` and copy
  the key. Keep the offline backup (section 3), remove administrator accounts you no longer
  need (`Get-LocalGroupMember Administrators` lists them), and tell the developer at once if you
  think the key leaked ([publishing.md §7a, leak variant](publishing.md#7a-changing-the-pack-key-rotation)).
- **Router admin stays off the internet** (remote/WAN management disabled), and change the
  router's default admin password.
- Never put a key file in `C:\pz13p\site\` or the master pack folder; the publisher refuses to
  run if you do.
- **Remote help for the developer (optional).** Today the developer can reach this PC through
  Tailscale (the machine is shared to jainsahaj@gmail.com) with the local admin account
  `hermes` over WinRM. On a new PC this is not needed; ask the developer to set it up again if
  you want remote help. To remove it from a PC:

  ```powershell
  Remove-NetFirewallRule -DisplayName "WinRM over Tailscale"
  Remove-LocalUser -Name hermes
  ```

  then uninstall Tailscale (Settings, Apps) and remove the machine at
  <https://login.tailscale.com/admin/machines>.
