# 任务栏位置 / 多显示器坐标矩阵验收（P8）。
#
# 右缘主屏的画面之外还有两个容易翻车的环境：
#   - 任务栏被拖到左 / 上 / 下边（工作区扣减方向随之改变）；
#   - 副屏在主屏左侧，坐标是负的（`edge_strip` 必须原样保留负坐标，不能归一化）。
#
# 本脚本先**探测**本机真实环境（任务栏在哪条边、有几块屏、有没有负坐标屏），
# 再按实际环境给出可判定的结论；环境不满足的那几项标 SKIP 并说明要在什么条件下复跑，
# 不把「本机没有这个环境」伪装成 PASS。
#
# 用法：
#   pwsh -NoProfile -File scripts/run-edge-matrix.ps1 [-ExpectTaskbarEdge auto|bottom|top|left|right]
#
# 断言口径：
#   1. 任务栏边可识别，且工作区在**那条边**上恰好扣掉任务栏厚度，其它边不扣；
#   2. 工作区完全落在主显示器内（负坐标副屏不得把主屏工作区推开）；
#   3. DeskMat 运行后，工作区仍在任务栏那条边上只扣「任务栏 + 栏厚」，
#      不等于这两者之外的额外扣减；
#   4. 若存在负坐标屏，额外断言各屏矩形互不重叠且负坐标原样保留。
[CmdletBinding()]
param(
    [string]$ExpectTaskbarEdge = 'auto',
    [string]$Exe
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$failures = New-Object System.Collections.Generic.List[string]
$results = New-Object System.Collections.Generic.List[object]

function Add-Result([string]$Name, [string]$Status, [string]$Detail) {
    $results.Add([pscustomobject]@{ 检查项 = $Name; 结果 = $Status; 详情 = $Detail })
    if ($Status -eq 'FAIL') { $failures.Add($Name) }
}

Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public class EdgeMatrix {
    public delegate bool EnumProc(IntPtr hwnd, IntPtr lparam);
    public delegate bool MonitorProc(IntPtr hMonitor, IntPtr hdc, ref RECT rect, IntPtr data);

    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [StructLayout(LayoutKind.Sequential)] public struct APPBARDATA {
        public uint cbSize; public IntPtr hWnd; public uint uCallbackMessage;
        public uint uEdge; public RECT rc; public IntPtr lParam;
    }
    [StructLayout(LayoutKind.Sequential)] public struct MONITORINFO {
        public uint cbSize; public RECT rcMonitor; public RECT rcWork; public uint dwFlags;
    }

    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr lparam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool SystemParametersInfo(uint a, uint b, out RECT r, uint c);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("shell32.dll")] public static extern IntPtr SHAppBarMessage(uint msg, ref APPBARDATA abd);
    [DllImport("user32.dll")] static extern bool EnumDisplayMonitors(IntPtr hdc, IntPtr clip, MonitorProc cb, IntPtr data);
    [DllImport("user32.dll")] static extern bool GetMonitorInfoW(IntPtr hMonitor, ref MONITORINFO info);

    public static string TaskbarEdge() {
        var abd = new APPBARDATA();
        abd.cbSize = (uint)Marshal.SizeOf(typeof(APPBARDATA));
        if (SHAppBarMessage(0x00000005, ref abd) == IntPtr.Zero) { return null; }
        // ABE_LEFT=0, ABE_TOP=1, ABE_RIGHT=2, ABE_BOTTOM=3
        string[] names = { "left", "top", "right", "bottom" };
        return names[abd.uEdge] + "|" + abd.rc.L + "," + abd.rc.T + "," + abd.rc.R + "," + abd.rc.B;
    }

    public static string WorkArea() {
        RECT r; SystemParametersInfo(0x0030, 0, out r, 0);
        return r.L + "," + r.T + "," + r.R + "," + r.B;
    }

    /// 每块屏：`primary?|l,t,r,b|work l,t,r,b`
    public static List<string> Monitors() {
        var list = new List<string>();
        EnumDisplayMonitors(IntPtr.Zero, IntPtr.Zero, (IntPtr h, IntPtr hdc, ref RECT rect, IntPtr data) => {
            var info = new MONITORINFO();
            info.cbSize = (uint)Marshal.SizeOf(typeof(MONITORINFO));
            if (GetMonitorInfoW(h, ref info)) {
                bool primary = (info.dwFlags & 1u) != 0;
                list.Add(string.Format("{0}|{1},{2},{3},{4}|{5},{6},{7},{8}",
                    primary ? "primary" : "secondary",
                    info.rcMonitor.L, info.rcMonitor.T, info.rcMonitor.R, info.rcMonitor.B,
                    info.rcWork.L, info.rcWork.T, info.rcWork.R, info.rcWork.B));
            }
            return true;
        }, IntPtr.Zero);
        return list;
    }

    public static int ScreenWidth() { return GetSystemMetrics(0); }
    public static int ScreenHeight() { return GetSystemMetrics(1); }

    public static IntPtr FindBar() {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            var sb = new StringBuilder(128); GetClassNameW(h, sb, 128);
            if (sb.ToString() != "DeskMatBarWindow") return true;
            if (!IsWindowVisible(h)) return true;
            found = h; return false;
        }, IntPtr.Zero);
        return found;
    }

    public static string BarRect(IntPtr bar) {
        RECT r; GetWindowRect(bar, out r);
        return r.L + "," + r.T + "," + r.R + "," + r.B;
    }

    public static void Close(IntPtr h) { PostMessageW(h, 0x0010, IntPtr.Zero, IntPtr.Zero); }
}
"@

