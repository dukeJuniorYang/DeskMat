# DeskMat 主栏读屏验收脚本：从**另一个进程**读逐项可访问对象，走两条真实通路。
#
#   1. MSAA（`oleacc!AccessibleObjectFromWindow` + `AccessibleChildren`）——NVDA 等读屏的通路；
#   2. UIA（`AutomationElement.FromHandle` 的 Children）——讲述人的通路，经 MSAA→UIA 桥接。
#
# 三个前提（都踩过）：
#   * 主栏快照在**首次绘制后**才有内容，窗口刚出现就查必然 0 个，必须轮询等待；
#   * UIA 在首次 `FromHandle` 时就定下该 HWND 用哪个 provider，之后是同进程缓存结果，
#     所以必须先让 MSAA 读到逐项、再查 UIA，否则会把「当时还没有」缓存成「永远没有」；
#   * 两步还必须在**同一个托管方法**里连续做完（分两次 PowerShell 调用会退化回 HWND provider）。
#     下面 `Win32.Reader.Read` 就是把「先 MSAA 轮询、后 UIA 取树」封装成一个入口。
#
# 用法（仓库根目录）：
#   pwsh scripts/run-appbar-a11y.ps1                 # 6 个插件：铺场景 → 启动 → 读逐项 → 关闭
#   pwsh scripts/run-appbar-a11y.ps1 -Plugins 32     # 溢出场景：额外核对「更多」格名称
#   pwsh scripts/run-appbar-a11y.ps1 -KeepRunning    # 读完不关闭（自己用讲述人手听）
#   pwsh scripts/run-appbar-a11y.ps1 -NoLaunch       # 只读已在运行的 DeskMat
#
# 启动等待：debug 产物下每个 wasm 插件各自建 wasmtime Engine、debug 未优化编译 guest，
# 32 插件场景实测约 9 分钟才出主栏窗口（单核持续打满），所以 `-WaitSeconds` 默认按插件数放大。
param(
    [int]$Plugins = 6,
    [switch]$KeepRunning,
    [switch]$NoLaunch,
    [int]$WaitSeconds = 0,
    [int]$A11yWaitSeconds = 30
)
if ($WaitSeconds -le 0) {
    $WaitSeconds = if ($Plugins -gt 12) { 900 } else { 240 }
}

$ErrorActionPreference = 'Stop'

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $scriptDir
Set-Location $root

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

