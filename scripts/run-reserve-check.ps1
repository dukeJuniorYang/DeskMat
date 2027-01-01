# 保留区稳定性验收：自动隐藏来回切换时，工作区宽度必须始终不变。
#
# 背景：早先实现在「收起」时把 AppBar 保留区从完整栏厚压成贴边细条，展开再恢复。
# 每次贴边都让工作区宽度摆动一次，系统随即向所有窗口广播位置变化，桌面上每个最大化
# 窗口都跟着重排——反复几次窗口尺寸就乱了。现在保留区恒定，收起只滑动窗口本身。
#
# 本脚本用真实进程 + 真实指针动作验证四条口径：
#   1. 临时把配置 `bar.auto_hide` 置为 true（结束后原样恢复）；
#   2. 启动 deskmat.exe，等主栏出现，记录工作区与屏宽、栏厚；
#   3. 断言：保留区宽 = 屏宽 − 栏厚、显示态贴住屏幕右缘、收起时滑出只剩细条；
#   4. 指针贴右缘 10 次、每次离开，逐轮记录工作区，断言自始至终不变；
#   5. 强杀进程，断言工作区在 1 秒内自动回到基线（不留僵尸保留区）；
#   6. 以 `--no-appbar` 预览模式启动，断言工作区与基线一致（调试期不占桌面）。
#
# 退出码即结论；结束时关闭 DeskMat、恢复配置与指针位置。
[CmdletBinding()]
param(
    [string]$Exe,
    [int]$Rounds = 10,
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

public class ReserveCheck {
    public delegate bool EnumProc(IntPtr hwnd, IntPtr lparam);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr lparam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool SystemParametersInfo(uint a, uint b, out RECT r, uint c);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);

    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }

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

    public static string WorkArea() {
        RECT r; SystemParametersInfo(0x0030, 0, out r, 0);
        return r.L + "," + r.T + "," + r.R + "," + r.B;
    }

    public static int ScreenWidth() { return GetSystemMetrics(0); }
    public static int ScreenHeight() { return GetSystemMetrics(1); }

    public static string BarRect(IntPtr bar) {
        RECT r; GetWindowRect(bar, out r);
        return r.L + "," + r.T + "," + r.R + "," + r.B;
    }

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

[void][ReserveCheck]::SetProcessDPIAware()

if (-not $ConfigPath) { $ConfigPath = Join-Path $env:LOCALAPPDATA 'DeskMat\config.json' }
$configBackup = $null
$configExisted = Test-Path -LiteralPath $ConfigPath

