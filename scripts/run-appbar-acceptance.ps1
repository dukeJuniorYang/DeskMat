# DeskMat 主栏真机验收脚本：部署 .ico / .png 混排场景、核对主栏几何、可选截图，收尾优雅关闭。
#
# 用法（仓库根目录）：
#   pwsh scripts/run-appbar-acceptance.ps1                 # 部署 + 启动 + 核对几何 + 关闭
#   pwsh scripts/run-appbar-acceptance.ps1 -Capture        # 额外截主栏条带（需可见桌面）
#   pwsh scripts/run-appbar-acceptance.ps1 -Plugins 6      # 少于整列容量，验证不出「更多」格
#   pwsh scripts/run-appbar-acceptance.ps1 -NoLaunch       # 只铺场景
#   pwsh scripts/run-appbar-acceptance.ps1 -Clean          # 清掉 acceptNN 验收插件
#
# 逐项人工判读见 docs/checklists/appbar-acceptance.md；本脚本只负责铺场景 + 能自动判的部分
# （栏体几何、DPI、溢出是否应出现、截图可用性）。
param(
    [int]$Plugins = 32,
    [switch]$Capture,
    [switch]$NoLaunch,
    [switch]$Clean,
    [int]$WaitSeconds = 8
)

$ErrorActionPreference = 'Stop'

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $scriptDir
Set-Location $root

if (-not ('Win32Acceptance' -as [type])) {
    Add-Type -Namespace Win32 -Name Acceptance -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool SetProcessDpiAwarenessContext(System.IntPtr value);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern uint GetDpiForSystem();
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool EnumWindows(EnumProc lpEnumFunc, System.IntPtr lParam);
public delegate bool EnumProc(System.IntPtr hWnd, System.IntPtr lParam);
[System.Runtime.InteropServices.DllImport("user32.dll", CharSet=System.Runtime.InteropServices.CharSet.Unicode)]
public static extern int GetWindowTextW(System.IntPtr hWnd, System.Text.StringBuilder text, int max);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool GetWindowRect(System.IntPtr hWnd, out RECT rect);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool PostMessageW(System.IntPtr hWnd, uint msg, System.IntPtr wParam, System.IntPtr lParam);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern uint GetDpiForWindow(System.IntPtr hWnd);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool InvalidateRect(System.IntPtr hWnd, System.IntPtr rect, bool erase);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool UpdateWindow(System.IntPtr hWnd);
public struct RECT { public int Left, Top, Right, Bottom; }
'@
}

Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms

# 本进程必须按 Per-Monitor V2 感知，否则读到的是 96 DPI 虚拟化坐标，栏厚/工作区全错。
$null = [Win32.Acceptance]::SetProcessDpiAwarenessContext([System.IntPtr](-4))

$pluginsRoot = Join-Path $env:LOCALAPPDATA 'DeskMat/plugins'

# ---- -Clean：只清验收插件 -----------------------------------------------------
if ($Clean) {
    $removed = 0
    Get-ChildItem -Path $pluginsRoot -Directory -Filter 'accept*' -ErrorAction SilentlyContinue |
    ForEach-Object {
        Remove-Item -LiteralPath $_.FullName -Recurse -Force
        $removed++
    }
    Write-Host ("已清理 {0} 个验收插件目录。" -f $removed)
    return
}

# ---- 环境采样 ----------------------------------------------------------------
$dpi = [Win32.Acceptance]::GetDpiForSystem()
$scalePercent = [int][math]::Round($dpi / 96.0 * 100)
$screens = [System.Windows.Forms.Screen]::AllScreens
$primary = [System.Windows.Forms.Screen]::PrimaryScreen
$screenRect = $primary.Bounds
$waBefore = $primary.WorkingArea
$thickness = [int][math]::Round(48 * $dpi / 96.0)

