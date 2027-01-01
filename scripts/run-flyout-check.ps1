# 悬停浮层验收：鼠标停在主栏插件格上，栏体内侧要弹出「名称 / 状态 / 动作提示」小窗。
#
# 口径（docs/checklists/appbar-acceptance.md 的 U1 项）：
#   1. 停在插件格超过延迟后，`DeskMatFlyoutWindow` 出现且可见；
#   2. 浮层落在栏体内侧（右缘贴住栏体客户区左缘），不与栏体重叠；
#   3. 浮层带 `WS_EX_NOACTIVATE`（悬停时不抢用户当前窗口的焦点）；
#   4. 同一时刻只有一个浮层窗口（重复悬停复用同一句柄）；
#   5. 指针移开后浮层收起。
#
# 指针位置用探测法找「确实会弹浮层的格子」：栏体贴右缘且自动隐藏关闭时，
# 从栏体顶部往下逐格试，第一次弹出即为插件格（没有插件的机器会判 FAIL 并说明）。
#
# 退出码即结论；结束时关闭 DeskMat、恢复配置与指针位置。
[CmdletBinding()]
param(
    [string]$Exe,
    [string]$ConfigPath
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$failures = New-Object System.Collections.Generic.List[string]
$results = New-Object System.Collections.Generic.List[object]

function Add-Result([string]$Name, [bool]$Ok, [string]$Detail) {
    $results.Add([pscustomobject]@{ 检查项 = $Name; 结果 = if ($Ok) { 'PASS' } else { 'FAIL' }; 详情 = $Detail })
    if (-not $Ok) { $failures.Add($Name) }
}

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;

public class FlyoutCheck {
    public delegate bool EnumProc(IntPtr hwnd, IntPtr lparam);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }

    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr lparam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern int GetWindowLongW(IntPtr h, int index);

    static IntPtr FindByClass(string name, bool visibleOnly) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            var sb = new StringBuilder(128); GetClassNameW(h, sb, 128);
            if (sb.ToString() != name) return true;
            if (visibleOnly && !IsWindowVisible(h)) return true;
            found = h; return false;
        }, IntPtr.Zero);
        return found;
    }

    static int CountByClass(string name, bool visibleOnly) {
        int count = 0;
        EnumWindows((h, l) => {
            var sb = new StringBuilder(128); GetClassNameW(h, sb, 128);
            if (sb.ToString() != name) return true;
            if (visibleOnly && !IsWindowVisible(h)) return true;
            count++; return true;
        }, IntPtr.Zero);
        return count;
    }

    public static IntPtr FindBar() { return FindByClass("DeskMatBarWindow", true); }
    public static IntPtr FindFlyout() { return FindByClass("DeskMatFlyoutWindow", true); }
    public static int CountFlyouts() { return CountByClass("DeskMatFlyoutWindow", true); }

    public static string RectOf(IntPtr h) {
        RECT r; GetWindowRect(h, out r);
        return r.L + "," + r.T + "," + r.R + "," + r.B;
    }

    public static bool NoActivate(IntPtr h) {
        // WS_EX_NOACTIVATE = 0x08000000
        return (GetWindowLongW(h, -20) & 0x08000000) != 0;
    }

    public static int ScreenWidth() { return GetSystemMetrics(0); }
    public static int ScreenHeight() { return GetSystemMetrics(1); }
    public static void MovePointer(int x, int y) { SetCursorPos(x, y); }
    public static string Pointer() { POINT p; GetCursorPos(out p); return p.X + "," + p.Y; }
    public static void Close(IntPtr h) { PostMessageW(h, 0x0010, IntPtr.Zero, IntPtr.Zero); }
}
"@

function Wait-Until([scriptblock]$Condition, [int]$TimeoutMs) {
    $deadline = (Get-Date).AddMilliseconds($TimeoutMs)
    while ((Get-Date) -lt $deadline) {
        $value = & $Condition
        if ($value) { return $value }
        Start-Sleep -Milliseconds 100
    }
    return $null
}

function Resolve-Exe {
    if ($Exe -and (Test-Path -LiteralPath $Exe)) { return (Resolve-Path -LiteralPath $Exe).Path }
    $candidates = @(
        (Join-Path $root 'target\debug\deskmat.exe'),
        (Join-Path $root 'target\release\deskmat.exe')
    ) | Where-Object { Test-Path -LiteralPath $_ } | Sort-Object { (Get-Item -LiteralPath $_).LastWriteTime } -Descending
    if (-not $candidates) { throw '未找到 deskmat.exe，请先 cargo build -p deskmat-shell' }
    return $candidates[0]
}