try {
    # 临时打开自动隐藏：只动这一个键，其余原样保留，结束时整份恢复。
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
        $entries | Add-Member -NotePropertyName 'bar.auto_hide' -NotePropertyValue 'true'
    } else {
        $entries.'bar.auto_hide' = 'true'
    }
    ($json | ConvertTo-Json -Depth 8) | Set-Content -LiteralPath $ConfigPath -Encoding utf8

    $exePath = Resolve-Exe
    Write-Host "验收产物: $exePath"
    Write-Host "配置: $ConfigPath（临时开启 bar.auto_hide）"

    $existing = Get-Process -Name deskmat -ErrorAction SilentlyContinue
    if ($existing) {
        $bar = [ReserveCheck]::FindBar()
        if ($bar -ne [IntPtr]::Zero) { [ReserveCheck]::Close($bar) }
        else { $existing | Stop-Process -ErrorAction SilentlyContinue }
        Start-Sleep -Seconds 2
    }

    $pointerBackup = [ReserveCheck]::Pointer()
    $screenW = [ReserveCheck]::ScreenWidth()
    $screenH = [ReserveCheck]::ScreenHeight()
    # DeskMat 未运行时的工作区：没有任何保留区，只有系统任务栏。
    $baseline = [ReserveCheck]::WorkArea()

    $process = Start-Process -FilePath $exePath -PassThru
    $bar = Wait-Until { $h = [ReserveCheck]::FindBar(); if ($h -ne [IntPtr]::Zero) { $h } else { $null } } 120000
    Add-Result '主栏出现' ($null -ne $bar) $(if ($bar) { "pid=$($process.Id)" } else { '等不到 DeskMatBarWindow' })
    if (-not $bar) { throw '主栏未出现' }

    # 自动隐藏开启后，指针不在栏内时栏体会立刻收起；栏厚从隐藏态矩形取更稳妥。
    $work0 = [ReserveCheck]::WorkArea()
    $barRect = [ReserveCheck]::BarRect($bar)
    $barParts = $barRect -split ','
    $thickness = [int]$barParts[2] - [int]$barParts[0]
    # 收起后留在屏幕右缘的细条：2 逻辑像素按栏厚比换算成物理像素（150% → 3）。
    $stripPhysical = [int][math]::Round(2 * ($thickness / 48.0))
    $workParts = $work0 -split ','
    $workW = [int]$workParts[2] - [int]$workParts[0]

    Add-Result '保留区宽度等于屏宽减栏厚' ($workW -eq ($screenW - $thickness)) `
        "工作区宽 $workW · 屏宽 $screenW · 栏厚 $thickness"

    # 贴边唤出后为「显示态」：栏体右缘应与屏幕右缘重合。
    $edgeX = $screenW - 1
    $midY = [int]($screenH / 2)
    $midX = [int]($screenW / 2)
    [ReserveCheck]::MovePointer($edgeX, $midY)
    $shown = Wait-Until {
        $r = ([ReserveCheck]::BarRect($bar)) -split ','
        if ([int]$r[2] -eq $screenW) { $r } else { $null }
    } 3000
    Add-Result '显示态栏体贴住屏幕右缘' ($null -ne $shown) `
        $(if ($shown) { "栏体右缘 $($shown[2]) · 屏宽 $screenW（左缘 $($shown[0])）" } else { "栏体右缘 $((([ReserveCheck]::BarRect($bar)) -split ',')[2]) · 屏宽 $screenW" })

    # 指针离开后应滑出屏幕，只剩细条。
    [ReserveCheck]::MovePointer($midX, $midY)
    $hidden = Wait-Until {
        $r = ([ReserveCheck]::BarRect($bar)) -split ','
        if ([int]$r[0] -ge ($screenW - $stripPhysical - 1) -and [int]$r[2] -gt $screenW) { $r } else { $null }
    } 3000
    $sawHidden = $null -ne $hidden
    Add-Result '收起时栏体滑出屏幕（仅留细条）' $sawHidden `
        $(if ($sawHidden) { "栏体左缘 $($hidden[0])（期望 $($screenW - $stripPhysical)），右缘越过屏幕 $($hidden[2])" } else { "未观察到滑动，当前栏体 $(($([ReserveCheck]::BarRect($bar))))；检查自动隐藏是否真正生效" })

    # 贴边唤出 → 离开收起，来回 $Rounds 轮，逐轮核对工作区。
    $drift = New-Object System.Collections.Generic.List[string]

    for ($i = 1; $i -le $Rounds; $i++) {
        [ReserveCheck]::MovePointer($edgeX, $midY)
        Start-Sleep -Milliseconds 900
        $workIn = [ReserveCheck]::WorkArea()
        if ($workIn -ne $work0) { $drift.Add("第 $i 轮贴边后=$workIn") }

        [ReserveCheck]::MovePointer($midX, $midY)
        Start-Sleep -Milliseconds 1400
        $workOut = [ReserveCheck]::WorkArea()
        if ($workOut -ne $work0) { $drift.Add("第 $i 轮离开后=$workOut") }
    }

    Add-Result "贴边 $Rounds 轮工作区不变" ($drift.Count -eq 0) `
        $(if ($drift.Count -eq 0) { "始终为 $work0" } else { ($drift | Select-Object -First 3) -join '; ' })

    # 强杀（不走 WM_CLOSE、不给 ABM_REMOVE 机会）：系统应在窗口销毁后撤销保留区。
    $process | Stop-Process -Force -ErrorAction SilentlyContinue
    $restored = Wait-Until {
        $now = [ReserveCheck]::WorkArea()
        if ($now -eq $baseline) { $now } else { $null }
    } 1500
    Add-Result '强杀后工作区自动恢复' ($null -ne $restored) `
        $(if ($restored) { "回到基线 $baseline（未留僵尸保留区）" } else { "1.5s 内未回到基线 $baseline，当前 $([ReserveCheck]::WorkArea())" })

    # 预览模式（`--no-appbar`）：界面照常出现，但不注册保留区，桌面工作区不变。
    # 这里把自动隐藏关掉，看的是「贴右缘的完整栏体」，避免收起态干扰几何断言。
    $entries.'bar.auto_hide' = 'false'
    ($json | ConvertTo-Json -Depth 8) | Set-Content -LiteralPath $ConfigPath -Encoding utf8
    $preview = Start-Process -FilePath $exePath -ArgumentList '--no-appbar' -PassThru
    $previewBar = Wait-Until { $h = [ReserveCheck]::FindBar(); if ($h -ne [IntPtr]::Zero) { $h } else { $null } } 120000
    Start-Sleep -Milliseconds 600
    $previewWork = [ReserveCheck]::WorkArea()
    Add-Result '预览模式不占用桌面（--no-appbar）' ($null -ne $previewBar -and $previewWork -eq $baseline) `
        $(if ($null -eq $previewBar) { '预览进程未出现主栏' } else { "主栏已出现 · 工作区 $previewWork（基线 $baseline）" })
    if ($previewBar -ne [IntPtr]::Zero) {
        $previewRect = ([ReserveCheck]::BarRect($previewBar)) -split ','
        $previewThickness = [int]$previewRect[2] - [int]$previewRect[0]
        Add-Result '预览模式栏体仍贴屏幕右缘' ([int]$previewRect[2] -eq $screenW) `
            "栏体右缘 $($previewRect[2]) · 屏宽 $screenW · 栏厚 $previewThickness"
        [ReserveCheck]::Close($previewBar)
    }
    Start-Sleep -Milliseconds 700
    if (-not $preview.HasExited) { $preview | Stop-Process -ErrorAction SilentlyContinue }

    [ReserveCheck]::MovePointer(([int]($pointerBackup -split ',')[0]), ([int]($pointerBackup -split ',')[1]))
}
finally {
    if ($configBackup) {
        Set-Content -LiteralPath $ConfigPath -Value $configBackup -NoNewline -Encoding utf8
        Write-Host '配置已恢复'
    } elseif (-not $configExisted) {
        Remove-Item -LiteralPath $ConfigPath -ErrorAction SilentlyContinue
        Write-Host '临时配置已删除'
    }
}

$results | Format-Table -AutoSize | Out-String | Write-Host
if ($failures.Count -gt 0) {
    Write-Host ("验收失败 {0} 项: {1}" -f $failures.Count, ($failures -join ', '))
    exit 1
}
Write-Host "保留区稳定性验收全部通过（$($results.Count) 项）"
exit 0
