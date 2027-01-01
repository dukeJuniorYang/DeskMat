# 生成可执行文件图标 `assets/deskmat.ico`（多尺寸 PNG 条目，Vista+ 全兼容）。
#
# 图形与托盘图标同源：品牌蓝圆角方块 + 2×2 白色插件格，便于在资源管理器、
# 任务栏、Alt+Tab 与文件属性里保持同一张脸。
#
# 用法：
#   pwsh -NoProfile -File scripts/make-icon.ps1 [-Out assets/deskmat.ico]
#
# 说明：ICO 里每个尺寸都是一条 PNG（16..256）。.NET 的 `Icon.Save` 只能写单尺寸，
# 所以这里自己拼 ICONDIR/ICONDIRENTRY 头，保证 256 也清晰。

[CmdletBinding()]
param(
    [string]$Out
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$root = Split-Path -Parent $PSScriptRoot
if (-not $Out) { $Out = Join-Path $root 'assets\deskmat.ico' }
$outDir = Split-Path -Parent $Out
if (-not (Test-Path -LiteralPath $outDir)) { New-Item -ItemType Directory -Path $outDir -Force | Out-Null }

# 与托盘图标一致的品牌色。
$brand = [System.Drawing.Color]::FromArgb(255, 0, 120, 212)   # #0078D4
$white = [System.Drawing.Color]::White
$sizes = @(16, 24, 32, 48, 64, 256)

function New-RoundedPath([System.Drawing.RectangleF]$rect, [float]$radius) {
    $path = [System.Drawing.Drawing2D.GraphicsPath]::new()
    $d = $radius * 2
    $path.AddArc($rect.X, $rect.Y, $d, $d, 180, 90)
    $path.AddArc($rect.Right - $d, $rect.Y, $d, $d, 270, 90)
    $path.AddArc($rect.Right - $d, $rect.Bottom - $d, $d, $d, 0, 90)
    $path.AddArc($rect.X, $rect.Bottom - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

function New-IconPng([int]$size) {
    $bmp = [System.Drawing.Bitmap]::new($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try {
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $g.Clear([System.Drawing.Color]::Transparent)

        # 圆角方块：小尺寸留一点边，避免 16px 下糊成一坨。
        $pad = [float]([Math]::Max(1, $size * 0.06))
        $rect = [System.Drawing.RectangleF]::new($pad, $pad, $size - 2 * $pad, $size - 2 * $pad)
        $radius = [float]($size * 0.22)
        $path = New-RoundedPath $rect $radius
        $brush = [System.Drawing.SolidBrush]::new($brand)
        try { $g.FillPath($brush, $path) } finally { $brush.Dispose(); $path.Dispose() }

        # 2×2 白色插件格，整体居中，占方块内部约 56%。
        $grid = [float]($size * 0.56)
        $cell = [float](($grid - $size * 0.06) / 2.0)
        $gap = [float]($size * 0.06)
        $x0 = ($size - $grid) / 2.0
        $y0 = ($size - $grid) / 2.0
        $whiteBrush = [System.Drawing.SolidBrush]::new($white)
        try {
            for ($row = 0; $row -lt 2; $row++) {
                for ($col = 0; $col -lt 2; $col++) {
                    $x = $x0 + $col * ($cell + $gap)
                    $y = $y0 + $row * ($cell + $gap)
                    $cellRect = [System.Drawing.RectangleF]::new($x, $y, $cell, $cell)
                    $cellPath = New-RoundedPath $cellRect ([float]([Math]::Max(0.5, $cell * 0.18)))
                    try { $g.FillPath($whiteBrush, $cellPath) } finally { $cellPath.Dispose() }
                }
            }
        } finally { $whiteBrush.Dispose() }

        $stream = [System.IO.MemoryStream]::new()
        $bmp.Save($stream, [System.Drawing.Imaging.ImageFormat]::Png)
        return $stream.ToArray()
    } finally {
        $g.Dispose()
        $bmp.Dispose()
    }
}

$pngs = [System.Collections.Generic.List[byte[]]]::new()
foreach ($size in $sizes) { $pngs.Add((New-IconPng $size)) }

# ICONDIR + ICONDIRENTRY（每条目 16 字节）+ PNG 数据。
$ms = [System.IO.MemoryStream]::new()
$bw = [System.IO.BinaryWriter]::new($ms)
try {
    $bw.Write([uint16]0)              # reserved
    $bw.Write([uint16]1)              # type: icon
    $bw.Write([uint16]$sizes.Count)   # count

    $offset = 6 + 16 * $sizes.Count
    for ($i = 0; $i -lt $sizes.Count; $i++) {
        $size = $sizes[$i]
        $bytes = $pngs[$i]
        # 256 在目录里用 0 表示（16 位宽高字段放不下 256）。
        $dim = if ($size -ge 256) { 0 } else { $size }
        $bw.Write([byte]$dim)             # width
        $bw.Write([byte]$dim)             # height
        $bw.Write([byte]0)                # color count
        $bw.Write([byte]0)                # reserved
        $bw.Write([uint16]1)              # color planes
        $bw.Write([uint16]32)             # bits per pixel
        $bw.Write([uint32]$bytes.Length)  # bytes in resource
        $bw.Write([uint32]$offset)        # image offset
        $offset += $bytes.Length
    }
    foreach ($bytes in $pngs) { $bw.Write($bytes) }
    $bw.Flush()
    [System.IO.File]::WriteAllBytes($Out, $ms.ToArray())
} finally {
    $bw.Dispose()
    $ms.Dispose()
}

$file = Get-Item -LiteralPath $Out
Write-Host ("已生成 {0}（{1} 个尺寸：{2}，{3:N0} 字节）" -f $file.FullName, $sizes.Count, ($sizes -join ' / '), $file.Length)