[void][FlyoutCheck]::SetProcessDPIAware()

if (-not $ConfigPath) { $ConfigPath = Join-Path $env:LOCALAPPDATA 'DeskMat\config.json' }
$configBackup = $null
$configExisted = Test-Path -LiteralPath $ConfigPath
$pointerBackup = [FlyoutCheck]::Pointer()
$process = $null

try {
    # 关掉自动隐藏：栏体要一直贴右缘，指针才能停在格子上。
    if ($configExisted) {
        $configBackup = Get-Content -LiteralPath $ConfigPath -Raw
        $json = $configBackup | ConvertFrom-Json
    } else {
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $ConfigPath) | Out-Null
        $json = [pscustomobject]@{ version = 1; entries = [pscustomobject]@{} }
    }
    if (-not $json.PSObject.Properties['entries']) {
        $json | Add-Member -NotePropertyName entries -NotePropertyValue ([pscustomobject]@{})
    }
    $entries = $json.entries
    if (-not $entries.PSObject.Properties['bar.auto_hide']) {
        $entries | Add-Member -NotePropertyName 'bar.auto_hide' -NotePropertyValue 'false'
    } else {
        $entries.'bar.auto_hide' = 'false'
    }
    ($json | ConvertTo-Json -Depth 8) | Set-Content -LiteralPath $ConfigPath -Encoding utf8

    $exePath = Resolve-Exe
    Write-Host "验收产物: $exePath"

    $existing = Get-Process -Name deskmat -ErrorAction SilentlyContinue
    if ($existing) {
        $oldBar = [FlyoutCheck]::FindBar()
        if ($oldBar -ne [IntPtr]::Zero) { [FlyoutCheck]::Close($oldBar) } else { $existing | Stop-Process -ErrorAction SilentlyContinue }
        Start-Sleep -Seconds 2
    }

    # 指针先挪开，避免启动瞬间就悬停在栏上。
    [FlyoutCheck]::MovePointer([int]([FlyoutCheck]::ScreenWidth() / 2), [int]([FlyoutCheck]::ScreenHeight() / 2))
    $process = Start-Process -FilePath $exePath -PassThru
    $bar = Wait-Until { $h = [FlyoutCheck]::FindBar(); if ($h -ne [IntPtr]::Zero) { $h } else { $null } } 120000
    if (-not $bar) { throw '主栏未出现' }
    Start-Sleep -Milliseconds 800

    $barParts = ([FlyoutCheck]::RectOf($bar)) -split ','
    $barLeft = [int]$barParts[0]
    $barTop = [int]$barParts[1]
    $barRight = [int]$barParts[2]
    $barBottom = [int]$barParts[3]
    $barWidth = $barRight - $barLeft
    Write-Host "栏体矩形: $($barParts -join ',')（宽 $barWidth）"

    # 探测：沿栏体中线横向固定，纵向从「栏体中心」向两侧扩散。
    # 主栏整列是垂直居中的（Win11 任务栏口径），插件格通常在中心附近；
    # 从顶往下扫会漏掉居中列，因此这里以中点为首个探测点再向两端扩。
    $probeX = $barLeft + [int]($barWidth / 2)
    $barHeight = $barBottom - $barTop
    $mid = $barTop + [int]($barHeight / 2)
    $candidates = New-Object System.Collections.Generic.List[int]
    $candidates.Add($mid)
    for ($d = 8; $d -lt $barHeight; $d += 8) {
        if (($mid - $d) -gt ($barTop + 4)) { $candidates.Add($mid - $d) }
        if (($mid + $d) -lt ($barBottom - 4)) { $candidates.Add($mid + $d) }
    }
    $hit = $null
    foreach ($y in $candidates) {
        [FlyoutCheck]::MovePointer($probeX, $y)
        $found = Wait-Until { $h = [FlyoutCheck]::FindFlyout(); if ($h -ne [IntPtr]::Zero) { "$h" } else { $null } } 500
        if ($found) { $hit = [pscustomobject]@{ Y = $y; Handle = [IntPtr][int64]$found }; break }
    }

    Add-Result '悬停插件格弹出浮层' ($null -ne $hit) `
        $(if ($hit) { "指针 ($probeX,$($hit.Y))" } else { "沿栏体中线扫过 $($candidates.Count) 个位置都没有出现 DeskMatFlyoutWindow（该机器是否没有可用插件？）" })

    if ($hit) {
        Start-Sleep -Milliseconds 200
        $flyParts = ([FlyoutCheck]::RectOf($hit.Handle)) -split ','
        $flyLeft = [int]$flyParts[0]
        $flyTop = [int]$flyParts[1]
        $flyRight = [int]$flyParts[2]
        $flyBottom = [int]$flyParts[3]
        $flyWidth = $flyRight - $flyLeft
        $flyHeight = $flyBottom - $flyTop
        Write-Host "浮层矩形: $($flyParts -join ',')（$flyWidth x $flyHeight）"

        Add-Result '浮层落在栏体内侧且不重叠' `
            ($flyRight -le $barLeft -and $flyRight -ge ($barLeft - 64)) `
            "浮层右缘 $flyRight · 栏体左缘 $barLeft"

        Add-Result '浮层宽度与高度符合文本口径' `
            ($flyWidth -gt 60 -and $flyWidth -le 500 -and $flyHeight -ge 40 -and $flyHeight -le 200) `
            "实测 $flyWidth x $flyHeight（最大宽 280 逻辑像素按 DPI 放大）"

        Add-Result '浮层不抢焦点（WS_EX_NOACTIVATE）' `
            ([FlyoutCheck]::NoActivate($hit.Handle)) '扩展样式含 0x08000000'

        Add-Result '同一时刻只有一个浮层窗口' ([FlyoutCheck]::CountFlyouts() -eq 1) `
            "可见浮层数 $([FlyoutCheck]::CountFlyouts())"

        # 换格（同一栏体内再挪一格距）：句柄应复用，不新开窗口。
        # 只有 1 个插件时挪整格会离开格子（浮层应收起），因此这里在格内挪 24px 验证复用，
        # 并在详情里标明实际位移，避免「只有一个插件」的机器误判。
        $nextY = [math]::Min($hit.Y + 24, $barBottom - 4)
        [FlyoutCheck]::MovePointer($probeX, $nextY)
        Start-Sleep -Milliseconds 700
        $reused = [FlyoutCheck]::FindFlyout()
        Add-Result '悬停移动后复用同一浮层窗口' ($reused -eq $hit.Handle) `
            "原句柄 $($hit.Handle)，挪到 y=$nextY 后 $reused"
    }

    # 移开指针：浮层应收起（栏体不动，自动隐藏已关闭）。
    [FlyoutCheck]::MovePointer([int]([FlyoutCheck]::ScreenWidth() / 2), [int]([FlyoutCheck]::ScreenHeight() / 2))
    $gone = Wait-Until { if ([FlyoutCheck]::FindFlyout() -eq [IntPtr]::Zero) { 'hidden' } else { $null } } 3000
    Add-Result '指针移开后浮层收起' ($null -ne $gone) `
        $(if ($gone) { '3s 内不可见' } else { '移开 3s 后仍可见' })

    $bar2 = [FlyoutCheck]::FindBar()
    if ($bar2 -ne [IntPtr]::Zero) { [FlyoutCheck]::Close($bar2) }
}
finally {
    [FlyoutCheck]::MovePointer(([int]($pointerBackup -split ',')[0]), ([int]($pointerBackup -split ',')[1]))
    if ($configBackup) {
        Set-Content -LiteralPath $ConfigPath -Value $configBackup -NoNewline -Encoding utf8
        Write-Host '配置已恢复'
    } elseif (-not $configExisted) {
        Remove-Item -LiteralPath $ConfigPath -ErrorAction SilentlyContinue
        Write-Host '临时配置已删除'
    }
    Start-Sleep -Milliseconds 700
    if ($process -and -not $process.HasExited) { $process | Stop-Process -ErrorAction SilentlyContinue }
}

$results | Format-Table -AutoSize | Out-String | Write-Host
if ($failures.Count -gt 0) {
    Write-Host ("验收失败 {0} 项: {1}" -f $failures.Count, ($failures -join ', '))
    exit 1
}
Write-Host "悬停浮层验收全部通过（$($results.Count) 项）"
exit 0
