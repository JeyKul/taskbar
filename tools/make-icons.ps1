# Draws the app icons (assets\icons\*.ico): shapes that read like the Windows ones
# (folder, control panel, magnifier, copy, taskbar, monitor, gear) in our own colours.
# Every size is drawn separately (not scaled down) so small icons stay crisp.
# Run: powershell -File tools\make-icons.ps1   (Windows PowerShell 5.1, System.Drawing)
param([string]$Out = (Join-Path $PSScriptRoot '..\assets\icons'))
Add-Type -AssemblyName System.Drawing
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Out | Out-Null
$sizes = 16, 20, 24, 32, 40, 48, 64, 256

function C([string]$hex, [int]$a = 255) { [Drawing.Color]::FromArgb($a, [Convert]::ToInt32($hex.Substring(0, 2), 16), [Convert]::ToInt32($hex.Substring(2, 2), 16), [Convert]::ToInt32($hex.Substring(4, 2), 16)) }
function Grad($x, $y, $w, $h, $a, $b) { New-Object Drawing.Drawing2D.LinearGradientBrush ((New-Object Drawing.RectangleF $x, $y, ([Math]::Max(1, $w)), ([Math]::Max(1, $h))), (C $a), (C $b), 90.0) }
function RR($x, $y, $w, $h, $r) {
    $p = New-Object Drawing.Drawing2D.GraphicsPath
    $d = [Math]::Max(0.01, $r * 2)
    $p.AddArc($x, $y, $d, $d, 180, 90); $p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $p.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90); $p.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $p.CloseFigure(); $p
}
function Pen($hex, $w, $a = 255) { New-Object Drawing.Pen (C $hex $a), ([float][Math]::Max(1, $w)) }

