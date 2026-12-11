# Generates the MSIX tile assets from the embedded application icon.
# Kept as a script so the repository does not need to store duplicated PNGs.

[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string] $SourceIcon,

    [Parameter(Mandatory)]
    [string] $Destination
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$iconPath = (Resolve-Path -LiteralPath $SourceIcon).Path
$bytes = [System.IO.File]::ReadAllBytes($iconPath)
if ($bytes.Length -lt 6 -or [System.BitConverter]::ToUInt16($bytes, 2) -ne 1) {
    throw "Not an ICO file: $iconPath"
}

$count = [System.BitConverter]::ToUInt16($bytes, 4)
$best = $null
for ($i = 0; $i -lt $count; $i++) {
    $entry = 6 + ($i * 16)
    $width = [int] $bytes[$entry]
    if ($width -eq 0) { $width = 256 }
    $length = [int] [System.BitConverter]::ToUInt32($bytes, $entry + 8)
    $offset = [int] [System.BitConverter]::ToUInt32($bytes, $entry + 12)
    if ($null -eq $best -or $width -gt $best.Width) {
        $best = [pscustomobject]@{ Width = $width; Length = $length; Offset = $offset }
    }
}
if ($null -eq $best) { throw "No icon frame found in $iconPath" }

$frame = [byte[]]::new($best.Length)
[System.Array]::Copy($bytes, $best.Offset, $frame, 0, $best.Length)
$stream = [System.IO.MemoryStream]::new($frame)
$source = [System.Drawing.Image]::FromStream($stream)

New-Item -ItemType Directory -Force -Path $Destination | Out-Null

function Save-Resized {
    param(
        [System.Drawing.Image] $Image,
        [int] $Width,
        [int] $Height,
        [string] $Path
    )

    $bitmap = [System.Drawing.Bitmap]::new(
        $Width,
        $Height,
        [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.CompositingMode = [System.Drawing.Drawing2D.CompositingMode]::SourceCopy
        $graphics.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
        $graphics.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $graphics.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
        $graphics.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $graphics.Clear([System.Drawing.Color]::Transparent)
        $graphics.DrawImage($Image, 0, 0, $Width, $Height)
    } finally {
        $graphics.Dispose()
    }

    try {
        $bitmap.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $bitmap.Dispose()
    }
}

try {
    Save-Resized $source 44 44 (Join-Path $Destination 'Square44x44Logo.png')
    Save-Resized $source 150 150 (Join-Path $Destination 'Square150x150Logo.png')
    Save-Resized $source 310 310 (Join-Path $Destination 'Square310x310Logo.png')
    Save-Resized $source 50 50 (Join-Path $Destination 'StoreLogo.png')

    $wide = [System.Drawing.Bitmap]::new(
        310,
        150,
        [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $graphics = [System.Drawing.Graphics]::FromImage($wide)
    try {
        $graphics.CompositingMode = [System.Drawing.Drawing2D.CompositingMode]::SourceCopy
        $graphics.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
        $graphics.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $graphics.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
        $graphics.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $graphics.Clear([System.Drawing.Color]::Transparent)
        $graphics.DrawImage($source, 80, 0, 150, 150)
    } finally {
        $graphics.Dispose()
    }

    try {
        $wide.Save(
            (Join-Path $Destination 'Wide310x150Logo.png'),
            [System.Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $wide.Dispose()
    }
} finally {
    $source.Dispose()
    $stream.Dispose()
}
