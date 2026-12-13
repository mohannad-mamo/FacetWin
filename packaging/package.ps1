# Builds and registers the development MSIX layout.
# Loose registration works with Developer Mode and does not need a certificate.
#
#   pwsh -File packaging\package.ps1
#   pwsh -File packaging\package.ps1 -Architecture arm64 -NoInstall
#   pwsh -File packaging\package.ps1 -NoBuild -NoInstall
#
# Generated files stay under target\msix so the working tree is not polluted.

[CmdletBinding()]
param(
    [ValidateSet('x64', 'arm64')]
    [string] $Architecture = 'x64',

    [switch] $NoBuild,
    [switch] $NoInstall,
    [switch] $NoPack,
    [switch] $Force
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$stageName = if ($Architecture -eq 'x64') { 'stage-x64' } else { 'stage-arm64' }
$stage = Join-Path $root "target\msix\$stageName"
$output = Join-Path $root 'target\msix'
$exe = if ($Architecture -eq 'x64') {
    Join-Path $root 'target\release\panelseven.exe'
} else {
    Join-Path $root 'target\aarch64-pc-windows-gnullvm\release\panelseven.exe'
}

if (-not $NoBuild) {
    Push-Location $root
    try {
        if ($Architecture -eq 'x64') {
            & cargo build --release
            if ($LASTEXITCODE -ne 0) { throw 'cargo build --release failed' }
        } else {
            & cargo build --release --target aarch64-pc-windows-gnullvm
            if ($LASTEXITCODE -ne 0) {
                throw 'cargo build --release --target aarch64-pc-windows-gnullvm failed. Install the target with: rustup target add aarch64-pc-windows-gnullvm'
            }
        }
    } finally {
        Pop-Location
    }
}

if (-not (Test-Path -LiteralPath $exe)) {
    throw "Missing $exe. Build the $Architecture executable first."
}

if (-not $NoInstall) {
    $running = Get-Process panelseven -ErrorAction SilentlyContinue
    if ($running) {
        throw 'Panel Seven is running. Close it before registering the development package.'
    }
}

Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path (Join-Path $stage 'Assets') | Out-Null

Copy-Item -LiteralPath $exe -Destination (Join-Path $stage 'PanelSeven.exe')
$manifestPath = Join-Path $PSScriptRoot 'AppxManifest.xml'
if ($Architecture -eq 'x64') {
    Copy-Item -LiteralPath $manifestPath -Destination $stage
} else {
    $manifest = Get-Content -LiteralPath $manifestPath -Raw
    $manifest = $manifest.Replace(
        'ProcessorArchitecture="x64"',
        'ProcessorArchitecture="arm64"')
    if ($manifest -notmatch 'ProcessorArchitecture="arm64"') {
        throw 'Could not set ProcessorArchitecture="arm64" in the staged manifest.'
    }
    [System.IO.File]::WriteAllText(
        (Join-Path $stage 'AppxManifest.xml'),
        $manifest,
        [System.Text.UTF8Encoding]::new($false))
}

& (Join-Path $PSScriptRoot 'make-assets.ps1') `
    -SourceIcon (Join-Path $root 'assets\icon.ico') `
    -Destination (Join-Path $stage 'Assets')

if (-not $NoPack) {
    $makeappx = Get-Command makeappx.exe -ErrorAction SilentlyContinue
    if ($null -ne $makeappx) {
        $package = Join-Path $output "PanelSeven-$Architecture.msix"
        & $makeappx.Source pack /d $stage /p $package /o
        if ($LASTEXITCODE -ne 0) { throw 'makeappx pack failed' }
        Write-Host "Packed $package"
    } else {
        Write-Host 'makeappx.exe not found; skipping .msix packing. Use packaging\pack-msix.ps1 for the Store package.'
    }
}

if (-not $NoInstall) {
    if ($Architecture -ne 'x64') {
        throw 'Only the x64 layout can be registered on this host. Use -NoInstall for the arm64 layout.'
    }

    $existing = Get-AppxPackage -Name 'MO-Apps.PanelSeven' -ErrorAction SilentlyContinue
    if ($null -ne $existing) {
        if (-not $existing.IsDevelopmentMode -and -not $Force) {
            throw 'A Store-installed Panel Seven is registered. Uninstall it manually, or pass -Force to replace it with the development layout.'
        }
        Remove-AppxPackage -Package $existing.PackageFullName
    }

    Add-AppxPackage -Register (Join-Path $stage 'AppxManifest.xml')
    $registered = Get-AppxPackage -Name 'MO-Apps.PanelSeven'
    $registered | Select-Object Name, PackageFullName, PackageFamilyName, InstallLocation
    Write-Host ''
    Write-Host "Launch: explorer.exe shell:AppsFolder\$($registered.PackageFamilyName)!App"
}
