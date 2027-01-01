# 主栏自动隐藏真机验收：贴边唤出 / 延迟收起 / 边条保留 / 保留区收窄。
#
# 判据来自 core/autohide.rs 的口径（150% DPI 下物理像素）：
#   HIDE_DELAY_MS   = 400ms      指针离开栏体后先等这么久
#   STRIP_LOGICAL   = 2          隐藏后留在屏幕右缘的边条（150% → 3 物理像素）
#   SLIDE_STEP_LOGICAL = 5       每帧滑动 5 逻辑像素，整栏约 300ms 滑完
#
# 用法：
#   pwsh scripts/run-autohide-check.ps1               # 全流程（自动开关配置、启动、验收、还原）
#   pwsh scripts/run-autohide-check.ps1 -NoLaunch     # 只验收已在运行的实例（需已开 bar.auto_hide）
#   pwsh scripts/run-autohide-check.ps1 -KeepRunning  # 验完不关闭，留着目视

[CmdletBinding()]
param(
    [switch]$NoLaunch,
    [switch]$KeepRunning,
    [int]$WaitSeconds = 90,
    [string]$CaptureDir = (Join-Path $PSScriptRoot '..\artifacts\autohide')
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$configPath = Join-Path $env:LOCALAPPDATA 'DeskMat\config.json'
$failures = 0
$results = [System.Collections.Generic.List[object]]::new()

function Add-Result {
    param([string]$Name, [bool]$Ok, [string]$Detail)
    $script:results.Add([pscustomobject]@{ 检查项 = $Name; 结果 = $(if ($Ok) { 'PASS' } else { 'FAIL' }); 实测 = $Detail })
    if (-not $Ok) { $script:failures++ }
}

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;

public class Ah {
    public delegate bool EnumProc(IntPtr h, IntPtr l);

    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
    [DllImport("user32.dll")] public static extern bool SystemParametersInfoW(uint action, uint param, out RECT rect, uint winIni);

    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    public static IntPtr FindBar() {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            var sb = new StringBuilder(256);
            GetClassNameW(h, sb, 256);
            if (sb.ToString() == "DeskMatBarWindow" && IsWindowVisible(h)) { found = h; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static RECT WorkArea() {
        RECT r;
        SystemParametersInfoW(0x0030, 0, out r, 0); // SPI_GETWORKAREA
        return r;
    }
}
"@

[void][Ah]::SetProcessDpiAwarenessContext([IntPtr](-4))

$screenW = [Ah]::GetSystemMetrics(0)
$screenH = [Ah]::GetSystemMetrics(1)
$thickness = [int](48 * ($screenW / $screenW) * 1)  # 占位，下面按实际窗口宽重取

function Get-BarRect {
    $h = [Ah]::FindBar()
    if ($h -eq [IntPtr]::Zero) { return $null }
    $r = New-Object Ah+RECT
    [void][Ah]::GetWindowRect($h, [ref]$r)
    [pscustomobject]@{ Handle = $h; Left = $r.Left; Right = $r.Right; Top = $r.Top; Bottom = $r.Bottom; Width = $r.Right - $r.Left }
}

function Wait-Until {
    param([scriptblock]$Condition, [int]$TimeoutMs = 3000)
    $deadline = (Get-Date).AddMilliseconds($TimeoutMs)
    while ((Get-Date) -lt $deadline) {
        if (& $Condition) { return $true }
        Start-Sleep -Milliseconds 50
    }
    return $false
}

$originalConfig = $null
if (-not $NoLaunch) {
    if (-not (Test-Path $configPath)) { throw "找不到配置文件：$configPath（先启动一次 DeskMat 生成基线配置）" }
    $originalConfig = Get-Content $configPath -Raw
    $cfg = $originalConfig | ConvertFrom-Json
    $cfg.entries | Add-Member -NotePropertyName 'bar.auto_hide' -NotePropertyValue 'true' -Force
    ($cfg | ConvertTo-Json -Depth 6) | Set-Content $configPath -Encoding utf8

    # 关掉可能残留的实例，避免两个进程抢 AppBar 保留区。
    $existing = Get-BarRect
    if ($existing) { [void][Ah]::PostMessageW($existing.Handle, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero); Start-Sleep -Seconds 2 }
    Get-Process deskmat -ErrorAction SilentlyContinue | ForEach-Object { $_.Kill(); Start-Sleep -Milliseconds 300 }

    $exe = Join-Path $root 'target\debug\deskmat.exe'
    if (-not (Test-Path $exe)) { throw "找不到 $exe，先 cargo build -p deskmat-shell --offline" }
    Start-Process -FilePath $exe -WorkingDirectory $root | Out-Null
}

# 等主栏出现
$appeared = Wait-Until -Condition { $null -ne (Get-BarRect) } -TimeoutMs ($WaitSeconds * 1000)
if (-not $appeared) { Add-Result '主栏出现' $false "等待 ${WaitSeconds}s 未见 DeskMatBarWindow"; $failures = 99 }
else { Add-Result '主栏出现' $true 'DeskMatBarWindow 可见' }

if ($failures -lt 99) {
    $shown = Get-BarRect
    $thickness = $shown.Width
    $stripPhysical = [int][math]::Round(2 * ($thickness / 48.0))
    $hiddenLeft = $screenW - $stripPhysical
    $shownLeft = $screenW - $thickness

    # 收起后的静止态：指针放屏幕中央，等「400ms 延迟 + 滑动 + 余量」。
    [void][Ah]::SetCursorPos([int]($screenW / 2), [int]($screenH / 2))
    Start-Sleep -Milliseconds 1400
    $hidden = Get-BarRect
    $okHiddenGeometry = ($null -ne $hidden) -and ([math]::Abs($hidden.Left - $hiddenLeft) -le 2)
    Add-Result '隐藏后只剩边条' $okHiddenGeometry ("bar left={0}（期望 {1}，栏厚 {2}，边条 {3}）" -f $hidden.Left, $hiddenLeft, $thickness, $stripPhysical)

    $wa = [Ah]::WorkArea()
    $okHiddenReserve = ([math]::Abs($wa.Right - $hiddenLeft) -le 2)
    Add-Result '隐藏时保留区收窄' $okHiddenReserve ("工作区右缘={0}（期望 {1}）" -f $wa.Right, $hiddenLeft)

    if (Test-Path $CaptureDir) { } else { New-Item -ItemType Directory -Force -Path $CaptureDir | Out-Null }
    Add-Type -AssemblyName System.Drawing
    function Save-Strip([string]$Name, [int]$height) {
        $bmp = New-Object System.Drawing.Bitmap 96, $height
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $g.CopyFromScreen($screenW - 96, [int](($screenH - $height) / 2), 0, 0, (New-Object System.Drawing.Size 96, $height))
        $g.Dispose()
        $bmp.Save((Join-Path $CaptureDir $Name), [System.Drawing.Imaging.ImageFormat]::Png)
        $bmp.Dispose()
    }
    Save-Strip 'hidden-strip.png' 160

    # 贴边唤出：指针移到屏幕右缘 1px，等它开始动（任务栏是「碰到就走」，滑完约 250ms）。
    [void][Ah]::SetCursorPos($screenW - 1, [int]($screenH / 2))
    $started = Wait-Until -TimeoutMs 400 -Condition {
        $r = Get-BarRect
        ($null -ne $r) -and ($r.Left -lt ($hidden.Left - 1))
    }
    $movedAtAll = $started
    Add-Result '贴边立刻开始滑出' $movedAtAll ("400ms 内开始滑动，当前 left={0}（隐藏态 {1}）" -f (Get-BarRect).Left, $hidden.Left)

    Start-Sleep -Milliseconds 600
    $revealed = Get-BarRect
    $okShownGeometry = ($null -ne $revealed) -and ([math]::Abs($revealed.Left - $shownLeft) -le 2)
    Add-Result '滑出后完整占位' $okShownGeometry ("left={0}（期望 {1}）" -f $revealed.Left, $shownLeft)

    $waShown = [Ah]::WorkArea()
    $okShownReserve = ([math]::Abs($waShown.Right - $shownLeft) -le 2)
    Add-Result '展开时保留区恢复' $okShownReserve ("工作区右缘={0}（期望 {1}）" -f $waShown.Right, $shownLeft)
    Save-Strip 'revealed-bar.png' ($thickness + 24)

    # 延迟收起：指针移开，400ms 之前不应开始滑走。
    [void][Ah]::SetCursorPos([int]($screenW / 2), [int]($screenH / 2))
    Start-Sleep -Milliseconds 250
    $beforeDelay = Get-BarRect
    $stillShown = ($null -ne $beforeDelay) -and ([math]::Abs($beforeDelay.Left - $shownLeft) -le 2)
    Add-Result '400ms 内不收起' $stillShown ("250ms 时 left={0}（应仍为 {1}）" -f $beforeDelay.Left, $shownLeft)

    Start-Sleep -Milliseconds 1400
    $hiddenAgain = Get-BarRect
    $okHiddenAgain = ($null -ne $hiddenAgain) -and ([math]::Abs($hiddenAgain.Left - $hiddenLeft) -le 2)
    Add-Result '延迟后自动收起' $okHiddenAgain ("left={0}（期望 {1}）" -f $hiddenAgain.Left, $hiddenLeft)
}

# 还原配置
if ($null -ne $originalConfig) {
    Set-Content $configPath $originalConfig -Encoding utf8
}

if (-not $KeepRunning -and -not $NoLaunch) {
    $bar = Get-BarRect
    if ($bar) { [void][Ah]::PostMessageW($bar.Handle, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero); Start-Sleep -Seconds 2 }
    Get-Process deskmat -ErrorAction SilentlyContinue | ForEach-Object { $_.Kill() }
}

$results | Format-Table -AutoSize | Out-String | Write-Output
$summary = "自动隐藏验收：{0} 项通过 / {1} 项失败（截图：{2}）" -f ($results.Count - $failures), $failures, $CaptureDir
Write-Output $summary
if ($failures -gt 0) { exit 1 }
