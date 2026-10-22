# Generates assets/icon.ico (embedded into the .exe by build.rs) and
# assets/icon.png (used as the window/taskbar icon at runtime, see main.rs).
#
# Design: blue rounded square, white music note, small yellow price tag
# ("tag" editor). Original artwork - not taken from Mp3tag.
#
# Usage (from the project root):  pwsh assets/make_icon.ps1
# Then rebuild:                   cargo build
#
# The .ico contains one PNG-compressed image per size. Windows Vista+ reads
# PNG entries, and drawing each size separately keeps small sizes crisp.

Add-Type -AssemblyName System.Drawing
$ErrorActionPreference = 'Stop'
$out = Join-Path $PSScriptRoot '.'
$sizes = 16, 24, 32, 48, 64, 128, 256

function New-RoundedRect([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $p = New-Object Drawing.Drawing2D.GraphicsPath
    $d = 2 * $r
    $p.AddArc($x, $y, $d, $d, 180, 90)
    $p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $p.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $p.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $p.CloseFigure()
    return $p
}

# Draw the icon at $s x $s pixels and return PNG bytes.
function Draw-Icon([int]$s) {
    $bmp = New-Object Drawing.Bitmap $s, $s, ([Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $g.PixelOffsetMode = 'HighQuality'
    $g.Clear([Drawing.Color]::Transparent)

    # Background: rounded square with a diagonal blue gradient.
    $m = [Math]::Max(0.5, $s * 0.03)               # small margin
    $bg = New-RoundedRect $m $m ($s - 2 * $m) ($s - 2 * $m) ($s * 0.22)
    $grad = New-Object Drawing.Drawing2D.LinearGradientBrush (
        (New-Object Drawing.PointF 0, 0), (New-Object Drawing.PointF $s, $s),
        [Drawing.Color]::FromArgb(255, 72, 149, 239), [Drawing.Color]::FromArgb(255, 29, 53, 120))
    $g.FillPath($grad, $bg)

    # Music note (eighth note): head, stem, flag.
    $white = [Drawing.Brushes]::White
    $state = $g.Save()
    $g.TranslateTransform($s * 0.36, $s * 0.70)
    $g.RotateTransform(-22)
    $g.FillEllipse($white, - $s * 0.15, - $s * 0.105, $s * 0.30, $s * 0.21)
    $g.Restore($state)
    $stemX = $s * 0.475; $stemW = [Math]::Max(1.5, $s * 0.075)
    $g.FillRectangle($white, $stemX, $s * 0.20, $stemW, $s * 0.48)
    $flag = New-Object Drawing.Drawing2D.GraphicsPath
    $flag.AddBezier(($stemX + $stemW), ($s * 0.20),
                    ($stemX + $s * 0.30), ($s * 0.28),
                    ($stemX + $s * 0.28), ($s * 0.42),
                    ($stemX + $s * 0.18), ($s * 0.50))
    $flag.AddBezier(($stemX + $s * 0.18), ($s * 0.50),
                    ($stemX + $s * 0.20), ($s * 0.40),
                    ($stemX + $s * 0.12), ($s * 0.34),
                    ($stemX + $stemW), ($s * 0.33))
    $flag.CloseFigure()
    $g.FillPath($white, $flag)

    # Price tag in the bottom-right corner (skipped at 16 px: too small to read).
    if ($s -ge 24) {
        $state = $g.Save()
        $g.TranslateTransform($s * 0.76, $s * 0.72)
        $g.RotateTransform(-45)
        $tw = $s * 0.30; $th = $s * 0.17
        $tag = New-Object Drawing.Drawing2D.GraphicsPath
        $pts = [Drawing.PointF[]]@(
            (New-Object Drawing.PointF (-$tw / 2), (-$th / 2)),
            (New-Object Drawing.PointF ($tw / 2 - $th / 2), (-$th / 2)),
            (New-Object Drawing.PointF ($tw / 2), 0),
            (New-Object Drawing.PointF ($tw / 2 - $th / 2), ($th / 2)),
            (New-Object Drawing.PointF (-$tw / 2), ($th / 2)))
        $tag.AddPolygon($pts)
        $g.FillPath((New-Object Drawing.SolidBrush ([Drawing.Color]::FromArgb(255, 250, 204, 21))), $tag)
        $outline = New-Object Drawing.Pen ([Drawing.Color]::FromArgb(255, 29, 53, 120)), ([Math]::Max(1, $s * 0.018))
        $g.DrawPath($outline, $tag)
        # Hole of the tag.
        $hr = $th * 0.18
        $g.FillEllipse((New-Object Drawing.SolidBrush ([Drawing.Color]::FromArgb(255, 29, 53, 120))),
                       ($tw / 2 - $th / 2 - $hr), (-$hr), (2 * $hr), (2 * $hr))
        $g.Restore($state)
    }

    $g.Dispose()
    $ms = New-Object IO.MemoryStream
    $bmp.Save($ms, [Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    return , $ms.ToArray()
}

# --- Render all sizes ---------------------------------------------------------
$images = @{}
foreach ($s in $sizes) { $images[$s] = Draw-Icon $s }
[IO.File]::WriteAllBytes((Join-Path $out 'icon.png'), $images[256])

# --- Pack into an .ico ----------------------------------------------------------
# ICONDIR (6 bytes) + one ICONDIRENTRY (16 bytes) per image, then the PNG data.
$ms = New-Object IO.MemoryStream
$w = New-Object IO.BinaryWriter $ms
$w.Write([uint16]0)              # reserved
$w.Write([uint16]1)              # type 1 = icon
$w.Write([uint16]$sizes.Count)   # number of images
$offset = 6 + 16 * $sizes.Count
foreach ($s in $sizes) {
    $len = $images[$s].Length
    $dim = if ($s -ge 256) { 0 } else { $s }   # 0 means 256 in ICO headers
    $w.Write([byte]$dim); $w.Write([byte]$dim)
    $w.Write([byte]0)                # palette colours
    $w.Write([byte]0)                # reserved
    $w.Write([uint16]1)              # colour planes
    $w.Write([uint16]32)             # bits per pixel
    $w.Write([uint32]$len)
    $w.Write([uint32]$offset)
    $offset += $len
}
foreach ($s in $sizes) { $w.Write($images[$s]) }
$w.Flush()
[IO.File]::WriteAllBytes((Join-Path $out 'icon.ico'), $ms.ToArray())
"Wrote icon.ico ($($sizes -join ', ') px) and icon.png"
