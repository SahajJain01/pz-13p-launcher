# Manual PZ Optimization launch-option helper

This separate, unbundled helper is a workaround for the published Workshop-based
launcher (v0.4.1). It prints the full Steam launch option for the player's own machine;
it does not edit Steam settings, install PZ Optimization, run the wrapper, or change the
launcher. It is **fully updated for the full launch option (2026-12-25)** — run the Windows
validation in "Required validation before distribution" before distributing it to players.

From a Windows PowerShell prompt in the directory containing the reviewed script:

```powershell
.\pzopt-launch-option.ps1
```

It reads the Steam registry path and registered libraries, locates app 108600 by its Steam
manifest and lists each Project Zomboid directory containing `pzopt-launch.cmd`. It also
locates the 13th Pandemic Workshop item (3487726294) and derives the modpack cachedir. For
each game folder × workshop item pair it prints one full line:

```
"C:\Windows\System32\conhost.exe" --headless "<game>\pzopt-launch.cmd" %command% -cachedir=<workshop>\mods\13thPandemic\Zomboid
```

where `<game>` is e.g. `C:\ProgramFiles\Steam\steamapps\common\ProjectZomboid` or
`D:\MyGame\Steam\steamapps\common\ProjectZomboid`, and `<workshop>` is the same library's
`steamapps\workshop\content\108600\3487726294` folder. Both paths are detected per machine,
not hard-coded. Pick the actual installation; a filename alone does **not** establish the
script's origin or integrity. The referenced upstream wrapper and installation guidance are
[here](https://github.com/xD3I/PZ_Optimization/blob/master/src/launch/pzopt-launch.cmd)
and [here](https://github.com/xD3I/PZ_Optimization/blob/master/docs/guide/install.md).
The helper does not install or authenticate that script. Validate it independently first.

The printed line belongs in Steam's Project Zomboid **Properties → General → Launch Options**.
Keep a copy of the existing options before editing, and merge them deliberately; do not blindly
overwrite another wrapper or add a second conflicting `-cachedir`. If the Workshop item is
missing (modpack not installed), only the wrapper prefix is printed with a warning — install
the modpack, then run the helper again. Existing user options and wrapper composition are not
inspected, merged or verified by this helper. Remove the wrapper option if the wrapper is
later uninstalled. UNC library paths are skipped. A drive-shaped path could still be a mapped
network drive or traverse a junction; it is not a provenance or locality guarantee.

## Required validation before distribution

- Run the helper and its fixture tests under supported Windows PowerShell, including Steam on
  a secondary library and a game path containing spaces. Test missing wrapper and multiple
  installations without changing a real pack.
- Using a harmless argument-recording fixture, verify Steam's `%command%` expansion,
  `conhost.exe --headless`, wrapper forwarding, agent on/off, and argument boundaries.
- Then perform an authorized Windows smoke check with the actual trusted PZ Optimization
  installation; confirm the launcher's original cachedir, server and port reach the game.
- Choose a trusted delivery location and review the exact script before sharing. This source
  file is not included in the launcher installer.
