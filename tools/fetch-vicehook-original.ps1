param([string] $Dest = '', [string] $Archive = '')
$ErrorActionPreference = 'Stop'
if (!$Dest) { $Dest = Join-Path (Split-Path -Parent $PSScriptRoot) 'build\vicehook-original' }
$Dest = [IO.Path]::GetFullPath($Dest)
$zipHash = '717FA1BF4F202A6151F2BFA63DB7B0345F272FF5436DE17C91B3B4B40EAAE1F8'
$dllHash = 'D571AABB9C8A4484B10B4F12C00E023DBA1FB975E47DBE9B6AC34BFC93E2C284'
if (Test-Path -LiteralPath $Dest) {
    $dll = Join-Path $Dest 'bin\ViceHook.dll'
    if ((Test-Path -LiteralPath $dll -PathType Leaf) -and (Get-FileHash -LiteralPath $dll).Hash -eq $dllHash -and
        (Test-Path -LiteralPath (Join-Path $Dest 'SDK\lib\ViceHook.lib') -PathType Leaf)) {
        Write-Host "Original ViceHook 0.6.0 in $Dest"
        return
    }
    throw "$Dest already exists and does not contain the original ViceHook 0.6.0"
}
$parent = Split-Path -Parent $Dest
New-Item -ItemType Directory -Force -Path $parent | Out-Null
if (!$Archive) {
    $Archive = Join-Path $parent 'ViceHook-0.6.0-windows-x64.zip'
    if (!(Test-Path -LiteralPath $Archive -PathType Leaf)) {
        Invoke-WebRequest 'https://github.com/0x000NULL/vicehook/releases/download/v0.6.0/ViceHook-0.6.0-windows-x64.zip' -OutFile $Archive
    }
}
if ((Get-FileHash -LiteralPath $Archive).Hash -ne $zipHash) { throw 'Incorrect SHA-256 for the official ViceHook 0.6.0 archive' }
Expand-Archive -LiteralPath $Archive -DestinationPath $Dest
if ((Get-FileHash -LiteralPath (Join-Path $Dest 'bin\ViceHook.dll')).Hash -ne $dllHash) { throw 'Incorrect ViceHook.dll SHA-256' }
Write-Host "Original ViceHook 0.6.0 in $Dest"
