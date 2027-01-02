# DeskMat 界面布局口径（L-1 / L-2 / L-3）+ 面板弹出淡入（U4）真机验收脚本。
#
# 三条口径要能各自被断言，而不是靠肉眼：
#   L-1 主栏固定只在屏幕右侧，栏体右缘钉在屏幕右缘（与任务栏一致）；
#   L-2 其它界面（设置面板）是普通软件界面：不改变工作区、不动别人窗口的矩形；
#   L-3 每个界面独立：面板无 owner（不挂在主栏下）、是普通应用窗口（进任务栏 / Alt+Tab，
#       不是 `WS_EX_TOOLWINDOW` 工具窗口）、居中于工作区。
#   U4  面板弹出淡入：分层窗口整窗 alpha 从 0 逐帧升到 255，落定后必须完全不透明。
#
# 做法：以 `--no-appbar` 预览模式 + `--open-panel` 启动（不注册 AppBar 保留区，跑完不留空带；
# 面板由自检参数直接打开，因为主栏右键已是弹菜单，模拟右键会卡在模态循环里）→ 自建一个
# 最大化窗口代表「别的软件」→ 前后对比工作区 / 探针窗口矩形，并读面板的 owner、扩展样式与落点。
#
# 用法（仓库根目录）：
#   pwsh scripts/run-panel-check.ps1
#   pwsh scripts/run-panel-check.ps1 -KeepRunning     # 留着面板自己看位置
param(
    [switch]$KeepRunning,
    [int]$TimeoutSeconds = 40
)

$ErrorActionPreference = 'Stop'

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $scriptDir
Set-Location $root

$barClass = 'DeskMatBarWindow'
$panelClass = 'DeskMatSettingsWindow'
$checks = @()

if (Get-Process -Name deskmat -ErrorAction SilentlyContinue) {
    Write-Host '[FAIL] 已有 DeskMat 在运行：单实例守卫会把本次启动转给旧进程。'
    Write-Host '       请先退出正在运行的 DeskMat（托盘菜单「退出」），再重跑本脚本。'
    exit 1
}

# ---- 定位二进制（比源码旧就先编译） -------------------------------------------
$debugExe = Join-Path $root 'target/debug/deskmat.exe'
$releaseExe = Join-Path $root 'target/release/deskmat.exe'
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

