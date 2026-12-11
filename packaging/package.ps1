# Builds and registers the development MSIX layout.
# Loose registration works with Developer Mode and does not need a certificate.
#
#   pwsh -File packaging\package.ps1
#   pwsh -File packaging\package.ps1 -NoBuild -NoInstall
#
# Generated files stay under target\msix so the working tree is not polluted.

[CmdletBinding()]
param(
    [switch] $NoBuild,
    [switch] $NoInstall,
    [switch] $NoPack,
    [switch] $Force
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$stage = Join-Path $root 'target\msix\stage'
$output = Join-Path $root 'target\msix'
$exe = Join-Path $root 'target\release\facetwin.exe'

if (-not $NoBuild) {
    Push-Location $root
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw 'cargo build --release failed' }
    } finally {
        Pop-Location
    }
}

if (-not (Test-Path -LiteralPath $exe)) {
    throw "Missing $exe. Run cargo build --release first."
}

$running = Get-Process facetwin -ErrorAction SilentlyContinue
if ($running) {
    throw 'FacetWin is running. Close it before registering the development package.'
}

Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path (Join-Path $stage 'Assets') | Out-Null

Copy-Item -LiteralPath $exe -Destination (Join-Path $stage 'FacetWin.exe')
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'AppxManifest.xml') -Destination $stage
& (Join-Path $PSScriptRoot 'make-assets.ps1') `
    -SourceIcon (Join-Path $root 'assets\icon.ico') `
    -Destination (Join-Path $stage 'Assets')

if (-not $NoPack) {
    $makeappx = Get-Command makeappx.exe -ErrorAction SilentlyContinue
    if ($null -ne $makeappx) {
        $package = Join-Path $output 'FacetWin.msix'
        & $makeappx.Source pack /d $stage /p $package /o
        if ($LASTEXITCODE -ne 0) { throw 'makeappx pack failed' }
        Write-Host "Packed $package"
    } else {
        Write-Host 'makeappx.exe not found; skipping .msix packing. Use packaging\pack-msix.ps1 for the Store package.'
    }
}

if (-not $NoInstall) {
    $existing = Get-AppxPackage -Name 'MO-Apps.FacetWin' -ErrorAction SilentlyContinue
    if ($null -ne $existing) {
        if (-not $existing.IsDevelopmentMode -and -not $Force) {
            throw 'A Store-installed FacetWin is registered. Uninstall it manually, or pass -Force to replace it with the development layout.'
        }
        Remove-AppxPackage -Package $existing.PackageFullName
    }

    Add-AppxPackage -Register (Join-Path $stage 'AppxManifest.xml')
    $registered = Get-AppxPackage -Name 'MO-Apps.FacetWin'
    $registered | Select-Object Name, PackageFullName, PackageFamilyName, InstallLocation
    Write-Host ''
    Write-Host "Launch: explorer.exe shell:AppsFolder\$($registered.PackageFamilyName)!App"
}