if (-not ('Win32A11yReader' -as [type])) {
    # 按**已加载程序集的真实路径**引用：只写名字会解析到 4.0 的 WindowsBase，
    # 与 WPF 10.0 的 UIAutomationClient 版本对不上（CS1705）。
    Add-Type -AssemblyName WindowsBase
    $uiaRefs = @(
        [System.Windows.Automation.AutomationElement].Assembly.Location
        [System.Windows.Automation.AutomationIdentifier].Assembly.Location
        [System.Windows.Rect].Assembly.Location
    )
    Add-Type -ReferencedAssemblies $uiaRefs -Language CSharp -TypeDefinition @'
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Windows.Automation;

namespace Win32
{
    public struct RECT { public int Left, Top, Right, Bottom; }

    public static class A11y
    {
        [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
        [DllImport("user32.dll")] public static extern uint GetDpiForSystem();
        [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
        [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
        [DllImport("ole32.dll")] public static extern int CoInitializeEx(IntPtr pvReserved, uint dwCoInit);
        [DllImport("kernel32.dll")] public static extern void Sleep(uint dwMilliseconds);
        [DllImport("oleacc.dll")] public static extern int AccessibleObjectFromWindow(IntPtr hwnd, int dwId, ref Guid riid, out IntPtr ppv);
        [DllImport("oleacc.dll")] public static extern int AccessibleChildren(IntPtr pacc, int iChildStart, int cChildren, IntPtr rgvarChildren, out int pcObtained);
    }

    public class A11yRow
    {
        public int Index { get; set; }
        public string Name { get; set; }
        public string Role { get; set; }
        public int Width { get; set; }
        public int Height { get; set; }
        public bool Enabled { get; set; }
    }

    public class A11yRead
    {
        public int MsaaCount { get; set; }
        public string FrameworkId { get; set; }
        public A11yRow[] Rows { get; set; }
    }

    public static class Reader
    {
        static Guid NewAccessibleIid() { return new Guid("618736E0-3C3D-11CF-810C-00AA00389B71"); }
        const int VariantSize = 24; // x64

        /// <summary>MSAA 逐项数量；-1 表示拿不到可访问对象。</summary>
        public static int CountMsaa(IntPtr hwnd)
        {
            Guid iid = NewAccessibleIid();
            IntPtr acc;
            int hr = A11y.AccessibleObjectFromWindow(hwnd, -4, ref iid, out acc);
            if (hr != 0 || acc == IntPtr.Zero) return -1;
            IntPtr buf = Marshal.AllocHGlobal(VariantSize * 64);
            try
            {
                int obtained;
                A11y.AccessibleChildren(acc, 0, 64, buf, out obtained);
                return obtained;
            }
            finally
            {
                Marshal.FreeHGlobal(buf);
                Marshal.Release(acc);
            }
        }

        /// <summary>
        /// 先轮询 MSAA 到逐项出现，再在同一方法里取 UIA 子树。
        /// 顺序不能换：UIA 元素首次创建时就定下 provider，早了会缓存成「没有子元素」。
        /// </summary>
        public static A11yRead Read(IntPtr hwnd, int timeoutMilliseconds)
        {
            var result = new A11yRead { MsaaCount = 0, FrameworkId = "", Rows = new A11yRow[0] };
            var watch = Stopwatch.StartNew();
            while (watch.ElapsedMilliseconds < timeoutMilliseconds)
            {
                result.MsaaCount = CountMsaa(hwnd);
                if (result.MsaaCount > 0) break;
                A11y.Sleep(300);
            }

            var root = AutomationElement.FromHandle(hwnd);
            if (root == null) return result;
            result.FrameworkId = root.Current.FrameworkId;
            var children = root.FindAll(TreeScope.Children, Condition.TrueCondition);
            var rows = new A11yRow[children.Count];
            for (int i = 0; i < children.Count; i++)
            {
                var child = children[i];
                var rect = child.Current.BoundingRectangle;
                rows[i] = new A11yRow
                {
                    Index = i + 1,
                    Name = child.Current.Name,
                    Role = child.Current.ControlType.ProgrammaticName,
                    Width = (int)rect.Width,
                    Height = (int)rect.Height,
                    Enabled = child.Current.IsEnabled,
                };
            }
            result.Rows = rows;
            return result;
        }
    }
}
'@
}

# UIA 的 MSAA→UIA 桥接要求调用线程已做 COM 初始化；不初始化时 UIA 只给 HWND provider。
$comHr = [Win32.A11y]::CoInitializeEx([System.IntPtr]::Zero, 2)
if ($comHr -ne 0 -and $comHr -ne 1 -and $comHr -ne 0x80010106) {
    Write-Host ("[WARN] CoInitializeEx(STA) 返回 0x{0:X8}，读屏结果可能退化" -f $comHr)
}

# 与其他脚本一致：必须 Per-Monitor V2 感知，否则读到的是 96 DPI 虚拟化坐标。
$null = [Win32.A11y]::SetProcessDpiAwarenessContext([System.IntPtr](-4))
$dpi = [Win32.A11y]::GetDpiForSystem()
$thickness = [int][math]::Round(48 * $dpi / 96.0)

# ---- 启动前的状态 -------------------------------------------------------------
$existing = @(Get-Process -Name deskmat -ErrorAction SilentlyContinue)
if (-not $NoLaunch -and $existing.Count -gt 0) {
    Write-Host ("已有 DeskMat 在运行（pid {0}）：改为直接读它的主栏（单实例应用不会起第二个）。" -f ($existing[0].Id))
}

# ---- 铺场景 -------------------------------------------------------------------
if (-not $NoLaunch) {
    Write-Host ("铺场景：{0} 个插件（复用几何验收脚本的部署逻辑）..." -f $Plugins)
    & (Join-Path $scriptDir 'run-appbar-acceptance.ps1') -Plugins $Plugins -NoLaunch | Out-Null
}

# ---- 启动 ---------------------------------------------------------------------
$process = $null
if (-not $NoLaunch) {
    $releaseExe = Join-Path $root 'target/release/deskmat.exe'
    $debugExe = Join-Path $root 'target/debug/deskmat.exe'
    $exe = @($releaseExe, $debugExe) |
        Where-Object { Test-Path $_ } |
        Sort-Object { (Get-Item $_).LastWriteTime } -Descending |
        Select-Object -First 1
    # 源码比二进制新时先重编：读屏结论不能被旧产物带偏。
    $newestSource = Get-ChildItem (Join-Path $root 'crates') -Recurse -Filter *.rs |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1
    if (-not $exe -or (Get-Item $exe).LastWriteTime -lt $newestSource.LastWriteTime) {
        Write-Host '现有二进制比源码旧，先重新编译 debug...'
        cargo build -p deskmat-shell
        $exe = $debugExe
    }
    if (-not $exe) { throw '找不到 deskmat.exe，请先编译。' }

    if (@(Get-Process -Name deskmat -ErrorAction SilentlyContinue).Count -eq 0) {
        $env:DESKMAT_LOG = 'debug'
        Write-Host ("启动 DeskMat: {0}" -f $exe)
        $process = Start-Process -FilePath $exe -PassThru
    }
}

# ---- 找主栏窗口 ---------------------------------------------------------------
# 用 Process.MainWindowHandle 而不是 EnumWindows 回调：PS 脚本块转的委托在部分
# 会话里会静默拿不到结果，主窗口句柄这条通路更稳；再按「宽度 = 栏厚」二次确认。
$barWindow = [System.IntPtr]::Zero
$barRect = New-Object Win32.RECT
$deadline = (Get-Date).AddSeconds($WaitSeconds)
while ($barWindow -eq [System.IntPtr]::Zero) {
    foreach ($candidate in @(Get-Process -Name deskmat -ErrorAction SilentlyContinue)) {
        $candidate.Refresh()
        $handle = $candidate.MainWindowHandle
        if ($handle -eq [System.IntPtr]::Zero) { continue }
        $rect = New-Object Win32.RECT
        if (-not [Win32.A11y]::GetWindowRect($handle, [ref]$rect)) { continue }
        if (($rect.Right - $rect.Left) -eq $thickness -and ($rect.Bottom - $rect.Top) -gt 300) {
            $barWindow = $handle
            $barRect = $rect
            break
        }
    }
    if ($barWindow -eq [System.IntPtr]::Zero) {
        if ($process -and $process.HasExited) { break }
        if ((Get-Date) -gt $deadline) { break }
        Start-Sleep -Milliseconds 500
    }
}
if ($barWindow -eq [System.IntPtr]::Zero) {
    Write-Host ("[FAIL] 没找到宽度 {0}px 的主栏窗口（DeskMat 是否已在运行？）" -f $thickness)
    exit 1
}
Write-Host ("主栏窗口: ({0},{1}) {2}x{3}  DPI={4}" -f `
        $barRect.Left, $barRect.Top, ($barRect.Right - $barRect.Left), `
        ($barRect.Bottom - $barRect.Top), $dpi)

# ---- 读逐项（MSAA 轮询 → UIA 取树，同一个方法里完成） --------------------------
$read = [Win32.Reader]::Read($barWindow, $A11yWaitSeconds * 1000)

Write-Host ''
Write-Host '=== 逐项可访问对象（UIA / MSAA 桥接）==='
$rows = @($read.Rows)
$rows | Format-Table -AutoSize | Out-String | Write-Host

$checks = @()
$checks += @{
    Name = 'MSAA 逐项子元素（NVDA 通路）'
    Ok = ($read.MsaaCount -gt 0)
    Detail = "实测 $($read.MsaaCount) 个"
}
$checks += @{
    Name = 'UIA 逐项子元素（讲述人通路）'
    Ok = ($rows.Count -gt 0)
    Detail = "实测 $($rows.Count) 个，框架 $($read.FrameworkId)"
}
$emptyNames = @($rows | Where-Object { [string]::IsNullOrWhiteSpace($_.Name) })
$checks += @{
    Name = '每个子元素都有非空名称'
    Ok = ($emptyNames.Count -eq 0)
    Detail = "$($emptyNames.Count) 个空名称"
}
$badWidth = @($rows | Where-Object { $_.Width -gt $thickness -or $_.Width -le 0 })
$checks += @{
    Name = '子元素横向落在栏厚内'
    Ok = ($badWidth.Count -eq 0)
    Detail = "栏厚 $thickness，越界 $($badWidth.Count) 个"
}
$moreRows = @($rows | Where-Object { $_.Name -like 'More*' -or $_.Name -like '更多*' })
$checks += @{
    Name = '「更多」格名称语言化'
    Ok = ($moreRows.Count -le 1)
    Detail = if ($moreRows.Count -eq 0) { '本页无溢出格' } else { $moreRows[0].Name }
}

$failed = 0
foreach ($check in $checks) {
    $mark = if ($check.Ok) { 'PASS' } else { 'FAIL'; $script:failed = 1 }
    Write-Host ("[{0}] {1}（{2}）" -f $mark, $check.Name, $check.Detail)
}

# ---- 收尾 ---------------------------------------------------------------------
if ($KeepRunning -or $NoLaunch) {
    Write-Host ''
    Write-Host 'DeskMat 保持运行：Win+Ctrl+Enter 开讲述人，Tab 进主栏可逐项试听。'
    exit $failed
}
if ($process -and -not $process.HasExited) {
    [void][Win32.A11y]::PostMessageW($barWindow, 0x0010, [System.IntPtr]::Zero, [System.IntPtr]::Zero)
    $process | Wait-Process -Timeout 8 -ErrorAction SilentlyContinue
    if (-not $process.HasExited) {
        Write-Host '[WARN] 优雅关闭超时，改为强杀；注意可能留下陈旧 AppBar 保留区。'
        $process | Stop-Process -Force
    }
    else {
        Write-Host '已优雅关闭 DeskMat。'
    }
}
exit $failed
