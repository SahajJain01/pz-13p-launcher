$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/pzopt-launch-option.ps1"

function Assert-Equal($actual, $expected) {
    if ($actual -cne $expected) { throw "Expected [$expected], got [$actual]" }
}
function Assert-Throws([scriptblock] $action) {
    $threw = $false
    try { & $action | Out-Null } catch { $threw = $true }
    if (-not $threw) { throw 'Expected an error' }
}

# Steam stores Windows paths escaped in libraryfolders.vdf.
$vdf = @'
"libraryfolders"
{
  "0" { "path" "C:\\Program Files (x86)\\Steam" }
  "1" { "path" "D:\\Games Library" }
}
'@
$libs = @(Get-SteamLibraryPathsFromVdf $vdf)
Assert-Equal $libs.Count 2
Assert-Equal $libs[0] 'C:\Program Files (x86)\Steam'
Assert-Equal $libs[1] 'D:\Games Library'

# The wrapper belongs in Steam's launch-options box, not in steam.exe -applaunch.
$option = New-PzoptOption 'D:\Games Library\steamapps\common\ProjectZomboid' 'C:\Windows'
Assert-Equal $option '"C:\Windows\System32\conhost.exe" --headless "D:\Games Library\steamapps\common\ProjectZomboid\pzopt-launch.cmd" %command%'
if ($option -match '-cachedir=') { throw 'Must not override the launcher cachedir' }
Assert-Throws { New-PzoptOption 'D:\bad"path' 'C:\Windows' }
Assert-Throws { New-PzoptOption 'relative\game' 'C:\Windows' }
Assert-Throws { New-PzoptOption 'D:\Game%TEMP%\ProjectZomboid' 'C:\Windows' }
if (Test-SteamDrivePath '\\example.invalid\share') { throw 'UNC paths must be refused before filesystem access' }
if (Test-SteamDrivePath 'C:\Games\..\Other') { throw 'dot components must be refused' }
if (-not (Test-SteamDrivePath 'D:/Games Library')) { throw 'valid drive-shaped paths must be accepted' }
Assert-Throws { Find-PzoptGameFolders '\\example.invalid\share' -RequireDrivePath }
Assert-Equal (New-PzoptOption 'D:/Games/ProjectZomboid' 'C:/Windows') '"C:\Windows\System32\conhost.exe" --headless "D:\Games\ProjectZomboid\pzopt-launch.cmd" %command%'

# Full option: wrapper + %command% + detected -cachedir (per-machine SteamDirectory paths).
$full = New-PzoptFullOption 'D:\Games Library\steamapps\common\ProjectZomboid' 'C:\Windows' 'D:\Games Library\steamapps\workshop\content\108600\3487726294\mods\13thPandemic\Zomboid'
Assert-Equal $full '"C:\Windows\System32\conhost.exe" --headless "D:\Games Library\steamapps\common\ProjectZomboid\pzopt-launch.cmd" %command% -cachedir=D:\Games Library\steamapps\workshop\content\108600\3487726294\mods\13thPandemic\Zomboid'
$full2 = New-PzoptFullOption 'C:\ProgramFiles\Steam\steamapps\common\ProjectZomboid' 'C:\Windows' 'C:\ProgramFiles\Steam\steamapps\workshop\content\108600\3487726294\mods\13thPandemic\Zomboid'
Assert-Equal $full2 '"C:\Windows\System32\conhost.exe" --headless "C:\ProgramFiles\Steam\steamapps\common\ProjectZomboid\pzopt-launch.cmd" %command% -cachedir=C:\ProgramFiles\Steam\steamapps\workshop\content\108600\3487726294\mods\13thPandemic\Zomboid'
Assert-Throws { New-PzoptFullOption 'D:\Games\ProjectZomboid' 'C:\Windows' 'relative\cache' }
Assert-Throws { New-PzoptFullOption 'D:\Games\ProjectZomboid' 'C:\Windows' 'D:\bad"cache' }
Assert-Throws { Find-PzoptWorkshopDirs '\\example.invalid\share' -RequireDrivePath }

# Exercise actual discovery on isolated fixture libraries, including a non-default library.
$root = Join-Path ([System.IO.Path]::GetTempPath()) ('pzopt-fixture-' + [Guid]::NewGuid().ToString('N'))
try {
    $steam = Join-Path $root 'Steam'; $other = Join-Path $root 'Second Library'
    New-Item -ItemType Directory -Force -Path (Join-Path $steam 'steamapps'), (Join-Path $other 'steamapps/common/ProjectZomboid') | Out-Null
    $escaped = $other.Replace('\', '\\')
    Set-Content -LiteralPath (Join-Path $steam 'steamapps/libraryfolders.vdf') -Encoding UTF8 -Value ('"libraryfolders" { "1" { "path" "' + $escaped + '" } }')
    Set-Content -LiteralPath (Join-Path $other 'steamapps/appmanifest_108600.acf') -Encoding UTF8 -Value '"AppState" { "appid" "108600" "installdir" "ProjectZomboid" }'
    Set-Content -LiteralPath (Join-Path $other 'steamapps/common/ProjectZomboid/pzopt-launch.cmd') -Value 'fixture, never executed'
    $found = @(Find-PzoptGameFolders $steam)
    Assert-Equal $found.Count 1
    Assert-Equal $found[0] (Join-Path $other 'steamapps/common/ProjectZomboid')
    $noWorkshop = @(Find-PzoptWorkshopDirs $steam)
    Assert-Equal $noWorkshop.Count 0
    # Workshop item in the same non-default library drives the full option.
    New-Item -ItemType Directory -Force -Path (Join-Path $other 'steamapps/workshop/content/108600/3487726294') | Out-Null
    $foundWorkshop = @(Find-PzoptWorkshopDirs $steam)
    Assert-Equal $foundWorkshop.Count 1
    Assert-Equal $foundWorkshop[0] (Join-Path $other 'steamapps/workshop/content/108600/3487726294')
    $cache = $foundWorkshop[0].Replace('/', '\').TrimEnd('\') + '\mods\13thPandemic\Zomboid'
    $paired = New-PzoptFullOption $found[0] 'C:\Windows' $cache
    if ($paired -notmatch '-cachedir=.*3487726294.*\\Zomboid$') { throw "Paired full option mismatch [$paired]" }
} finally {
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force }
}
Write-Output 'PASS: Steam library parsing, discovery, quoted wrapper, full cachedir option, and invalid paths'
