<#
.SYNOPSIS
Print the PZ Optimization Steam launch option without changing Steam settings.
.DESCRIPTION
Run on Windows with PowerShell. Finds Project Zomboid in Steam libraries registered in
libraryfolders.vdf, finds the 13th Pandemic Workshop item (3487726294) in the same library
set, and prints the full launch option for each valid game folder:

  "C:\Windows\System32\conhost.exe" --headless "<game>\pzopt-launch.cmd" %command% -cachedir=<cachedir>

where <game> is the detected ProjectZomboid folder and <cachedir> is
<workshop>\mods\13thPandemic\Zomboid. Both paths are detected per machine from the Steam
registry and libraryfolders.vdf, so the printed line works wherever Steam and the game are
installed. Does not launch or inspect pzopt-launch.cmd, or write to Steam or game files.
The player must verify the script comes from their trusted PZ Optimization installation.
If the Workshop item is not found, only the wrapper prefix is printed with a warning.
#>
[CmdletBinding()]
param()

function Get-SteamLibraryPathsFromVdf([string] $Contents) {
    $pattern = '"path"\s*"((?:\\.|[^"\\])*)"'
    foreach ($match in [regex]::Matches($Contents, $pattern, 'IgnoreCase')) {
        $raw = $match.Groups[1].Value
        # VDF escaping: decode only the two escapes supported here, never invent a path.
        if ($raw -notmatch '^(?:[^\\]|\\[\\"])*$') { continue }
        $raw.Replace('\\', '\').Replace('\"', '"')
    }
}

function Test-SteamDrivePath([string] $Value) {
    if (-not $Value) { return $false }
    $value = $Value.Replace('/', '\')
    if ($value -notmatch '^[A-Za-z]:\\' -or $value.Substring(2) -match '[<>:"|?*%\x00-\x1f]') { return $false }
    foreach ($part in $value.Substring(3).Split('\')) {
        if ($part -eq '.' -or $part -eq '..' -or $part.EndsWith('.') -or $part.EndsWith(' ')) { return $false }
    }
    return $true
}

function Get-SteamLibraryRoots([string] $SteamRoot) {
    $libraries = @($SteamRoot)
    $vdf = Join-Path $SteamRoot 'steamapps/libraryfolders.vdf'
    if (Test-Path -LiteralPath $vdf -PathType Leaf) {
        $libraries += @(Get-SteamLibraryPathsFromVdf (Get-Content -LiteralPath $vdf -Raw -Encoding UTF8))
    }
    return @($libraries | Select-Object -Unique)
}

function New-PzoptOption([string] $GameDirectory, [string] $WindowsDirectory) {
    $GameDirectory = $GameDirectory.Replace('/', '\')
    $WindowsDirectory = $WindowsDirectory.Replace('/', '\')
    foreach ($path in @($GameDirectory, $WindowsDirectory)) {
        if (-not (Test-SteamDrivePath $path)) {
            throw 'Game and Windows paths must use safe absolute drive-path syntax.'
        }
    }
    $game = $GameDirectory.TrimEnd('\')
    $windows = $WindowsDirectory.TrimEnd('\')
    return '"{0}\System32\conhost.exe" --headless "{1}\pzopt-launch.cmd" %command%' -f $windows, $game
}

function New-PzoptFullOption([string] $GameDirectory, [string] $WindowsDirectory, [string] $CacheDirectory) {
    $GameDirectory = $GameDirectory.Replace('/', '\')
    $WindowsDirectory = $WindowsDirectory.Replace('/', '\')
    $CacheDirectory = $CacheDirectory.Replace('/', '\')
    foreach ($path in @($GameDirectory, $WindowsDirectory, $CacheDirectory)) {
        if (-not (Test-SteamDrivePath $path)) {
            throw 'Game, Windows and cachedir paths must use safe absolute drive-path syntax.'
        }
    }
    $game = $GameDirectory.TrimEnd('\')
    $windows = $WindowsDirectory.TrimEnd('\')
    $cache = $CacheDirectory.TrimEnd('\')
    $prefix = '"{0}\System32\conhost.exe" --headless "{1}\pzopt-launch.cmd" %command%' -f $windows, $game
    return $prefix + ' -cachedir=' + $cache
}

function Find-PzoptGameFolders([string] $SteamRoot, [switch] $RequireDrivePath) {
    if ($RequireDrivePath -and -not (Test-SteamDrivePath $SteamRoot)) {
        throw 'The Steam root is not a supported drive-shaped path.'
    }
    $libraries = Get-SteamLibraryRoots $SteamRoot
    foreach ($library in $libraries) {
        # Reject UNC and malformed paths before the first filesystem lookup on that library.
        if ($RequireDrivePath -and -not (Test-SteamDrivePath $library)) { continue }
        $apps = Join-Path $library 'steamapps'
        $manifest = Join-Path $apps 'appmanifest_108600.acf'
        if (-not (Test-Path -LiteralPath $manifest -PathType Leaf)) { continue }
        $text = Get-Content -LiteralPath $manifest -Raw -Encoding UTF8
        $id = [regex]::Match($text, '"appid"\s*"108600"', 'IgnoreCase')
        $install = [regex]::Match($text, '"installdir"\s*"([^"]+)"', 'IgnoreCase')
        if (-not $id.Success -or -not $install.Success -or $install.Groups[1].Value -ine 'ProjectZomboid') { continue }
        $game = Join-Path $apps ('common/' + $install.Groups[1].Value)
        $wrapper = Join-Path $game 'pzopt-launch.cmd'
        if ((Test-Path -LiteralPath $game -PathType Container) -and (Test-Path -LiteralPath $wrapper -PathType Leaf)) {
            $game
        }
    }
}

function Find-PzoptWorkshopDirs([string] $SteamRoot, [switch] $RequireDrivePath) {
    if ($RequireDrivePath -and -not (Test-SteamDrivePath $SteamRoot)) {
        throw 'The Steam root is not a supported drive-shaped path.'
    }
    $libraries = Get-SteamLibraryRoots $SteamRoot
    foreach ($library in $libraries) {
        if ($RequireDrivePath -and -not (Test-SteamDrivePath $library)) { continue }
        $workshop = Join-Path $library 'steamapps/workshop/content/108600/3487726294'
        if (Test-Path -LiteralPath $workshop -PathType Container) {
            $workshop
        }
    }
}

if ($MyInvocation.InvocationName -ne '.') {
    if ($env:OS -ne 'Windows_NT') { throw 'Run this helper on Windows.' }
    $steamRoot = (Get-ItemProperty -LiteralPath 'HKCU:\Software\Valve\Steam' -Name SteamPath -ErrorAction Stop).SteamPath
    $windows = [Environment]::GetEnvironmentVariable('SystemRoot')
    $folders = @(Find-PzoptGameFolders $steamRoot -RequireDrivePath)
    if ($folders.Count -eq 0) {
        throw 'No registered Project Zomboid installation containing pzopt-launch.cmd was found. Confirm PZ Optimization is installed and the game library is registered in Steam.'
    }
    $workshops = @(Find-PzoptWorkshopDirs $steamRoot -RequireDrivePath)
    Write-Host 'Steam > Project Zomboid > Properties > General > Launch Options.'
    Write-Host 'Select the correct game folder below. Verify pzopt-launch.cmd is from your trusted PZ Optimization installation.'
    Write-Host 'Paste the full line for your game and modpack folders. Merge existing Steam options manually; do not overwrite another wrapper. Keep additional game options after %command%.'
    if ($workshops.Count -eq 0) {
        Write-Host 'WARNING: 13th Pandemic Workshop item (3487726294) not found, so the full option with -cachedir cannot be printed. Install the modpack first, then run again. Printing the wrapper prefix only.'
        foreach ($folder in $folders) {
            Write-Host "`nGame folder: $folder"
            Write-Output (New-PzoptOption $folder $windows)
        }
    } else {
        foreach ($folder in $folders) {
            foreach ($workshop in $workshops) {
                $cache = $workshop.Replace('/', '\').TrimEnd('\') + '\mods\13thPandemic\Zomboid'
                Write-Host "`nGame folder: $folder"
                Write-Host "Modpack cachedir: $cache"
                Write-Output (New-PzoptFullOption $folder $windows $cache)
            }
        }
    }
}
