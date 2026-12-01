# Builds folio and puts it where it can be started like any other program:
# by name from a terminal (`folio`), from the Start menu, or by a double
# click. Nothing is installed for the whole machine; it is all the user's.
#
#   .\install.ps1                 build, copy, add to PATH, add a shortcut
#   .\install.ps1 -To D:\apps\folio
#   .\install.ps1 -NoPath -NoShortcut
#   .\install.ps1 -Remove         take it away again (notes are not touched)

param(
    # Where the programs go.
    [string]$To = (Join-Path $env:LOCALAPPDATA 'Programs\folio'),
    # Leave the user's PATH as it is.
    [switch]$NoPath,
    # Make no Start menu shortcut.
    [switch]$NoShortcut,
    # Copy what is already built, without building.
    [switch]$NoBuild,
    # Remove the programs, the PATH entry and the shortcut.
    [switch]$Remove
)

$ErrorActionPreference = 'Stop'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'folio.lnk'

function Set-UserPath([scriptblock]$change) {
    $now = [Environment]::GetEnvironmentVariable('Path', 'User')
    $parts = @($now -split ';' | Where-Object { $_ -ne '' })
    $next = @(& $change $parts) -join ';'
    if ($next -ne ($parts -join ';')) {
        [Environment]::SetEnvironmentVariable('Path', $next, 'User')
        return $true
    }
    return $false
}

if ($Remove) {
    if (Test-Path $shortcut) { Remove-Item $shortcut }
    [void](Set-UserPath { param($parts) $parts | Where-Object { $_.TrimEnd('\') -ne $To.TrimEnd('\') } })
    if (Test-Path $To) { Remove-Item $To -Recurse -Force }
    Write-Host "folio is removed. Your notes, and the list of vaults in $env:APPDATA\folio, are as they were."
    return
}

Set-Location $PSScriptRoot
if (-not $NoBuild) {
    # (Three jobs at a time: the compiler is a large one, and more at once
    # has run this machine out of memory.)
    cargo build --release -j 3 -p folio-gui -p folio-tui -p folio-cli
    if ($LASTEXITCODE -ne 0) { throw 'the build failed' }
}

New-Item -ItemType Directory -Force $To | Out-Null
foreach ($program in 'folio.exe', 'folio-gui.exe', 'folio-tui.exe') {
    $built = Join-Path $PSScriptRoot "target\release\$program"
    if (-not (Test-Path $built)) { throw "$built is not there: build first" }
    $placed = Join-Path $To $program
    # A program that is running cannot be written over, but can be moved
    # aside: the window that is open goes on as it is until it is closed.
    if (Test-Path $placed) {
        $aside = "$placed.old"
        if (Test-Path $aside) { Remove-Item $aside -Force -ErrorAction SilentlyContinue }
        try { Move-Item $placed $aside -Force } catch { }
    }
    Copy-Item $built $placed -Force
    # What was moved aside is done with, unless a window is still running
    # from it: then it goes the next time.
    Remove-Item "$placed.old" -Force -ErrorAction SilentlyContinue
}

if (-not $NoPath) {
    $added = Set-UserPath { param($parts)
        if ($parts | Where-Object { $_.TrimEnd('\') -eq $To.TrimEnd('\') }) { $parts } else { $parts + $To }
    }
    if ($added) { Write-Host "Added $To to your PATH (terminals opened from now on have it)." }
}

if (-not $NoShortcut) {
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut($shortcut)
    $link.TargetPath = Join-Path $To 'folio-gui.exe'
    $link.WorkingDirectory = $env:USERPROFILE
    $link.Description = 'folio'
    $link.Save()
    Write-Host "Added folio to the Start menu."
}

Write-Host "folio is in $To. Start it with: folio"
