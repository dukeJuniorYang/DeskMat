# DeskMat 托盘 / 无控制台 / 不进任务栏验收脚本。
#
# 三条需求各对应一组可机检的事实：
#   1. 运行时不弹 CLI 控制台 —— 进程拥有的顶层窗口里不存在控制台窗口类；
#   2. 主栏不进任务栏       —— 主栏窗口带 WS_EX_TOOLWINDOW，只留一个托盘图标；
#                              设置面板相反：按 L-3 是普通应用窗口（WS_EX_APPWINDOW），会进任务栏；
#   3. 在通知区域显示图标   —— 通知区域（含「隐藏的图标」溢出区）里能查到 DeskMat 元素，
#                              且元素名称就是 i18n 渲染出的悬停提示（带运行态计数）。
#
# 再顺带验两条接线：UIA 调用托盘图标（等价左键单击）能打开设置面板；优雅退出后 AppBar 保留区撤销
# （工作区恢复满屏）。
#
# 用法（仓库根目录）：
#   pwsh scripts/run-tray-check.ps1                 # 启动 → 逐项检查 → 关闭
#   pwsh scripts/run-tray-check.ps1 -KeepRunning    # 查完不关闭（自己用眼睛看托盘）
#   pwsh scripts/run-tray-check.ps1 -NoLaunch       # 只查已在运行的 DeskMat
#   pwsh scripts/run-tray-check.ps1 -Screenshot     # 另存一张整屏截图到 artifacts/
#
# 注意：
#   * Win11 默认把新注册的托盘图标放进「隐藏的图标」溢出区，脚本会自动展开溢出区再查；
#   * 验证退出请走托盘菜单或 WM_CLOSE，强杀会留下陈旧 AppBar 保留区（工作区少 72px）。
param(
    [switch]$KeepRunning,
    [switch]$NoLaunch,
    [switch]$Screenshot,
    [int]$Plugins = 6,
    [int]$WaitSeconds = 0
)
if ($WaitSeconds -le 0) {
    $WaitSeconds = if ($Plugins -gt 12) { 900 } else { 240 }
}

$ErrorActionPreference = 'Stop'

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $scriptDir
Set-Location $root

$thickness = 72                                   # 主栏厚度（150% DPI 下 72px 物理像素）
$barClass = 'DeskMatBarWindow'
$panelClass = 'DeskMatSettingsWindow'
$tooltipPrefix = 'DeskMat'                        # i18n 两种语言的提示都以品牌名开头

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

