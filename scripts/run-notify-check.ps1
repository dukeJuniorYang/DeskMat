# DeskMat 插件通知通路（U3b）真机验收脚本。
#
# 验的是一条端到端事实：`PluginContext::notify` 的内容经 core 校验 → shell 入队 →
# UI 线程派发 → `Shell_NotifyIconW(NIM_MODIFY, NIF_INFO)` 真的被系统接受。
#
# 本机唯一插件（hello）的 WASM 挂载失败，插件自报通知拿不到真机证据，因此走宿主自检入口
# `--notify-probe "标题|正文"`：装好托盘后由宿主自己弹一条气泡，效果与插件调用同一条通路。
#
# 判定依据：
#   1. 进程正常起来，主栏窗口在（`--no-appbar` 预览模式，不动桌面布局）；
#   2. 日志里出现「通知自检：气泡已弹出」—— 等价于 `Shell_NotifyIconW` 返回成功；
#   3. 日志里不得出现「通知自检：气泡弹出失败」。
#
# 用法（仓库根目录）：
#   pwsh scripts/run-notify-check.ps1                        # 启动 → 查日志 → 关闭
#   pwsh scripts/run-notify-check.ps1 -KeepRunning           # 查完留着，自己用眼睛看气泡
#   pwsh scripts/run-notify-check.ps1 -Title '构建失败' -Body 'cargo xtask gate 有 3 处 clippy 告警'
#
# 注意：脚本用 `--no-appbar` 启动，不注册 AppBar 保留区，所以结束时即使强杀也不会在
# 桌面上留下 72px 的空带。
param(
    [switch]$KeepRunning,
    [string]$Title = '同步完成',
    [string]$Body = '3 项已更新',
    [int]$TimeoutSeconds = 25
)

$ErrorActionPreference = 'Stop'

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $scriptDir
Set-Location $root

$barClass = 'DeskMatBarWindow'
$checks = @()

function Get-DeskmatProcess {
    @(Get-Process -Name deskmat -ErrorAction SilentlyContinue) | Select-Object -First 1
}

# ---- 已有实例：单实例会把参数转给旧进程，自检不会跑，直接说清楚 ---
if (Get-DeskmatProcess) {
    Write-Host '[FAIL] 已有 DeskMat 在运行：单实例守卫会把本次参数转给旧进程，自检不会执行。'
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

# ---- 日志目录与起点基线（只认本次启动后新增的行） -------------------------------
$logDir = Join-Path $env:LOCALAPPDATA 'DeskMat\logs'
$baseline = 0
if (Test-Path $logDir) {
    $baseline = @(Get-ChildItem $logDir -File -Recurse |
        Select-String -SimpleMatch '气泡已弹出' -ErrorAction SilentlyContinue).Count
}

# ---- 启动 ---------------------------------------------------------------------
$env:DESKMAT_LOG = 'debug'
$spec = "$Title|$Body"
Write-Host ("启动 DeskMat（通知自检）: {0}" -f $exe)
Write-Host ("  自检内容: 「{0}」/「{1}」" -f $Title, $Body)
$process = Start-Process -FilePath $exe `
    -ArgumentList @('--no-appbar', '--notify-probe', $spec) `
    -PassThru

# ---- 等日志出现自检结果 --------------------------------------------------------
$deadline = (Get-Date).AddSeconds($TimeoutSeconds)
$popped = 0
$failedLine = $null
while ((Get-Date) -lt $deadline) {
    if (Test-Path $logDir) {
        $popped = @(Get-ChildItem $logDir -File -Recurse |
            Select-String -SimpleMatch '气泡已弹出' -ErrorAction SilentlyContinue).Count
        $failedLine = Get-ChildItem $logDir -File -Recurse |
            Select-String -SimpleMatch '气泡弹出失败' -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if ($popped -gt $baseline -or $failedLine) { break }
    }
    if ($process.HasExited) { break }
    Start-Sleep -Milliseconds 400
}

$checks += @{
    Name   = '进程正常启动（未立即退出）'
    Ok     = (-not $process.HasExited)
    Detail = if ($process.HasExited) { "已退出，ExitCode=$($process.ExitCode)" } else { "PID=$($process.Id)" }
}
$checks += @{
    Name   = '宿主自检弹出气泡成功（Shell_NotifyIconW 返回成功）'
    Ok     = ($popped -gt $baseline)
    Detail = if ($popped -gt $baseline) { "日志新增 {0} 条「气泡已弹出」" -f ($popped - $baseline) }
              else { "等 {0}s 没等到（日志目录: {1}）" -f $TimeoutSeconds, $logDir }
}
$checks += @{
    Name   = '没有出现气泡失败记录'
    Ok     = ($null -eq $failedLine)
    Detail = if ($failedLine) { $failedLine.Line.Trim() } else { '无「气泡弹出失败」日志' }
}

# ---- 主栏窗口在（预览模式，不动桌面） ------------------------------------------
Add-Type -AssemblyName WindowsBase -ErrorAction SilentlyContinue
if (-not ('DeskMatNotifyProbe' -as [type])) {
    Add-Type -Language CSharp -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

namespace DeskMatNotify
{
    public static class Native
    {
        public delegate bool EnumProc(IntPtr hwnd, IntPtr lParam);
        [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc proc, IntPtr lParam);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr hwnd, StringBuilder buffer, int size);
        [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);
        public const uint WM_CLOSE = 0x0010;

        public static IntPtr FindTopLevel(string className)
        {
            IntPtr hit = IntPtr.Zero;
            EnumProc proc = delegate (IntPtr hwnd, IntPtr lParam)
            {
                StringBuilder cls = new StringBuilder(256);
                GetClassNameW(hwnd, cls, 256);
                if (cls.ToString() == className) { hit = hwnd; return false; }
                return true;
            };
            EnumWindows(proc, IntPtr.Zero);
            return hit;
        }
    }
}
'@
}
$barWindow = [DeskMatNotify.Native]::FindTopLevel($barClass)
$checks += @{
    Name   = '主栏窗口已创建（预览模式启动成功）'
    Ok     = ($barWindow -ne [IntPtr]::Zero)
    Detail = if ($barWindow -ne [IntPtr]::Zero) { "hwnd=0x{0:X}" -f $barWindow.ToInt64() } else { "没找到窗口类 $barClass" }
}

# ---- 关闭 ---------------------------------------------------------------------
if ($KeepRunning) {
    Write-Host ''
    Write-Host ("DeskMat 保持运行（PID={0}）：看屏幕右下角气泡，或打开通知中心确认「{1}」。" -f $process.Id, $Title)
}
else {
    if ($barWindow -ne [IntPtr]::Zero) {
        [void][DeskMatNotify.Native]::PostMessageW($barWindow, [DeskMatNotify.Native]::WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero)
    }
    $process | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    if (-not $process.HasExited) {
        Write-Host '[WARN] 优雅关闭超时，改为强杀（预览模式未注册保留区，不会留空带）。'
        $process | Stop-Process -Force
    }
}

$failed = 0
Write-Host ''
Write-Host '=== 插件通知通路（U3b） ==='
foreach ($check in $checks) {
    $mark = 'PASS'
    if (-not $check.Ok) {
        $mark = 'FAIL'
        $failed = 1
    }
    Write-Host ("[{0}] {1}（{2}）" -f $mark, $check.Name, $check.Detail)
}
exit $failed