# Each painter draws on a 256-unit canvas scaled by $s (= size/256).
$painters = @{
    files    = {   # folder (teal instead of yellow) with a sheet of paper
        param($g, $s)
        $g.FillPath((Grad 0 40 0 200 '1C8C96' '0B5D69'), (RR 16 44 104 40 10))
        $g.FillPath((Grad 0 60 0 180 '1C8C96' '0B5D69'), (RR 16 62 224 160 14))
        $g.FillPath((New-Object Drawing.SolidBrush (C 'FFFFFF')), (RR 40 74 176 90 4))
        $g.DrawLine((Pen 'B9D3D8' 6), 58, 100, 196, 100); $g.DrawLine((Pen 'B9D3D8' 6), 58, 122, 170, 122)
        $g.FillPath((Grad 0 100 0 130 '5ED6D2' '22A6A9'), (RR 16 104 224 120 14))
        $g.DrawPath((Pen '0A4F59' 4 160), (RR 16 104 224 120 14))
        $g.FillRectangle((New-Object Drawing.SolidBrush (C 'FFFFFF' 70)), 28, 112, 200, 10)
    }
    settings = {   # control panel: window with sliders
        param($g, $s)
        $g.FillPath((Grad 0 24 0 210 '5B5FC7' '34378F'), (RR 20 28 216 200 18))
        $g.FillPath((New-Object Drawing.SolidBrush (C 'F4F5FF')), (RR 36 62 184 150 8))
        $g.FillEllipse((New-Object Drawing.SolidBrush (C 'FFFFFF' 200)), 36, 38, 14, 14)
        $y = 88; foreach ($k in @(@('F28C28', 150), @('2DBE6C', 92), @('2F8FEA', 176))) {
            $g.FillPath((New-Object Drawing.SolidBrush (C 'C9CCE8')), (RR 56 ($y - 5) 144 10 5))
            $g.FillEllipse((New-Object Drawing.SolidBrush (C $k[0])), ($k[1] - 16), ($y - 16), 32, 32)
            $g.DrawEllipse((Pen 'FFFFFF' 5), ($k[1] - 16), ($y - 16), 32, 32)
            $y += 44
        }
    }
    search   = {   # magnifier
        param($g, $s)
        $p = Pen '4B2A86' 34; $p.StartCap = 'Round'; $p.EndCap = 'Round'
        $g.DrawLine($p, 150, 150, 222, 222)
        $g.FillEllipse((Grad 0 20 0 180 'E5DBFF' 'B79CF2'), 28, 24, 146, 146)
        $g.DrawEllipse((Pen '6A3FC0' 22), 28, 24, 146, 146)
        $g.FillEllipse((New-Object Drawing.SolidBrush (C 'FFFFFF' 150)), 58, 50, 50, 34)
    }
    fileops  = {   # two pages and an arrow (copy)
        param($g, $s)
        $g.FillPath((New-Object Drawing.SolidBrush (C 'DCE4EE')), (RR 24 20 130 170 8)); $g.DrawPath((Pen '7F8FA6' 6), (RR 24 20 130 170 8))
        $g.FillPath((New-Object Drawing.SolidBrush (C 'FFFFFF')), (RR 96 70 136 170 8)); $g.DrawPath((Pen '7F8FA6' 6), (RR 96 70 136 170 8))
        foreach ($yy in 110, 140, 170, 200) { $g.DrawLine((Pen 'C3CDD9' 8), 118, $yy, 208, $yy) }
        $pts = [Drawing.PointF[]]@((New-Object Drawing.PointF 20, 150), (New-Object Drawing.PointF 92, 150), (New-Object Drawing.PointF 92, 120), (New-Object Drawing.PointF 150, 176), (New-Object Drawing.PointF 92, 232), (New-Object Drawing.PointF 92, 202), (New-Object Drawing.PointF 20, 202))
        $g.FillPolygon((Grad 0 120 0 120 '4CD07A' '15924A'), $pts); $g.DrawPolygon((Pen '0E6B35' 5), $pts)
    }
    taskbar  = {   # screen with a taskbar, round start button
        param($g, $s)
        $g.FillPath((Grad 0 24 0 210 'FFB36B' 'E8576E'), (RR 16 28 224 200 16))
        $g.FillPath((Grad 0 170 0 58 '2A3346' '141924'), (RR 16 168 224 60 16))
        $g.FillRectangle((Grad 0 168 0 30 '2A3346' '1E2534'), 16, 168, 224, 24)
        $g.FillEllipse((Grad 0 172 0 52 'FF8A65' 'D8433B'), 26, 172, 52, 52); $g.DrawEllipse((Pen 'FFFFFF' 5 180), 26, 172, 52, 52)
        foreach ($x in 92, 140) { $g.FillPath((New-Object Drawing.SolidBrush (C 'FFFFFF' 70)), (RR $x 180 40 36 6)) }
    }
    desktop  = {   # monitor with a wallpaper
        param($g, $s)
        $g.FillPath((New-Object Drawing.SolidBrush (C '2B2F38')), (RR 12 24 232 164 14))
        $g.FillRectangle((Grad 0 36 0 140 '3FA9F5' 'A86CF0'), 26, 38, 204, 136)
        $hill = [Drawing.PointF[]]@((New-Object Drawing.PointF 26, 174), (New-Object Drawing.PointF 26, 140), (New-Object Drawing.PointF 100, 104), (New-Object Drawing.PointF 170, 136), (New-Object Drawing.PointF 230, 112), (New-Object Drawing.PointF 230, 174))
        $g.FillPolygon((New-Object Drawing.SolidBrush (C '2E8B57' 220)), $hill)
        $g.FillEllipse((New-Object Drawing.SolidBrush (C 'FFE27A')), 170, 54, 34, 34)
        $g.FillRectangle((Grad 0 188 0 30 '545B68' '2B2F38'), 108, 188, 40, 30)
        $g.FillPath((New-Object Drawing.SolidBrush (C '3A3F4A')), (RR 68 214 120 18 8))
    }
    host     = {   # gear (the shell's engine)
        param($g, $s)
        $cx = 128; $cy = 128; $pts = New-Object 'System.Collections.Generic.List[Drawing.PointF]'
        for ($i = 0; $i -lt 48; $i++) {
            $a = [Math]::PI * 2 * $i / 48; $r = if (($i % 6) -lt 3) { 116 } else { 92 }
            $pts.Add((New-Object Drawing.PointF ($cx + $r * [Math]::Cos($a)), ($cy + $r * [Math]::Sin($a))))
        }
        $g.FillPolygon((Grad 0 10 0 236 '6E8BB0' '2F4868'), $pts.ToArray()); $g.DrawPolygon((Pen '22364F' 5), $pts.ToArray())
        $g.FillEllipse((Grad 0 70 0 116 'FFB36B' 'E8576E'), 76, 76, 104, 104); $g.DrawEllipse((Pen 'FFFFFF' 8 200), 76, 76, 104, 104)
    }
}

function Write-Ico($name, $paint) {
    $pngs = foreach ($sz in $sizes) {
        $bmp = New-Object Drawing.Bitmap $sz, $sz, ([Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $g = [Drawing.Graphics]::FromImage($bmp)
        $g.SmoothingMode = 'AntiAlias'; $g.PixelOffsetMode = 'HighQuality'; $g.Clear([Drawing.Color]::Transparent)
        $s = $sz / 256.0; $g.ScaleTransform($s, $s)
        & $paint $g $s
        $g.Dispose()
        $ms = New-Object IO.MemoryStream; $bmp.Save($ms, [Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
        , $ms.ToArray()
    }
    $ms = New-Object IO.MemoryStream; $w = New-Object IO.BinaryWriter $ms
    $w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count)
    $off = 6 + 16 * $sizes.Count
    for ($i = 0; $i -lt $sizes.Count; $i++) {
        $d = if ($sizes[$i] -ge 256) { 0 } else { $sizes[$i] }
        $w.Write([byte]$d); $w.Write([byte]$d); $w.Write([byte]0); $w.Write([byte]0)
        $w.Write([uint16]1); $w.Write([uint16]32); $w.Write([uint32]$pngs[$i].Length); $w.Write([uint32]$off)
        $off += $pngs[$i].Length
    }
    foreach ($p in $pngs) { $w.Write($p) }
    [IO.File]::WriteAllBytes((Join-Path $Out "$name.ico"), $ms.ToArray())
}

foreach ($k in $painters.Keys) { Write-Ico $k $painters[$k]; "wrote $k.ico" }