if (-not ('DeskMatTrayProbe' -as [type])) {
    Add-Type -AssemblyName WindowsBase
    # 按**已加载程序集的真实路径**引用：只写名字会解析到 4.0 的 WindowsBase，与 UIAutomationClient 版本对不上。
    $uiaRefs = @(
        [System.Windows.Automation.AutomationElement].Assembly.Location
        [System.Windows.Automation.AutomationIdentifier].Assembly.Location
        [System.Windows.Rect].Assembly.Location
    )
    # 注意：-ReferencedAssemblies 会替换默认引用集，所以这里不能用 List<> 等泛型集合。
    Add-Type -ReferencedAssemblies $uiaRefs -Language CSharp -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

namespace DeskMatTray
{
    public struct RECT { public int Left, Top, Right, Bottom; }

    public class WinRow
    {
        public IntPtr Handle { get; set; }
        public string ClassName { get; set; }
        public string Title { get; set; }
        public bool Visible { get; set; }
        public long ExStyle { get; set; }
    }

    public static class Native
    {
        public delegate bool EnumProc(IntPtr hwnd, IntPtr lParam);

        [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
        [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc proc, IntPtr lParam);
        [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr hwnd, StringBuilder buffer, int size);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr hwnd, StringBuilder buffer, int size);
        [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
        [DllImport("user32.dll")] public static extern long GetWindowLongPtrW(IntPtr hwnd, int index);
        [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
        [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);
        [DllImport("user32.dll")] public static extern bool SystemParametersInfoW(uint action, uint param, out RECT rect, uint winIni);
        [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);

        public const int GWL_EXSTYLE = -20;
        public const long WS_EX_TOOLWINDOW = 0x00000080L;
        public const long WS_EX_APPWINDOW = 0x00040000L;
        public const long WS_EX_NOACTIVATE = 0x08000000L;
        public const int SM_XVIRTUALSCREEN = 76;
        public const int SM_YVIRTUALSCREEN = 77;
        public const int SM_CXVIRTUALSCREEN = 78;
        public const int SM_CYVIRTUALSCREEN = 79;
        public const uint SPI_GETWORKAREA = 0x0030;
        public const uint WM_CLOSE = 0x0010;

        static string ClassOf(IntPtr hwnd)
        {
            StringBuilder cls = new StringBuilder(256);
            GetClassNameW(hwnd, cls, 256);
            return cls.ToString();
        }

        public static WinRow[] WindowsOf(uint pid)
        {
            WinRow[] found = new WinRow[64];
            int count = 0;
            EnumProc proc = delegate (IntPtr hwnd, IntPtr lParam)
            {
                uint owner;
                GetWindowThreadProcessId(hwnd, out owner);
                if (owner != pid) return true;
                if (count < found.Length)
                {
                    StringBuilder title = new StringBuilder(256);
                    GetWindowTextW(hwnd, title, 256);
                    found[count++] = new WinRow
                    {
                        Handle = hwnd,
                        ClassName = ClassOf(hwnd),
                        Title = title.ToString(),
                        Visible = IsWindowVisible(hwnd),
                        ExStyle = GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
                    };
                }
                return true;
            };
            EnumWindows(proc, IntPtr.Zero);
            WinRow[] rows = new WinRow[count];
            Array.Copy(found, rows, count);
            return rows;
        }

        public static IntPtr FindTopLevel(string className)
        {
            IntPtr hit = IntPtr.Zero;
            EnumProc proc = delegate (IntPtr hwnd, IntPtr lParam)
            {
                if (ClassOf(hwnd) == className) { hit = hwnd; return false; }
                return true;
            };
            EnumWindows(proc, IntPtr.Zero);
            return hit;
        }

        public static IntPtr FindTopLevelVisible(string className)
        {
            IntPtr hit = IntPtr.Zero;
            EnumProc proc = delegate (IntPtr hwnd, IntPtr lParam)
            {
                if (ClassOf(hwnd) == className && IsWindowVisible(hwnd)) { hit = hwnd; return false; }
                return true;
            };
            EnumWindows(proc, IntPtr.Zero);
            return hit;
        }

        public static RECT WorkArea()
        {
            RECT rect;
            SystemParametersInfoW(SPI_GETWORKAREA, 0, out rect, 0);
            return rect;
        }
    }
}
'@
}

[void][DeskMatTray.Native]::SetProcessDpiAwarenessContext([IntPtr](-4))

function Get-WorkAreaText {
    $rect = [DeskMatTray.Native]::WorkArea()
    "{0}x{1}" -f ($rect.Right - $rect.Left), ($rect.Bottom - $rect.Top)
}

function Get-DeskmatProcess {
    @(Get-Process -Name deskmat -ErrorAction SilentlyContinue) | Select-Object -First 1
}

# ---- 启动 ---------------------------------------------------------------------
$process = $null
$baselineWorkArea = $null
if (-not $NoLaunch) {
    if (-not (Get-DeskmatProcess)) { $baselineWorkArea = Get-WorkAreaText }

    $releaseExe = Join-Path $root 'target/release/deskmat.exe'
    $debugExe = Join-Path $root 'target/debug/deskmat.exe'
    $exe = @($releaseExe, $debugExe) |
        Where-Object { Test-Path $_ } |
        Sort-Object { (Get-Item $_).LastWriteTime } -Descending |
        Select-Object -First 1
    $newestSource = Get-ChildItem (Join-Path $root 'crates') -Recurse -Filter *.rs |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1
    if (-not $exe -or (Get-Item $exe).LastWriteTime -lt $newestSource.LastWriteTime) {
        Write-Host '现有二进制比源码旧，先重新编译 debug...'
        cargo build -p deskmat-shell
        $exe = $debugExe
    }
    if (-not $exe) { throw '找不到 deskmat.exe，请先编译。' }

    if (-not (Get-DeskmatProcess)) {
        $env:DESKMAT_LOG = 'debug'
        Write-Host ("启动 DeskMat: {0}" -f $exe)
        $process = Start-Process -FilePath $exe -PassThru
    }
}
if (-not $process) { $process = Get-DeskmatProcess }
if (-not $process) { throw '没有运行中的 DeskMat。' }
$procId = $process.Id

# ---- 等主栏窗口（宽度 = 栏厚） --------------------------------------------------
$barWindow = [IntPtr]::Zero
$deadline = (Get-Date).AddSeconds($WaitSeconds)
while ($barWindow -eq [IntPtr]::Zero) {
    $barWindow = [DeskMatTray.Native]::FindTopLevel($barClass)
    if ($barWindow -ne [IntPtr]::Zero) { break }
    if ($process.HasExited) { break }
    if ((Get-Date) -gt $deadline) { break }
    Start-Sleep -Milliseconds 500
}
if ($barWindow -eq [IntPtr]::Zero) {
    Write-Host ("[FAIL] 没找到主栏窗口（等 {0}s）" -f $WaitSeconds)
    exit 1
}
$barRect = New-Object DeskMatTray.RECT
[void][DeskMatTray.Native]::GetWindowRect($barWindow, [ref]$barRect)
Write-Host ("主栏窗口: 0x{0:X}  {1}x{2}" -f $barWindow.ToInt64(), ($barRect.Right - $barRect.Left), ($barRect.Bottom - $barRect.Top))

# ---- 通知区域里查 DeskMat 图标（含溢出区） --------------------------------------
# Shell 收到 NIM_ADD 后要过一会儿才会在通知区域建出 UIA 元素，所以这里轮询；
# 时机细节：先等可见区出现（Win10 与手动拖出的图标在这里），等不到再展开一次溢出区（Win11 默认收纳）。
function Find-DeskmatTrayItem {
    param([System.Windows.Automation.AutomationElement]$Root)

    $items = $Root.FindAll(
        [System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($item in $items) {
        $name = $item.Current.Name
        if ($name -and $name.StartsWith($tooltipPrefix)) { return $item }
    }
    return $null
}

function Open-OverflowFlyout {
    $shell = [System.Windows.Automation.AutomationElement]::RootElement.FindFirst(
        [System.Windows.Automation.TreeScope]::Children,
        (New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::ClassNameProperty, 'Shell_TrayWnd')))
    if (-not $shell) { return $false }
    $items = $shell.FindAll(
        [System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($item in $items) {
        if ($item.Current.Name -like '*隐藏的图标*') {
            try {
                $item.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
                return $true
            }
            catch { return $false }
        }
    }
    return $false
}

function Get-OverflowItem {
    $children = [System.Windows.Automation.AutomationElement]::RootElement.FindAll(
        [System.Windows.Automation.TreeScope]::Children,
        [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($window in $children) {
        if ($window.Current.ClassName -notlike '*Overflow*') { continue }
        $hit = Find-DeskmatTrayItem -Root $window
        if ($hit) { return $hit }
    }
    return $null
}

$shellRoot = [System.Windows.Automation.AutomationElement]::RootElement.FindFirst(
    [System.Windows.Automation.TreeScope]::Children,
    (New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ClassNameProperty, 'Shell_TrayWnd')))
$trayElement = $null
$trayInOverflow = $false
$trayName = $null
$startedAt = Get-Date
$waitForIcon = $startedAt.AddSeconds(30)
$overflowTried = $false
while (-not $trayElement -and (Get-Date) -lt $waitForIcon) {
    if ($shellRoot) { $trayElement = Find-DeskmatTrayItem -Root $shellRoot }
    if ($trayElement) { break }

    # 等到 8 秒可见区仍没有，就展开一次溢出区再查（Win11 默认把新图标收进这里）。
    $elapsed = ((Get-Date) - $startedAt).TotalSeconds
    if (-not $overflowTried -and $elapsed -ge 8) {
        $overflowTried = $true
        if (Open-OverflowFlyout) {
            Start-Sleep -Milliseconds 1200
            $hit = Get-OverflowItem
            if ($hit) { $trayElement = $hit; $trayInOverflow = $true; break }
            [void](Open-OverflowFlyout)   # 没查到就收起来
        }
    }
    Start-Sleep -Milliseconds 500
}
if ($trayElement) { $trayName = $trayElement.Current.Name }

$checks = @()
$checks += @{
    Name   = '通知区域里能查到 DeskMat 图标元素'
    Ok     = ($null -ne $trayElement)
    Detail = if ($trayElement) {
        "提示文本「$trayName」，位置: $(if ($trayInOverflow) { '隐藏的图标溢出区（系统默认收纳）' } else { '任务栏可见区' })"
    }
    else { '未找到（可见区与溢出区都查过了，等 30s）' }
}
$checks += @{
    Name   = '悬停提示渲染了运行态计数'
    Ok     = ($trayName -and $trayName -match '\d+\s*[/of]\s*\d+')
    Detail = if ($trayName) { $trayName } else { '无名称' }
}

# ---- 进程窗口层面：控制台 / 任务栏 --------------------------------------------
$windows = [DeskMatTray.Native]::WindowsOf([uint32]$procId)
$consoleClasses = @('ConsoleWindowClass', 'CASCADIA_HOSTING_WINDOW_CLASS', 'PseudoConsoleWindow')
$consoles = @($windows | Where-Object { $consoleClasses -contains $_.ClassName })
$checks += @{
    Name   = '未创建控制台窗口'
    Ok     = ($consoles.Count -eq 0)
    Detail = if ($consoles.Count -eq 0) { "进程顶层窗口 $($windows.Count) 个，无控制台类窗口" }
              else { "发现: $(($consoles | ForEach-Object { $_.ClassName }) -join ', ')" }
}

$visible = @($windows | Where-Object { $_.Visible })
# 布局口径 L-1/L-3：主栏是工具窗口（不进任务栏），设置面板是普通应用窗口（进任务栏与 Alt+Tab）。
$barWindows = @($visible | Where-Object { $_.ClassName -eq $barClass })
$panelWindows = @($visible | Where-Object { $_.ClassName -eq $panelClass })
$barWrong = @($barWindows | Where-Object { ($_.ExStyle -band [DeskMatTray.Native]::WS_EX_TOOLWINDOW) -eq 0 })
$panelWrong = @($panelWindows | Where-Object {
    (($_.ExStyle -band [DeskMatTray.Native]::WS_EX_APPWINDOW) -eq 0) -or
    (($_.ExStyle -band [DeskMatTray.Native]::WS_EX_TOOLWINDOW) -ne 0)
})
$checks += @{
    Name   = '主栏是工具窗口、设置面板是普通应用窗口（L-1/L-3）'
    Ok     = ($barWrong.Count -eq 0) -and ($panelWrong.Count -eq 0)
    Detail = "主栏 $($barWindows.Count) 个 / 面板 $($panelWindows.Count) 个；" +
             "主栏不合规 $(($barWrong | ForEach-Object { "$($_.ClassName)(ex=0x$('{0:X}' -f $_.ExStyle))" }) -join ', ')；" +
             "面板不合规 $(($panelWrong | ForEach-Object { "$($_.ClassName)(ex=0x$('{0:X}' -f $_.ExStyle))" }) -join ', ')"
}

# ---- UIA 调用图标 = 左键单击 → 设置面板 ----------------------------------------
# 面板窗口在启动时就已创建（隐藏待命），所以判定必须看**可见性**，不能只看窗口存在。
$panelBefore = [DeskMatTray.Native]::FindTopLevelVisible($panelClass)
if ($panelBefore -ne [IntPtr]::Zero) {
    [void][DeskMatTray.Native]::PostMessageW($panelBefore, [DeskMatTray.Native]::WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 700
}
$clickOk = $false
if ($trayElement) {
    try {
        $trayElement.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    }
    catch {
        Write-Host '[WARN] 托盘元素不支持 Invoke，改为把光标移到图标中心（需要人工点击）。'
        $rect = $trayElement.Current.BoundingRectangle
        [System.Windows.Forms.Cursor]::Position = New-Object System.Drawing.Point(
            [int]($rect.Left + $rect.Width / 2), [int]($rect.Top + $rect.Height / 2))
    }
    $panelDeadline = (Get-Date).AddSeconds(10)
    while ((Get-Date) -lt $panelDeadline) {
        if ([DeskMatTray.Native]::FindTopLevelVisible($panelClass) -ne [IntPtr]::Zero) { $clickOk = $true; break }
        Start-Sleep -Milliseconds 300
    }
}
# 自动化驱动托盘按钮不稳定（Shell 版本的 Invoke 实现差异很大），这条只作观察项，不计入失败。
$checks += @{
    Name   = '托盘图标默认动作打开设置面板（软检查）'
    Ok     = $clickOk
    Soft   = $true
    Detail = if ($clickOk) { '面板已弹出（可见）' } else { '自动驱动未生效，需人工点一次图标确认' }
}

$panelHandle = [DeskMatTray.Native]::FindTopLevelVisible($panelClass)
$panelRow = @([DeskMatTray.Native]::WindowsOf([uint32]$procId) | Where-Object { $_.ClassName -eq $panelClass }) | Select-Object -First 1
$checks += @{
    Name   = '设置面板是普通应用窗口（APPWINDOW 在、TOOLWINDOW / NOACTIVATE 不在）'
    Ok     = ($null -ne $panelRow) -and
             (($panelRow.ExStyle -band [DeskMatTray.Native]::WS_EX_APPWINDOW) -ne 0) -and
             (($panelRow.ExStyle -band [DeskMatTray.Native]::WS_EX_TOOLWINDOW) -eq 0) -and
             (($panelRow.ExStyle -band [DeskMatTray.Native]::WS_EX_NOACTIVATE) -eq 0)
    Detail = if ($panelRow) { "exStyle=0x$('{0:X}' -f $panelRow.ExStyle)" } else { '未取到面板窗口' }
}
if ($panelHandle -ne [IntPtr]::Zero) {
    [void][DeskMatTray.Native]::PostMessageW($panelHandle, [DeskMatTray.Native]::WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero)
}

# 溢出区若被展开，收起来
if ($trayInOverflow) {
    $shell = [System.Windows.Automation.AutomationElement]::RootElement.FindFirst(
        [System.Windows.Automation.TreeScope]::Children,
        (New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::ClassNameProperty, 'Shell_TrayWnd')))
    if ($shell) {
        $items = $shell.FindAll(
            [System.Windows.Automation.TreeScope]::Descendants,
            [System.Windows.Automation.Condition]::TrueCondition)
        foreach ($item in $items) {
            if ($item.Current.Name -like '*隐藏的图标*') {
                try { $item.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke() } catch { }
                break
            }
        }
    }
}

if ($Screenshot) {
    Add-Type -AssemblyName System.Drawing
    $shotDir = Join-Path $root 'artifacts'
    if (-not (Test-Path $shotDir)) { New-Item -ItemType Directory -Path $shotDir | Out-Null }
    $x = [DeskMatTray.Native]::GetSystemMetrics([DeskMatTray.Native]::SM_XVIRTUALSCREEN)
    $y = [DeskMatTray.Native]::GetSystemMetrics([DeskMatTray.Native]::SM_YVIRTUALSCREEN)
    $w = [DeskMatTray.Native]::GetSystemMetrics([DeskMatTray.Native]::SM_CXVIRTUALSCREEN)
    $h = [DeskMatTray.Native]::GetSystemMetrics([DeskMatTray.Native]::SM_CYVIRTUALSCREEN)
    $bitmap = New-Object System.Drawing.Bitmap $w, $h
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen($x, $y, 0, 0, (New-Object System.Drawing.Size $w, $h))
    $shotPath = Join-Path $shotDir ("tray-check-{0:yyyyMMdd-HHmmss}.png" -f (Get-Date))
    $bitmap.Save($shotPath, [System.Drawing.Imaging.ImageFormat]::Png)
    $graphics.Dispose()
    $bitmap.Dispose()
    Write-Host ("整屏截图: {0}" -f $shotPath)
}

# ---- 退出 + 工作区恢复 ---------------------------------------------------------
if (-not ($KeepRunning -or $NoLaunch)) {
    [void][DeskMatTray.Native]::PostMessageW($barWindow, [DeskMatTray.Native]::WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero)
    $process | Wait-Process -Timeout 12 -ErrorAction SilentlyContinue
    if ($process.HasExited) {
        Write-Host '已优雅关闭 DeskMat。'
        if ($baselineWorkArea) {
            $after = Get-WorkAreaText
            $checks += @{
                Name   = '退出后工作区恢复（无 AppBar 保留区残留）'
                Ok     = ($after -eq $baselineWorkArea)
                Detail = "启动前 $baselineWorkArea → 退出后 $after"
            }
        }
    }
    else {
        Write-Host '[WARN] 优雅关闭超时，改为强杀；可能留下陈旧 AppBar 保留区。'
        $process | Stop-Process -Force
    }
}

$failed = 0
Write-Host ''
Write-Host '=== 托盘 / 无控制台 / 不进任务栏 ==='
foreach ($check in $checks) {
    if ($check.Ok) { $mark = 'PASS' }
    elseif ($check.ContainsKey('Soft') -and $check.Soft) { $mark = 'WARN' }
    else { $mark = 'FAIL'; $script:failed = 1 }
    Write-Host ("[{0}] {1}（{2}）" -f $mark, $check.Name, $check.Detail)
}
if ($KeepRunning -or $NoLaunch) {
    Write-Host ''
    Write-Host 'DeskMat 保持运行：把鼠标悬停在通知区域图标上看提示，右键试两个菜单项。'
}
exit $failed