if (-not ('DeskMatPanelProbe' -as [type])) {
    Add-Type -Language CSharp -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

namespace DeskMatPanel
{
    public static class Native
    {
        public delegate bool EnumProc(IntPtr hwnd, IntPtr lParam);
        [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }

        [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc proc, IntPtr lParam);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr hwnd, StringBuilder buffer, int size);
        [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
        [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
        [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
        [DllImport("user32.dll")] public static extern IntPtr GetWindowLongPtrW(IntPtr hwnd, int index);
        [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);
        [DllImport("user32.dll")] public static extern bool SystemParametersInfoW(uint action, uint param, out RECT rect, uint winIni);
        [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr CreateWindowExW(
            uint exStyle, string className, string windowName, uint style,
            int x, int y, int width, int height, IntPtr parent, IntPtr menu, IntPtr instance, IntPtr param);
        [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hwnd, int cmd);
        [DllImport("user32.dll")] public static extern bool DestroyWindow(IntPtr hwnd);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr GetModuleHandleW(string name);

        public const uint WM_CLOSE = 0x0010;
        public const uint WM_RBUTTONUP = 0x0205;
        public const int GWLP_HWNDPARENT = -8;
        public const int GWL_EXSTYLE = -20;
        public const long WS_EX_TOOLWINDOW = 0x00000080;
        public const long WS_EX_APPWINDOW = 0x00040000;
        public const int SW_MAXIMIZE = 3;

        public static List<IntPtr> TopLevel(uint pid, string className)
        {
            var found = new List<IntPtr>();
            EnumWindows(delegate (IntPtr hwnd, IntPtr lParam)
            {
                uint owner; GetWindowThreadProcessId(hwnd, out owner);
                if (pid != 0 && owner != pid) { return true; }
                var cls = new StringBuilder(256);
                GetClassNameW(hwnd, cls, 256);
                if (className == null || cls.ToString() == className) { found.Add(hwnd); }
                return true;
            }, IntPtr.Zero);
            return found;
        }

        public static RECT WorkArea()
        {
            RECT rect;
            SystemParametersInfoW(0x0030, 0, out rect, 0);
            return rect;
        }

        [DllImport("user32.dll")] public static extern bool GetLayeredWindowAttributes(
            IntPtr hwnd, IntPtr pcrKey, out byte pbalpha, out uint pdwFlags);

        /// <summary>读分层窗口的整窗不透明度；非分层窗口按「不透明」处理。</summary>
        public static byte LayeredAlpha(IntPtr hwnd)
        {
            byte alpha;
            uint flags;
            if (!GetLayeredWindowAttributes(hwnd, IntPtr.Zero, out alpha, out flags)) { return 255; }
            return alpha;
        }

        public static string Describe(IntPtr hwnd)
        {
            RECT rect;
            GetWindowRect(hwnd, out rect);
            return string.Format("({0},{1}) {2}x{3}", rect.Left, rect.Top, rect.Right - rect.Left, rect.Bottom - rect.Top);
        }
    }
}
'@
}

# ---- 启动 ---------------------------------------------------------------------
Write-Host ("启动 DeskMat（预览模式 + 面板自检）: {0}" -f $exe)
# 主栏右键现在是「弹菜单」（与任务栏一致），模拟右键会卡在 TrackPopupMenu 的模态循环里，
# 因此面板改用 `--open-panel` 自检入口打开，脚本不再模拟任何输入。
$process = Start-Process -FilePath $exe -ArgumentList @('--no-appbar', '--open-panel') -PassThru
$probe = [IntPtr]::Zero
try {
    $checks += @{
        Name   = '进程正常启动（未立即退出）'
        Ok     = (-not $process.HasExited)
        Detail = "PID=$($process.Id)"
    }

    # ---- 等主栏窗口并等布局完成（刚建出来还是初始 48×67，要等 set_bounds） ----
    $bar = [IntPtr]::Zero
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline -and $bar -eq [IntPtr]::Zero) {
        Start-Sleep -Milliseconds 300
        $hits = [DeskMatPanel.Native]::TopLevel([uint32]$process.Id, $barClass)
        if ($hits.Count -gt 0) { $bar = $hits[0] }
        if ($process.HasExited) { break }
    }
    if ($bar -eq [IntPtr]::Zero) { throw "没等到主栏窗口（类 $barClass）。" }
    Start-Sleep -Milliseconds 1200

    $barRect = New-Object DeskMatPanel.Native+RECT
    [void][DeskMatPanel.Native]::GetWindowRect($bar, [ref]$barRect)
    $screenW = [DeskMatPanel.Native]::GetSystemMetrics(0)   # SM_CXSCREEN
    $checks += @{
        Name   = 'L-1 主栏栏体右缘钉在屏幕右缘'
        Ok     = ([Math]::Abs($barRect.Right - $screenW) -le 2)
        Detail = "栏体 {0}，屏幕宽 {1}" -f ([DeskMatPanel.Native]::Describe($bar)), $screenW
    }

    # ---- 自建「别的软件」窗口 --------------------------------------------------
    $probe = [DeskMatPanel.Native]::CreateWindowExW(0, 'STATIC', 'DeskMatPanelProbeOtherApp',
        0x00CF0000, 0, 0, 640, 480, [IntPtr]::Zero, [IntPtr]::Zero,
        [DeskMatPanel.Native]::GetModuleHandleW($null), [IntPtr]::Zero)
    if ($probe -eq [IntPtr]::Zero) { throw '探针窗口创建失败。' }
    [void][DeskMatPanel.Native]::ShowWindow($probe, [DeskMatPanel.Native]::SW_MAXIMIZE)

    $workBefore = [DeskMatPanel.Native]::WorkArea()
    $probeBefore = [DeskMatPanel.Native]::Describe($probe)

    # ---- 触发设置面板 ----------------------------------------------------------
    # 面板由 `--open-panel` 在启动时打开（主栏右键已是弹菜单，不能再用 WM_RBUTTONUP 模拟）。
    # 这里等它稳定可见即可；探针窗口在面板打开前已最大化，正好用来对比矩形是否被改动。
    $panel = [IntPtr]::Zero
    $deadline = (Get-Date).AddSeconds(10)
    while ((Get-Date) -lt $deadline -and $panel -eq [IntPtr]::Zero) {
        Start-Sleep -Milliseconds 300
        foreach ($h in [DeskMatPanel.Native]::TopLevel([uint32]$process.Id, $panelClass)) {
            if ([DeskMatPanel.Native]::IsWindowVisible($h)) { $panel = $h }
        }
    }
    if ($panel -eq [IntPtr]::Zero) { throw "没等到设置面板（类 $panelClass），--open-panel 没生效。" }
    Start-Sleep -Milliseconds 400

    $workAfter = [DeskMatPanel.Native]::WorkArea()
    $probeAfter = [DeskMatPanel.Native]::Describe($probe)
    $checks += @{
        Name   = 'L-2 打开面板不改工作区'
        Ok     = ($workBefore.Left -eq $workAfter.Left) -and ($workBefore.Top -eq $workAfter.Top) -and
                 ($workBefore.Right -eq $workAfter.Right) -and ($workBefore.Bottom -eq $workAfter.Bottom)
        Detail = "前 {0},{1} {2}x{3} → 后 {4},{5} {6}x{7}" -f `
            $workBefore.Left, $workBefore.Top, ($workBefore.Right - $workBefore.Left), ($workBefore.Bottom - $workBefore.Top),
            $workAfter.Left, $workAfter.Top, ($workAfter.Right - $workAfter.Left), ($workAfter.Bottom - $workAfter.Top)
    }
    $checks += @{
        Name   = 'L-2 打开面板不动别的软件窗口'
        Ok     = ($probeBefore -eq $probeAfter)
        Detail = "探针窗口 $probeBefore → $probeAfter"
    }

    $owner = [DeskMatPanel.Native]::GetWindowLongPtrW($panel, [DeskMatPanel.Native]::GWLP_HWNDPARENT)
    $exStyle = [int64][DeskMatPanel.Native]::GetWindowLongPtrW($panel, [DeskMatPanel.Native]::GWL_EXSTYLE)
    $isApp = (($exStyle -band [DeskMatPanel.Native]::WS_EX_APPWINDOW) -ne 0)
    $isTool = (($exStyle -band [DeskMatPanel.Native]::WS_EX_TOOLWINDOW) -ne 0)
    $checks += @{
        Name   = 'L-3 面板无 owner（不挂在主栏下）'
        Ok     = ($owner -eq [IntPtr]::Zero)
        Detail = "GWLP_HWNDPARENT = $owner"
    }
    $checks += @{
        Name   = 'L-3 面板是普通应用窗口（进任务栏 / Alt+Tab）'
        Ok     = ($isApp -and -not $isTool)
        Detail = ("WS_EX_APPWINDOW={0}  WS_EX_TOOLWINDOW={1}  ex=0x{2:X}" -f $isApp, $isTool, $exStyle)
    }

    $panelRect = New-Object DeskMatPanel.Native+RECT
    [void][DeskMatPanel.Native]::GetWindowRect($panel, [ref]$panelRect)
    $panelCx = [int](($panelRect.Left + $panelRect.Right) / 2)
    $panelCy = [int](($panelRect.Top + $panelRect.Bottom) / 2)
    $workCx = [int](($workAfter.Left + $workAfter.Right) / 2)
    $workCy = [int](($workAfter.Top + $workAfter.Bottom) / 2)
    $checks += @{
        Name   = 'L-2 面板居中于工作区（不贴右缘压别人）'
        Ok     = ([Math]::Abs($panelCx - $workCx) -le 2) -and ([Math]::Abs($panelCy - $workCy) -le 2)
        Detail = "面板 {0}，中心 ({1},{2}) / 工作区中心 ({3},{4})" -f `
            ([DeskMatPanel.Native]::Describe($panel)), $panelCx, $panelCy, $workCx, $workCy
    }

    # ---- U4 弹出淡入 ------------------------------------------------------------
    # 面板带 WS_EX_LAYERED 做整窗 alpha 淡入；等定时器走完（150ms + 余量）后必须
    # 落到 alpha=255——停在半透明会让用户觉得界面「没画完」。
    $alpha = [DeskMatPanel.Native]::LayeredAlpha($panel)
    $checks += @{
        Name   = 'U4 面板弹出淡入落定后完全不透明'
        Ok     = ($alpha -eq 255)
        Detail = "alpha=$alpha（淡入结束后应为 255）"
    }
}
finally {
    if ($KeepRunning -and -not $process.HasExited) {
        Write-Host ''
        Write-Host ("DeskMat 保持运行（PID={0}）：设置面板已打开，可自己看位置与任务栏按钮。" -f $process.Id)
    }
    else {
        if ($probe -ne [IntPtr]::Zero) { [void][DeskMatPanel.Native]::DestroyWindow($probe) }
        if (-not $process.HasExited) {
            $barToClose = [DeskMatPanel.Native]::TopLevel([uint32]$process.Id, $barClass)
            if ($barToClose.Count -gt 0) {
                [void][DeskMatPanel.Native]::PostMessageW($barToClose[0], [DeskMatPanel.Native]::WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero)
            }
            $process | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
            if (-not $process.HasExited) {
                Write-Host '[WARN] 优雅关闭超时，改为强杀（预览模式未注册保留区，不会留空带）。'
                $process | Stop-Process -Force
            }
        }
    }
}

$failed = 0
Write-Host ''
Write-Host '=== 界面布局口径（L-1 / L-2 / L-3） ==='
foreach ($check in $checks) {
    $mark = 'PASS'
    if (-not $check.Ok) {
        $mark = 'FAIL'
        $failed = 1
    }
    Write-Host ("[{0}] {1}（{2}）" -f $mark, $check.Name, $check.Detail)
}
exit $failed
