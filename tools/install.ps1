param([string] $Runtime = 'C:\larp', [string] $ViceHook = '')
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (!$ViceHook) { $ViceHook = Join-Path $root 'build\vicehook-original' }
$Runtime = (Resolve-Path -LiteralPath $Runtime).Path
$engines = @('bin\larp.exe', 'larp.exe', 'vodka.exe', 'vodka-tequesta-compact.exe')
if (!($engines | Where-Object { Test-Path -LiteralPath (Join-Path $Runtime $_) -PathType Leaf })) {
    throw "No larp or VODKA executable in $Runtime"
}
$mods = Join-Path $Runtime 'mods'
$hook = Join-Path $ViceHook 'bin\ViceHook.dll'
if ((Get-FileHash -LiteralPath $hook).Hash -ne 'D571AABB9C8A4484B10B4F12C00E023DBA1FB975E47DBE9B6AC34BFC93E2C284') {
    throw 'Install requires the original ViceHook 0.6.0 (tools\fetch-vicehook-original.ps1)'
}
$files = [ordered]@{
    'ViceHook.dll' = $hook
    'vimp.asi' = Join-Path $root 'build\client\Release\vimp.asi'
    'vimp.ini' = Join-Path $root 'client\vimp.ini.example'
}
$plan = foreach ($name in $files.Keys) {
    $destination = Join-Path $mods $name
    if ($name -eq 'vimp.ini' -and [IO.File]::Exists($destination)) { continue }
    $sourceHash = (Get-FileHash -LiteralPath $files[$name]).Hash
    if ([IO.Directory]::Exists($destination)) { throw "$destination is a directory" }
    $replace = [IO.File]::Exists($destination)
    if ($replace -and (Get-FileHash -LiteralPath $destination).Hash -eq $sourceHash) { continue }
    [pscustomobject]@{Name=$name; Source=$files[$name]; Destination=$destination; Replace=$replace}
}
if (!$plan) {
    Write-Host "VI:MP is already installed in $mods"
    exit 0
}

New-Item -ItemType Directory -Force -Path $mods | Out-Null
$stage = Join-Path $mods ('.vimp-stage-' + [guid]::NewGuid().ToString('N'))
$backup = Join-Path (Join-Path $mods 'VI-MP-backups') ((Get-Date -Format 'yyyyMMdd-HHmmss') + '-' + [guid]::NewGuid().ToString('N').Substring(0,8))
New-Item -ItemType Directory -Path $stage | Out-Null
$installed = [System.Collections.Generic.List[object]]::new()
try {
    foreach ($entry in $plan) {
        Copy-Item -LiteralPath $entry.Source -Destination (Join-Path $stage $entry.Name)
    }
    if ($plan.Replace -contains $true) {
        New-Item -ItemType Directory -Force -Path $backup | Out-Null
    }
    foreach ($entry in $plan) {
        $staged = Join-Path $stage $entry.Name
        if ($entry.Replace) {
            [IO.File]::Replace($staged, $entry.Destination, (Join-Path $backup $entry.Name), $true)
        } else {
            [IO.File]::Move($staged, $entry.Destination)
        }
        $installed.Add($entry)
    }
} catch {
    $failure = $_
    for ($i = $installed.Count - 1; $i -ge 0; $i--) {
        $entry = $installed[$i]
        try {
            if ($entry.Replace) {
                $restore = Join-Path $stage $entry.Name
                Copy-Item -LiteralPath (Join-Path $backup $entry.Name) -Destination $restore
                $discarded = Join-Path $stage ("reverted-" + $entry.Name)
                [IO.File]::Replace($restore, $entry.Destination, $discarded, $true)
            } else {
                [IO.File]::Delete($entry.Destination)
            }
        } catch { Write-Warning "Could not roll back $($entry.Destination). Backups: $backup" }
    }
    throw $failure
} finally {
    foreach ($entry in $plan) {
        [IO.File]::Delete((Join-Path $stage $entry.Name))
        [IO.File]::Delete((Join-Path $stage ("reverted-" + $entry.Name)))
    }
    [IO.Directory]::Delete($stage)
}
Write-Host "Installed VI:MP in $mods"
if ([IO.Directory]::Exists($backup)) { Write-Host "Previous files saved in $backup" }
