# 命令行按钮真机验收：设置面板「打开命令行」按需显示 / 隐藏控制台。
#
# 全程用真实进程 + 真实窗口，不改任何配置（未配置时走默认 `powershell.exe -NoLogo -NoExit`）：
#   1. 启动 deskmat.exe，右键主栏打开设置面板；
#   2. 在面板里按控件文字找到「打开命令行」按钮，向面板投递同一条 WM_COMMAND（等同点击）；
#   3. 期望：出现一个控制台窗口，且被拉起的命令行进程存活；
#   4. 再点一次：控制台窗口不可见，但命令行进程仍存活（隐藏而不退出）；
#   5. 第三次点击：同一个控制台窗口重新可见。
#
# 退出码即是否全部通过；结束时关闭 DeskMat 并结束本次拉起的命令行进程。
[CmdletBinding()]
param(
    [string]$Exe,
    [switch]$KeepRunning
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
using System.Collections.Generic;

public class ConsoleCheck {
    public delegate bool EnumProc(IntPtr hwnd, IntPtr lparam);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr lparam);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, EnumProc cb, IntPtr lparam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindow(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr h);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();

    const uint WM_CLOSE = 0x0010;
    const uint WM_RBUTTONUP = 0x0205;
    const uint WM_COMMAND = 0x0111;

    public static string ClassOf(IntPtr h) {
        var sb = new StringBuilder(256); GetClassNameW(h, sb, 256); return sb.ToString();
    }

    public static string TextOf(IntPtr h) {
        var sb = new StringBuilder(512); GetWindowTextW(h, sb, 512); return sb.ToString();
    }

    // 按类名找可见顶层窗口（可要求窗口文本包含指定片段）。
    public static IntPtr FindWindow(string className, string titlePart) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            if (ClassOf(h) != className) return true;
            if (!IsWindowVisible(h)) return true;
            if (titlePart != null && !TextOf(h).Contains(titlePart)) return true;
            found = h; return false;
        }, IntPtr.Zero);
        return found;
    }

    public static IntPtr FindWindowAny(string className, string titlePart) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            if (ClassOf(h) != className) return true;
            if (titlePart != null && !TextOf(h).Contains(titlePart)) return true;
            found = h; return false;
        }, IntPtr.Zero);
        return found;
    }

    // 控制台宿主窗口：经典 conhost 或 Windows 终端窗口，返回 "hwnd|pid|class" 列表。
    public static List<string> ConsoleWindows() {
        var list = new List<string>();
        EnumWindows((h, l) => {
            if (!IsWindowVisible(h)) return true;
            var c = ClassOf(h);
            if (c != "ConsoleWindowClass" && c != "CASCADIA_HOSTING_WINDOW_CLASS") return true;
            uint pid; GetWindowThreadProcessId(h, out pid);
            list.Add(h.ToInt64() + "|" + pid + "|" + c);
            return true;
        }, IntPtr.Zero);
        return list;
    }

    // 在面板里按文字找按钮，返回 "hwnd|id"。
    public static string FindButton(IntPtr panel, string text) {
        string hit = null;
        EnumChildWindows(panel, (h, l) => {
            if (ClassOf(h) != "Button") return true;
            if (TextOf(h) != text) return true;
            hit = h.ToInt64() + "|" + GetDlgCtrlID(h);
            return false;
        }, IntPtr.Zero);
        return hit;
    }

    public static void Click(IntPtr panel, long buttonHwnd, int id) {
        SendMessageW(panel, WM_COMMAND, new IntPtr(id & 0xFFFF), new IntPtr(buttonHwnd));
    }

    public static bool Visible(long hwnd) { return IsWindow((IntPtr)hwnd) && IsWindowVisible((IntPtr)hwnd); }
    public static void RightClick(IntPtr hwnd) { PostMessageW(hwnd, WM_RBUTTONUP, IntPtr.Zero, IntPtr.Zero); }
    public static void Close(IntPtr hwnd) { PostMessageW(hwnd, WM_CLOSE, IntPtr.Zero, IntPtr.Zero); }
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

[void][ConsoleCheck]::SetProcessDPIAware()
$exePath = Resolve-Exe
Write-Host "验收产物: $exePath"

$existing = Get-Process -Name deskmat -ErrorAction SilentlyContinue
if ($existing) {
    Write-Host '检测到已在运行的 DeskMat，先请求优雅退出…'
    foreach ($proc in $existing) {
        $bar = [ConsoleCheck]::FindWindowAny('DeskMatBarWindow', $null)
        if ($bar -ne [IntPtr]::Zero) { [ConsoleCheck]::Close($bar) }
        else { $proc | Stop-Process -ErrorAction SilentlyContinue }
    }
    Start-Sleep -Milliseconds 800
}

$startedAt = Get-Date
$process = Start-Process -FilePath $exePath -PassThru
# 冷启动要等插件扫描 + 首次装配，debug 构建下实测可达 20 秒以上，这里留足预算。
$bar = Wait-Until { if ([ConsoleCheck]::FindWindow('DeskMatBarWindow', $null) -ne [IntPtr]::Zero) { $true } } 120000
if (-not $bar) {
    Add-Result '主栏出现' $false '等不到 DeskMatBarWindow'
    $process | Stop-Process -ErrorAction SilentlyContinue
    $results | Format-Table -AutoSize | Out-String | Write-Host
    exit 1
}
Add-Result '主栏出现' $true "pid=$($process.Id)"

