# Builds the unsigned x64 and native Arm64 MSIX packages for Partner Center.
# The Store re-signs them after certification, so no local certificate is used.
#
#   pwsh -File packaging\pack-msix.ps1
#
# If makeappx.exe is not installed, the script downloads Microsoft's
# Windows SDK BuildTools NuGet package into target\tools and uses its copy.

[CmdletBinding()]
param(
    [switch] $NoDownload,
    [switch] $NoBuild
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$output = Join-Path $root 'target\msix'
$stages = @{
    x64 = Join-Path $output 'stage-x64'
    arm64 = Join-Path $output 'stage-arm64'
}

function Find-MakeAppx {
    $command = Get-Command makeappx.exe -ErrorAction SilentlyContinue
    if ($null -ne $command) { return $command.Source }

    $roots = @(
        (Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'),
        (Join-Path $env:ProgramFiles 'Windows Kits\10\bin'),
        (Join-Path $root 'target\tools\sdk-buildtools\extracted')
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) }

    foreach ($directory in $roots) {
        $found = Get-ChildItem -LiteralPath $directory -Filter makeappx.exe -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\makeappx\.exe$' } |
            Sort-Object FullName -Descending |
            Select-Object -First 1
        if ($null -ne $found) { return $found.FullName }
    }
    return $null
}

if (-not $NoBuild) {
    & (Join-Path $PSScriptRoot 'package.ps1') -Architecture x64 -NoInstall -NoPack
    & (Join-Path $PSScriptRoot 'package.ps1') -Architecture arm64 -NoInstall -NoPack
}

foreach ($architecture in $stages.Keys) {
    if (-not (Test-Path -LiteralPath (Join-Path $stages[$architecture] 'AppxManifest.xml'))) {
        throw "The $architecture staged package is missing. Run packaging\package.ps1 -Architecture $architecture -NoInstall first."
    }
}

$makeappx = Find-MakeAppx
if (-not $makeappx -and -not $NoDownload) {
    $version = '10.0.26100.9457'
    $directory = Join-Path $root 'target\tools\sdk-buildtools'
    $nupkg = Join-Path $directory 'buildtools.nupkg'
    $extracted = Join-Path $directory 'extracted'

    New-Item -ItemType Directory -Force -Path $directory | Out-Null
    if (-not (Test-Path -LiteralPath $nupkg)) {
        Write-Host "Downloading Microsoft.Windows.SDK.BuildTools $version..."
        Invoke-WebRequest `
            -Uri "https://api.nuget.org/v3-flatcontainer/microsoft.windows.sdk.buildtools/$version/microsoft.windows.sdk.buildtools.$version.nupkg" `
            -OutFile $nupkg
    }
    if (-not (Test-Path -LiteralPath $extracted)) {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [System.IO.Compression.ZipFile]::ExtractToDirectory($nupkg, $extracted)
    }
    $makeappx = Find-MakeAppx
}

if (-not $makeappx) {
    throw 'makeappx.exe was not found. Install the Windows SDK or rerun without -NoDownload.'
}

$packages = @()
foreach ($architecture in 'x64', 'arm64') {
    $package = Join-Path $output "PanelSeven-$architecture.msix"
    & $makeappx pack /d $stages[$architecture] /p $package /o
    if ($LASTEXITCODE -ne 0) { throw "makeappx pack failed for $architecture" }
    $packages += $package
}

$manifest = [xml](Get-Content -LiteralPath (Join-Path $PSScriptRoot 'AppxManifest.xml') -Raw)
$version = [string]$manifest.Package.Identity.Version
$bundleInput = Join-Path $output 'bundle-input'
Remove-Item -Recurse -Force $bundleInput -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $bundleInput | Out-Null
Copy-Item -LiteralPath $packages -Destination $bundleInput

$bundle = Join-Path $output 'PanelSeven.msixbundle'
& $makeappx bundle /d $bundleInput /p $bundle /bv $version /o
if ($LASTEXITCODE -ne 0) { throw 'makeappx bundle failed' }

$packages | ForEach-Object { Get-Item -LiteralPath $_ }
Get-Item -LiteralPath $bundle