Write-Host '=== 环境采样（Per-Monitor V2 感知后）==='
Write-Host ("显示器数量: {0}" -f $screens.Count)
foreach ($screen in $screens) {
    $bounds = $screen.Bounds
    Write-Host ("  {0} bounds=({1},{2},{3},{4}) primary={5}" -f `
            $screen.DeviceName, $bounds.X, $bounds.Y, $bounds.Width, $bounds.Height, $screen.Primary)
}
Write-Host ("系统 DPI: {0}（{1}%）  主栏厚度应为 {2}px（48 × {1}%）" -f $dpi, $scalePercent, $thickness)
Write-Host ("主屏工作区: ({0},{1},{2},{3})" -f $waBefore.X, $waBefore.Y, $waBefore.Width, $waBefore.Height)

# 陈旧 AppBar 保留区自检：DeskMat 未运行却已少掉一条厚度相同的工作区，说明上次被强杀留下的保留区还在。
$deskmatRunning = @(Get-Process -Name deskmat -ErrorAction SilentlyContinue).Count -gt 0
$rightGap = $screenRect.X + $screenRect.Width - ($waBefore.X + $waBefore.Width)
if (-not $deskmatRunning -and [math]::Abs($rightGap - $thickness) -le 2) {
    Write-Host ("[警告] 主屏工作区右侧缺了 {0}px，但没有 DeskMat 在跑：疑似陈旧 AppBar 保留区。" -f $rightGap)
    Write-Host '       先注销/重启资源管理器，再跑本脚本，否则几何与目视都会被这条保留区带偏。'
}
Write-Host ''

# ---- 图标素材：PNG 与多尺寸 ICO ---------------------------------------------
$stagingDir = Join-Path $env:TEMP 'deskmat-acceptance-icons'
if (Test-Path $stagingDir) {
    Remove-Item -LiteralPath $stagingDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $stagingDir | Out-Null

# 每个插件一套可区分配色与竖条数，缩到 28px 也能认出「第 N 格是哪个」。
$palette = @(
    @(0x2D, 0x8C, 0xFF), @(0x22, 0xB8, 0x73), @(0xF2, 0xA6, 0x00), @(0xE0, 0x4F, 0x5F),
    @(0x7B, 0x61, 0xFF), @(0x00, 0xB8, 0xC8), @(0xC0, 0x6C, 0x30), @(0x88, 0x9A, 0xA8),
    @(0xD6, 0x3F, 0x9B), @(0x4C, 0xAF, 0x50), @(0x9E, 0x9E, 0x00), @(0x53, 0x6D, 0xF0)
)

function New-IconBitmap([int]$Size, [int]$Index) {
    $bitmap = New-Object System.Drawing.Bitmap($Size, $Size)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $graphics.Clear([System.Drawing.Color]::Transparent)
    $color = $palette[($Index - 1) % $palette.Count]
    $brush = New-Object System.Drawing.SolidBrush(
        [System.Drawing.Color]::FromArgb(255, $color[0], $color[1], $color[2]))
    $inset = [int][math]::Max(1, [math]::Round($Size * 0.06))
    $edge = $Size - $inset * 2
    $graphics.FillEllipse($brush, $inset, $inset, $edge - 1, $edge - 1)
    $pen = New-Object System.Drawing.Pen([System.Drawing.Color]::White, [float][math]::Max(1, $Size / 12.0))
    $half = [int]($Size / 2)
    $marks = ($Index % 4) + 1
    for ($mark = 0; $mark -lt $marks; $mark++) {
        $offset = [int](($mark - ($marks - 1) / 2.0) * ($Size / ([math]::Max($marks, 2) + 2)))
        $graphics.DrawLine($pen, $half + $offset, [int]($Size * 0.3), $half + $offset, [int]($Size * 0.7))
    }
    $pen.Dispose()
    $brush.Dispose()
    $graphics.Dispose()
    return $bitmap
}

function Get-IconPixels([System.Drawing.Bitmap]$Bitmap) {
    $rect = New-Object System.Drawing.Rectangle(0, 0, $Bitmap.Width, $Bitmap.Height)
    $locked = $Bitmap.LockBits(
        $rect,
        [System.Drawing.Imaging.ImageLockMode]::ReadOnly,
        [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    try {
        $buffer = New-Object byte[] ($locked.Stride * $Bitmap.Height)
        [System.Runtime.InteropServices.Marshal]::Copy($locked.Scan0, $buffer, 0, $buffer.Length)
        return @{ Stride = $locked.Stride; Bytes = $buffer }
    }
    finally {
        $Bitmap.UnlockBits($locked)
    }
}

# 经典 ICO：ICONDIR + 每条目 BITMAPINFOHEADER + 32bpp XOR（自底向上）+ 1bpp AND 掩码。
function New-MultiSizeIco([int[]]$Sizes, [int]$Index, [string]$Path) {
    $images = @()
    foreach ($size in $Sizes) {
        $bitmap = New-IconBitmap -Size $size -Index $Index
        $pixels = Get-IconPixels -Bitmap $bitmap
        $bitmap.Dispose()

        $rowBytes = $size * 4
        $maskRowBytes = [int]([math]::Ceiling($size / 32.0) * 4)
        $maskBytes = New-Object byte[] ($maskRowBytes * $size)

        $stream = New-Object System.IO.MemoryStream
        $writer = New-Object System.IO.BinaryWriter($stream)
        $writer.Write([uint32]40)                   # biSize
        $writer.Write([int32]$size)                 # biWidth
        $writer.Write([int32]($size * 2))           # biHeight = XOR + AND
        $writer.Write([uint16]1)                    # biPlanes
        $writer.Write([uint16]32)                   # biBitCount
        $writer.Write([uint32]0)                    # biCompression = BI_RGB
        $writer.Write([uint32]($rowBytes * $size + $maskBytes.Length))
        $writer.Write([int32]0)
        $writer.Write([int32]0)
        $writer.Write([uint32]0)
        $writer.Write([uint32]0)
        for ($row = $size - 1; $row -ge 0; $row--) {
            $writer.Write($pixels.Bytes, $row * $pixels.Stride, $rowBytes)
        }
        $writer.Write($maskBytes, 0, $maskBytes.Length)
        $writer.Flush()
        $images += , @{ Size = $size; Data = $stream.ToArray() }
        $writer.Dispose()
        $stream.Dispose()
    }

    $out = New-Object System.IO.MemoryStream
    $w = New-Object System.IO.BinaryWriter($out)
    $w.Write([uint16]0)
    $w.Write([uint16]1)
    $w.Write([uint16]$images.Count)
    $offset = 6 + 16 * $images.Count
    foreach ($image in $images) {
        $dim = if ($image.Size -ge 256) { 0 } else { $image.Size }
        $w.Write([byte]$dim)
        $w.Write([byte]$dim)
        $w.Write([byte]0)
        $w.Write([byte]0)
        $w.Write([uint16]1)
        $w.Write([uint16]32)
        $w.Write([uint32]$image.Data.Length)
        $w.Write([uint32]$offset)
        $offset += $image.Data.Length
    }
    foreach ($image in $images) {
        $w.Write($image.Data, 0, $image.Data.Length)
    }
    $w.Flush()
    [System.IO.File]::WriteAllBytes($Path, $out.ToArray())
    $w.Dispose()
    $out.Dispose()
}

# ---- 部署插件 ----------------------------------------------------------------
$guestWasm = Join-Path $root 'tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm'
if (-not (Test-Path $guestWasm)) {
    Write-Host '未找到 guest-hello 产物，先构建 fixtures...'
    cargo run -q -p xtask fixtures
}

New-Item -ItemType Directory -Force -Path $pluginsRoot | Out-Null

for ($i = 1; $i -le $Plugins; $i++) {
    $id = 'accept{0:d2}' -f $i
    $dir = Join-Path $pluginsRoot $id
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $useIco = ($i % 2) -eq 1
    $iconName = if ($useIco) { 'icon.ico' } else { 'icon.png' }
    if ($useIco) {
        New-MultiSizeIco -Sizes @(16, 24, 32, 48) -Index $i -Path (Join-Path $dir $iconName)
    }
    else {
        $bitmap = New-IconBitmap -Size 64 -Index $i
        $bitmap.Save((Join-Path $dir $iconName), [System.Drawing.Imaging.ImageFormat]::Png)
        $bitmap.Dispose()
    }
    $manifest = [ordered]@{
        id           = $id
        displayName  = ('验收插件 {0:d2}（{1}）' -f $i, $iconName)
        version      = '1.0.0'
        icon         = $iconName
        kind         = 'wasm'
        capabilities = @()
        engines      = @{ deskmat = '0.1.0' }
    } | ConvertTo-Json -Depth 4
    Set-Content -Path (Join-Path $dir 'manifest.json') -Value $manifest -Encoding UTF8
    Copy-Item -LiteralPath $guestWasm -Destination (Join-Path $dir 'plugin.wasm') -Force
}

Write-Host ("=== 已部署 {0} 个验收插件到 {1} ===" -f $Plugins, $pluginsRoot)
Write-Host '  奇数号：多尺寸 .ico（16/24/32/48，验 LoadImageW 挑档位）'
Write-Host '  偶数号：单尺寸 .png（64×64，验 WIC 按请求边长重采样）'

# 主栏是整条竖列：栏厚 = 客户区高度；按 DPI 缩放后的图标 + 间距推算一列容量。
$iconEdge = [int][math]::Round(28 * $dpi / 96.0)
$pitch = $iconEdge + [int][math]::Round(8 * $dpi / 96.0)
$capacity = 1 + [int][math]::Floor([math]::Max(0, ($waBefore.Height - $iconEdge) / $pitch))
$expectOverflow = ($capacity -ge 2) -and ($Plugins -gt $capacity)
Write-Host ("  {0}% 下图标 {1}px、步距 {2}px、预计容量 {3} 格 → {4}" -f `
        $scalePercent, $iconEdge, $pitch, $capacity,
    $(if ($expectOverflow) { '应出现「更多」格（溢出分页）' } else { '不应出现「更多」格' }))
Write-Host ''

if ($NoLaunch) {
    Write-Host '已按 -NoLaunch 跳过启动。'
    return
}

# ---- 启动 + 几何核对 + 截图 + 优雅关闭 ----------------------------------------
$releaseExe = Join-Path $root 'target/release/deskmat.exe'
$debugExe = Join-Path $root 'target/debug/deskmat.exe'
$exe = @($releaseExe, $debugExe) |
    Where-Object { Test-Path $_ } |
    Sort-Object { (Get-Item $_).LastWriteTime } -Descending |
    Select-Object -First 1
# 旧二进制会把验收结论带偏（栏布局/图标通路都在演进）：源码比二进制新时先重编 debug。
$newestSource = Get-ChildItem (Join-Path $root 'crates') -Recurse -Filter *.rs |
    Sort-Object LastWriteTime -Descending |
    Select-Object -First 1
if (-not $exe -or (Get-Item $exe).LastWriteTime -lt $newestSource.LastWriteTime) {
    Write-Host ("现有二进制（{0}）比源码旧，先重新编译 debug..." -f $(if ($exe) { Split-Path -Leaf $exe } else { '无' }))
    cargo build -p deskmat-shell
    $exe = $debugExe
}
Write-Host ("使用二进制: {0}（{1}）" -f $exe, (Get-Item $exe).LastWriteTime)

$env:DESKMAT_LOG = 'debug'
Write-Host ("启动 DeskMat: {0}" -f $exe)
$process = Start-Process -FilePath $exe -PassThru
Start-Sleep -Seconds $WaitSeconds

# 找到主栏顶层窗口（标题 = app.window_title，宽度 = 栏厚），核对几何。
# 32 个插件要逐个编译 WASM 后才建窗，固定等待不够，这里轮询到窗口出现或超时。
$barWindow = [System.IntPtr]::Zero
$barRect = New-Object Win32.Acceptance+RECT
$callback = [Win32.Acceptance+EnumProc]{
    param($hwnd, $lparam)
    $text = New-Object System.Text.StringBuilder 256
    [void][Win32.Acceptance]::GetWindowTextW($hwnd, $text, 256)
    if ($text.ToString() -eq 'DeskMat') {
        $rect = New-Object Win32.Acceptance+RECT
        [void][Win32.Acceptance]::GetWindowRect($hwnd, [ref]$rect)
        # 建窗时先落一块初始占位矩形（高度很小），等 AppBar 定位后才铺满工作区；
        # 这里只认「宽度 = 栏厚且已铺满整列」的那个状态，避免抓到占位阶段的窗口。
        if (($rect.Right - $rect.Left) -eq $global:expectedThickness -and ($rect.Bottom - $rect.Top) -gt 300) {
            $global:barWindow = $hwnd
            $global:barRect = $rect
        }
    }
    return $true
}
$global:expectedThickness = $thickness
$deadline = (Get-Date).AddSeconds(240)
while (($barWindow -eq [System.IntPtr]::Zero) -and ((Get-Date) -lt $deadline) -and (-not $process.HasExited)) {
    [void][Win32.Acceptance]::EnumWindows($callback, [System.IntPtr]::Zero)
    if ($barWindow -eq [System.IntPtr]::Zero) {
        Start-Sleep -Milliseconds 500
    }
}

Write-Host '=== 主栏几何核对 ==='
if ($barWindow -eq [System.IntPtr]::Zero) {
    Write-Host ("[FAIL] 没找到宽度 {0}px 的主栏窗口" -f $thickness)
}
else {
    $winDpi = [Win32.Acceptance]::GetDpiForWindow($barWindow)
    $waAfter = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    $width = $barRect.Right - $barRect.Left
    $height = $barRect.Bottom - $barRect.Top
    $rightEdge = $barRect.Right
    Write-Host ("  窗口: ({0},{1}) {2}x{3}  DPI={4}" -f $barRect.Left, $barRect.Top, $width, $height, $winDpi)
    Write-Host ("  工作区: ({0},{1},{2},{3})" -f $waAfter.X, $waAfter.Y, $waAfter.Width, $waAfter.Height)
    $checks = @(
        @{ Name = '栏厚 = 48 × 缩放'; Ok = ($width -eq $thickness); Detail = "期望 $thickness，实测 $width" }
        @{ Name = '窗口 DPI = 系统 DPI'; Ok = ($winDpi -eq $dpi); Detail = "期望 $dpi，实测 $winDpi" }
        @{ Name = '贴住屏幕右缘'; Ok = ([math]::Abs($rightEdge - ($screenRect.X + $screenRect.Width)) -le 2); Detail = "窗口右缘 $rightEdge，屏幕右缘 $($screenRect.X + $screenRect.Width)" }
        @{ Name = '正占被让出的条带'; Ok = ([math]::Abs($barRect.Left - ($waAfter.X + $waAfter.Width)) -le 2); Detail = "窗口左缘 $($barRect.Left)，缩后工作区右缘 $($waAfter.X + $waAfter.Width)" }
        @{ Name = '纵向铺满工作区'; Ok = ([math]::Abs($barRect.Top - $waAfter.Y) -le 2 -and [math]::Abs($height - $waAfter.Height) -le 2); Detail = "顶 $($barRect.Top) 高 $height，工作区顶 $($waAfter.Y) 高 $($waAfter.Height)" }
    )
    foreach ($check in $checks) {
        $mark = if ($check.Ok) { 'PASS' } else { 'FAIL' }
        Write-Host ("  [{0}] {1}（{2}）" -f $mark, $check.Name, $check.Detail)
    }
}
Write-Host ''

if ($Capture) {
    # 栏体定位完成后编排层还要回推图标列，等一拍再强制重绘一次，避免截到空白条带。
    Start-Sleep -Seconds 2
    [void][Win32.Acceptance]::InvalidateRect($barWindow, [System.IntPtr]::Zero, $true)
    [void][Win32.Acceptance]::UpdateWindow($barWindow)
    Start-Sleep -Milliseconds 400

    $evidenceDir = Join-Path $root 'docs/acceptance'
    New-Item -ItemType Directory -Force -Path $evidenceDir | Out-Null
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    # 只截主栏本身（栏厚 + 少量邻域），不把桌面其他内容写进证据文件。
    $stripWidth = $thickness + 16
    $stripX = $screenRect.X + $screenRect.Width - $stripWidth
    $shot = New-Object System.Drawing.Bitmap($stripWidth, $waBefore.Height)
    $canvas = [System.Drawing.Graphics]::FromImage($shot)
    $canvas.CopyFromScreen(
        (New-Object System.Drawing.Point($stripX, $waBefore.Y)),
        [System.Drawing.Point]::Empty,
        (New-Object System.Drawing.Size($stripWidth, $waBefore.Height)))
    $canvas.Dispose()
    $shotPath = Join-Path $evidenceDir ("appbar-{0}.png" -f $stamp)
    $shot.Save($shotPath, [System.Drawing.Imaging.ImageFormat]::Png)

    # 全黑/全同色说明桌面没在渲染（远程会话断开、锁屏），此时截图不能当证据。
    $sample = 0
    $dark = 0
    for ($x = 0; $x -lt $stripWidth; $x += 7) {
        for ($y = 0; $y -lt $waBefore.Height; $y += 7) {
            $pixel = $shot.GetPixel($x, $y)
            $sample++
            if ($pixel.R -lt 24 -and $pixel.G -lt 24 -and $pixel.B -lt 24) { $dark++ }
        }
    }
    $shot.Dispose()
    $darkRatio = if ($sample -gt 0) { [math]::Round($dark * 100.0 / $sample, 1) } else { 0 }
    if ($darkRatio -ge 98) {
        Write-Host ("[WARN] 截图 {0}% 采样点为近黑：当前桌面没在渲染（远程会话断开/锁屏），这条截图不能当目视证据。" -f $darkRatio)
        Write-Host '       请在有可见桌面的会话里重跑 -Capture。'
    }
    else {
        Write-Host ("已截图: {0}（近黑占比 {1}%）" -f $shotPath, $darkRatio)
    }
    @(
        ("time={0}" -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'))
        ("dpi={0} scale={1}%" -f $dpi, $scalePercent)
        ("screens={0}" -f $screens.Count)
        ("workAreaBefore=({0},{1},{2},{3})" -f $waBefore.X, $waBefore.Y, $waBefore.Width, $waBefore.Height)
        ("thickness={0} plugins={1} expectOverflow={2}" -f $thickness, $Plugins, $expectOverflow)
        ("darkRatio={0}%" -f $darkRatio)
    ) | Set-Content -Path (Join-Path $evidenceDir ("appbar-{0}.txt" -f $stamp)) -Encoding UTF8
}

# 优雅关闭：WM_CLOSE 让窗口销毁 → 事件循环退出 → AppBar 撤销保留区。
if (-not $process.HasExited -and $barWindow -ne [System.IntPtr]::Zero) {
    [void][Win32.Acceptance]::PostMessageW($barWindow, 0x0010, [System.IntPtr]::Zero, [System.IntPtr]::Zero)
    $process | Wait-Process -Timeout 8 -ErrorAction SilentlyContinue
}
if (-not $process.HasExited) {
    Write-Host '[WARN] 优雅关闭超时，改为强杀；下次跑前注意陈旧 AppBar 保留区。'
    $process | Stop-Process -Force
}
else {
    Write-Host '已优雅关闭 DeskMat（AppBar 保留区随窗口销毁撤销）。'
}