# 右键主栏打开设置面板。
$barHwnd = [ConsoleCheck]::FindWindow('DeskMatBarWindow', $null)
[ConsoleCheck]::RightClick($barHwnd)
$panel = Wait-Until {
    $h = [ConsoleCheck]::FindWindow('DeskMatSettingsWindow', $null)
    if ($h -ne [IntPtr]::Zero) { $h } else { $null }
} 8000
Add-Result '设置面板可见' ($null -ne $panel) $(if ($panel) { '右键主栏已弹出面板' } else { '等不到 DeskMatSettingsWindow' })
if (-not $panel) {
    [ConsoleCheck]::Close($barHwnd)
    $results | Format-Table -AutoSize | Out-String | Write-Host
    exit 1
}

$button = [ConsoleCheck]::FindButton($panel, '打开命令行')
Add-Result '面板含「打开命令行」按钮' ($null -ne $button) $(if ($button) { $button } else { '按文字找不到按钮（语言或布局不符）' })
if (-not $button) {
    [ConsoleCheck]::Close($barHwnd)
    $results | Format-Table -AutoSize | Out-String | Write-Host
    exit 1
}
$buttonHwnd = [long](($button -split '\|')[0])
$buttonId = [int](($button -split '\|')[1])

$before = [ConsoleCheck]::ConsoleWindows()
[ConsoleCheck]::Click($panel, $buttonHwnd, $buttonId)

$window = Wait-Until {
    $after = [ConsoleCheck]::ConsoleWindows()
    $fresh = $after | Where-Object { $before -notcontains $_ } | Select-Object -First 1
    if ($fresh) { $fresh } else { $null }
} 10000
Add-Result '第一次点击拉起控制台' ($null -ne $window) $(if ($window) { "新窗口 $window" } else { '10 秒内没有新的控制台窗口' })

$consoleHwnd = $null
$consoleOwner = 0
if ($window) {
    $consoleHwnd = [long](($window -split '\|')[0])
    $consoleOwner = [int](($window -split '\|')[1])
}

# 本次拉起的命令行进程：只认 DeskMat 的直接子进程（按 ParentProcessId 精确归属）。
function Get-ConsoleCandidates {
    if (-not $process) { return @() }
    Get-CimInstance Win32_Process -Filter "ParentProcessId=$($process.Id)" -ErrorAction SilentlyContinue |
        ForEach-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
}

$children = Get-ConsoleCandidates
Add-Result '命令行进程已启动' ([bool]$children) $(($children | ForEach-Object { "$($_.ProcessName):$($_.Id)" }) -join ', ')

# 第二次点击：只隐藏窗口。
Start-Sleep -Milliseconds 400
$label = [ConsoleCheck]::FindButton($panel, '隐藏命令行')
Add-Result '按钮文字切换为「隐藏命令行」' ($null -ne $label) $(if ($label) { '已切换到隐藏态文案' } else { '按钮文字仍为「打开命令行」' })

[ConsoleCheck]::Click($panel, $buttonHwnd, $buttonId)
$hidden = Wait-Until {
    if ($consoleHwnd -and -not [ConsoleCheck]::Visible($consoleHwnd)) { $true } else { $null }
} 5000
Add-Result '第二次点击隐藏控制台窗口' ([bool]$hidden) $(if ($hidden) { "窗口 $consoleHwnd 已不可见" } else { '控制台窗口仍然可见' })

$aliveAfterHide = (Get-ConsoleCandidates) | Where-Object { $_.Id -eq $consoleOwner -or $_.ProcessName -match 'powershell|pwsh|cmd' }
Add-Result '隐藏后命令行进程仍存活' ([bool]$aliveAfterHide) $(($aliveAfterHide | ForEach-Object { "$($_.ProcessName):$($_.Id)" }) -join ', ')

$labelAgain = Wait-Until { [ConsoleCheck]::FindButton($panel, '打开命令行') } 2000
Add-Result '按钮文字回到「打开命令行」' ($null -ne $labelAgain) $(if ($labelAgain) { '已回到打开态文案' } else { '按钮文字未回退' })

# 第三次点击：同一个窗口重新显示。
[ConsoleCheck]::Click($panel, $buttonHwnd, $buttonId)
$shown = Wait-Until {
    if ($consoleHwnd -and [ConsoleCheck]::Visible($consoleHwnd)) { $true } else { $null }
} 5000
Add-Result '第三次点击唤回同一控制台' ([bool]$shown) $(if ($shown) { "窗口 $consoleHwnd 重新可见" } else { '控制台窗口没有回来' })

if (-not $KeepRunning) {
    [ConsoleCheck]::Close($barHwnd)
    Start-Sleep -Milliseconds 600
    Get-ConsoleCandidates | Where-Object { $_.Id -ne $PID } | Stop-Process -ErrorAction SilentlyContinue
    if (-not $process.HasExited) { $process | Stop-Process -ErrorAction SilentlyContinue }
}

$results | Format-Table -AutoSize | Out-String | Write-Host
if ($failures.Count -gt 0) {
    Write-Host ("验收失败 {0} 项: {1}" -f $failures.Count, ($failures -join ', '))
    exit 1
}
Write-Host "命令行按钮验收全部通过（$($results.Count) 项）"
exit 0
