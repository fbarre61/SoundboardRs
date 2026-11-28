# Construit l'installateur MSI (WiX Toolset 5).
#
#   .\packaging\windows\build-msi.ps1                       # version de Cargo.toml, exe release
#   .\packaging\windows\build-msi.ps1 -Version 0.2.0 -Exe chemin\soundboard.exe -OutDir dist
#
# Résultat : <OutDir>\soundboard-<version>-windows-x86_64.msi
# Prérequis (une fois) : SDK .NET, puis
#   dotnet tool install --global wix --version 5.0.2
#   wix extension add -g WixToolset.Util.wixext/5.0.2

param(
    [string]$Version,
    [string]$Exe,
    [string]$OutDir
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..\..").Path

if (-not $Version) {
    $line = Select-String -Path "$root\Cargo.toml" -Pattern '^version = "(.+)"' | Select-Object -First 1
    $Version = $line.Matches[0].Groups[1].Value
}
if (-not $Exe) { $Exe = "$root\target\release\soundboard.exe" }
if (-not $OutDir) { $OutDir = "$root\dist" }
if (-not (Test-Path $Exe)) { throw "Exécutable introuvable : $Exe (cargo build --release)" }

New-Item -ItemType Directory -Force $OutDir | Out-Null
$msi = Join-Path (Resolve-Path $OutDir).Path "soundboard-$Version-windows-x86_64.msi"
$exePath = (Resolve-Path $Exe).Path

Push-Location $PSScriptRoot
try {
    wix build -arch x64 -ext WixToolset.Util.wixext `
        -d "Version=$Version" -d "ExePath=$exePath" `
        -o $msi soundboard.wxs
    if ($LASTEXITCODE -ne 0) { throw "wix build a échoué" }
} finally {
    Pop-Location
}
# wix écrit aussi un .wixpdb (symboles de débogage) à côté : inutile dans la release.
Remove-Item ([IO.Path]::ChangeExtension($msi, '.wixpdb')) -ErrorAction SilentlyContinue

Get-Item $msi | Select-Object FullName, Length