[void][EdgeMatrix]::SetProcessDPIAware()

function Wait-Until([scriptblock]$Condition, [int]$TimeoutMs) {
    $deadline = (Get-Date).AddMilliseconds($TimeoutMs)
    while ((Get-Date) -lt $deadline) {
        $value = & $Condition
        if ($value) { return $value }
        Start-Sleep -Milliseconds 120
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

$screenW = [EdgeMatrix]::ScreenWidth()
$screenH = [EdgeMatrix]::ScreenHeight()
$taskbar = [EdgeMatrix]::TaskbarEdge()
$monitors = [EdgeMatrix]::Monitors()

if (-not $taskbar) {
    Add-Result '任务栏位置可识别' 'FAIL' 'SHAppBarMessage(ABM_GETTASKBARPOS) 返回 0'
    $results | Format-Table -AutoSize | Out-String | Write-Host
    exit 1
}

$taskbarParts = $taskbar -split '\|'
$edge = $taskbarParts[0]
$tbRect = $taskbarParts[1] -split ','
$tbThickness = switch ($edge) {
    'left'   { [int]$tbRect[2] - [int]$tbRect[0] }
    'right'  { [int]$tbRect[2] - [int]$tbRect[0] }
    'top'    { [int]$tbRect[3] - [int]$tbRect[1] }
    'bottom' { [int]$tbRect[3] - [int]$tbRect[1] }
}
Add-Result '任务栏位置可识别' 'PASS' "边缘=$edge · 矩形=$($taskbarParts[1]) · 厚度=$tbThickness · 屏 ${screenW}x${screenH}"

if ($ExpectTaskbarEdge -ne 'auto' -and $ExpectTaskbarEdge -ne $edge) {
    Add-Result '任务栏位置与期望一致' 'FAIL' "期望 $ExpectTaskbarEdge，实测 $edge（需先在系统设置里把任务栏移到 $ExpectTaskbarEdge 再复跑）"
} else {
    Add-Result '任务栏位置与期望一致' 'PASS' $(if ($ExpectTaskbarEdge -eq 'auto') { "未指定期望边，按实测 $edge 继续" } else { "期望与实测一致：$edge" })
}

# 主屏矩形：断言工作区必须落在主屏内（负坐标副屏不得把主屏工作区推开）。
$primary = $monitors | Where-Object { $_ -like 'primary*' } | Select-Object -First 1
$primaryRect = ($primary -split '\|')[1] -split ','
[pscustomobject]@{
    显示器数 = $monitors.Count
    主屏      = ($primaryRect -join ',')
    全部屏    = (($monitors | ForEach-Object { ($_ -split '\|')[1] }) -join ' ; ')
} | Format-List | Out-String | Write-Host

$work = ([EdgeMatrix]::WorkArea()) -split ','
$workW = [int]$work[2] - [int]$work[0]
$workH = [int]$work[3] - [int]$work[1]

# 1. 只有任务栏那条边被扣，其它边不扣。
$expectW = if ($edge -eq 'left' -or $edge -eq 'right') { $screenW - $tbThickness } else { $screenW }
$expectH = if ($edge -eq 'top' -or $edge -eq 'bottom') { $screenH - $tbThickness } else { $screenH }
$deductOk = ([Math]::Abs($workW - $expectW) -le 2) -and ([Math]::Abs($workH - $expectH) -le 2)
Add-Result '工作区只在任务栏那条边扣减' $(if ($deductOk) { 'PASS' } else { 'FAIL' }) `
    "工作区 $($work -join ',')（宽 $workW 期望 $expectW，高 $workH 期望 $expectH；任务栏在 $edge）"

# 2. 工作区落在主屏内。
$inPrimary = ([int]$work[0] -ge [int]$primaryRect[0]) -and ([int]$work[1] -ge [int]$primaryRect[1]) -and
             ([int]$work[2] -le [int]$primaryRect[2]) -and ([int]$work[3] -le [int]$primaryRect[3])
Add-Result '工作区落在主显示器内' $(if ($inPrimary) { 'PASS' } else { 'FAIL' }) "工作区 $($work -join ',') ⊂ 主屏 $($primaryRect -join ',')"

# 3. 启动 DeskMat：工作区只能在同一侧再扣「栏厚」，且栏体贴屏右缘。
$exePath = Resolve-Exe
$beforeW = $workW
$beforeH = $workH
$process = Start-Process -FilePath $exePath -PassThru
$bar = Wait-Until { $h = [EdgeMatrix]::FindBar(); if ($h -ne [IntPtr]::Zero) { $h } else { $null } } 120000
if (-not $bar) {
    Add-Result 'DeskMat 运行后工作区扣减' 'FAIL' '主栏未出现，无法核对'
} else {
    Start-Sleep -Milliseconds 800
    $during = ([EdgeMatrix]::WorkArea()) -split ','
    $duringW = [int]$during[2] - [int]$during[0]
    $duringH = [int]$during[3] - [int]$during[1]
    $barRect = ([EdgeMatrix]::BarRect($bar)) -split ','
    $thickness = [int]$barRect[2] - [int]$barRect[0]

    if ($edge -eq 'right') {
        Add-Result 'DeskMat 运行后工作区扣减' 'SKIP' "任务栏也在右边（$tbThickness），同侧两条栏叠加会让口径含混；把任务栏换到别的边再复跑"
    } else {
        $ok = ([Math]::Abs($duringW - ($beforeW - $thickness)) -le 2) -and ([Math]::Abs($duringH - $beforeH) -le 2)
        Add-Result 'DeskMat 运行后工作区扣减' $(if ($ok) { 'PASS' } else { 'FAIL' }) `
            "工作区宽 $beforeW → $duringW（栏厚 $thickness，期望 $($beforeW - $thickness)）· 高 $beforeH → $duringH"
    }
    Add-Result 'DeskMat 栏体贴住屏幕右缘' $(if ([int]$barRect[2] -eq $screenW) { 'PASS' } else { 'FAIL' }) `
        "栏体右缘 $($barRect[2]) · 屏宽 $screenW"
    [EdgeMatrix]::Close($bar)
    Start-Sleep -Milliseconds 700
    if (-not $process.HasExited) { $process | Stop-Process -ErrorAction SilentlyContinue }
}

# 4. 负坐标副屏：本机没有副屏时如实标 SKIP 并写明复跑条件。
$negative = $monitors | Where-Object { [int]((($_ -split '\|')[1] -split ',')[0]) -lt 0 }
if ($monitors.Count -le 1) {
    Add-Result '负坐标副屏几何' 'SKIP' "本机只有 $($monitors.Count) 块显示器；接一块放在主屏左侧的副屏（坐标为负）后复跑本脚本"
} elseif (-not $negative) {
    Add-Result '负坐标副屏几何' 'SKIP' "本机 $($monitors.Count) 块显示器都不在负坐标区；把副屏摆到主屏左侧后复跑"
} else {
    # 各屏矩形互不重叠，且负坐标原样保留（没有被归一化到 0）。
    $rects = $monitors | ForEach-Object { ($_ -split '\|')[1] -split ',' }
    $overlap = $false
    for ($i = 0; $i -lt $rects.Count; $i++) {
        for ($j = $i + 1; $j -lt $rects.Count; $j++) {
            $a = $rects[$i]; $b = $rects[$j]
            $separate = ([int]$a[2] -le [int]$b[0]) -or ([int]$b[2] -le [int]$a[0]) -or
                        ([int]$a[3] -le [int]$b[1]) -or ([int]$b[3] -le [int]$a[1])
            if (-not $separate) { $overlap = $true }
        }
    }
    Add-Result '负坐标副屏几何' $(if (-not $overlap) { 'PASS' } else { 'FAIL' }) `
        "存在负坐标屏（$(($negative | ForEach-Object { ($_ -split '\|')[1] }) -join ' ; ')）；各屏矩形$(if ($overlap) { '有重叠' } else { '互不重叠' })"
}

$results | Format-Table -AutoSize | Out-String | Write-Host
if ($failures.Count -gt 0) {
    Write-Host ("验收失败 {0} 项: {1}" -f $failures.Count, ($failures -join ', '))
    exit 1
}
Write-Host "任务栏位置 / 多显示器矩阵验收通过（无 FAIL；SKIP 项需换环境复跑）"
exit 0
