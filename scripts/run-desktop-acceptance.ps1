# 真机桌面验收入口：把 exe 图标资源、主栏几何、任务栏/多屏矩阵、读屏、自动隐藏、保留区稳定性、悬停浮层、托盘、插件通知、命令行按钮、界面布局口径十一套脚本串成一次运行。
#
# 这几项都要真的起进程、真的读屏幕、真的挪鼠标，CI 的无人会话跑不了，
# 所以它们不进 `cargo xtask gate` 的默认步骤；本地提交前用
#
#   cargo xtask desktop                  # 全跑
#   cargo xtask gate --desktop           # 静态门禁 + 真机验收
#   cargo xtask desktop -Only autohide,tray
#
# 无交互桌面时自动跳过（退出码 0），避免在 CI 上误判为失败。
#
# 用法：
#   pwsh -NoProfile -File scripts/run-desktop-acceptance.ps1 [-Only icon,geometry,edges,a11y,autohide,reserve,flyout,tray,notify,console,panel] [-Skip ...] [-Plugins 6]

[CmdletBinding()]
param(
    [string]$Only = '',
    [string]$Skip = '',
    [int]$Plugins = 6,
    [switch]$NoCapture
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$stages = [ordered]@{
    icon     = 'run-icon-check.ps1'
    geometry = 'run-appbar-acceptance.ps1'
    edges    = 'run-edge-matrix.ps1'
    a11y     = 'run-appbar-a11y.ps1'
    autohide = 'run-autohide-check.ps1'
    reserve  = 'run-reserve-check.ps1'
    flyout   = 'run-flyout-check.ps1'
    tray     = 'run-tray-check.ps1'
    notify   = 'run-notify-check.ps1'
    console  = 'run-console-check.ps1'
    panel    = 'run-panel-check.ps1'
}

# 无交互桌面（CI runner / 服务会话）：跑不了 GUI 验收，跳过而不是失败。
if ($env:CI -and $env:CI -ne 'false' -and $env:CI -ne '0') {
    Write-Output "检测到 CI 环境（无交互桌面），跳过真机桌面验收"
    exit 0
}
if (-not [System.Environment]::UserInteractive) {
    Write-Output "当前会话不是交互桌面，跳过真机桌面验收"
    exit 0
}
if ($env:SESSIONNAME -and $env:SESSIONNAME -like 'Services*') {
    Write-Output "当前会话为服务会话（$env:SESSIONNAME），跳过真机桌面验收"
    exit 0
}

$selected = if ($Only) { $Only -split ',' | ForEach-Object { $_.Trim() } } else { $stages.Keys }
$skipped = if ($Skip) { $Skip -split ',' | ForEach-Object { $_.Trim() } } else { @() }
foreach ($name in $selected) {
    if (-not $stages.Contains($name)) { throw "未知验收阶段：$name（可选：$($stages.Keys -join ', ')）" }
}

$results = [System.Collections.Generic.List[object]]::new()
$failed = 0
$started = Get-Date

foreach ($name in $selected) {
    if ($skipped -contains $name) {
        $results.Add([pscustomobject]@{ 阶段 = $name; 结果 = 'SKIP'; 耗时 = '' })
        continue
    }

    $script = Join-Path $PSScriptRoot $stages[$name]
    if (-not (Test-Path $script)) {
        $results.Add([pscustomobject]@{ 阶段 = $name; 结果 = 'MISSING'; 耗时 = '' })
        $failed++
        continue
    }

    Write-Output ""
    Write-Output ("=== {0}：{1} ===" -f $name, $stages[$name])
    $stageArgs = @('-NoProfile', '-File', $script)
    switch ($name) {
        'geometry' { if (-not $NoCapture) { $stageArgs += '-Capture' } }
        'a11y' { $stageArgs += @('-Plugins', "$Plugins") }
        default { }
    }

    $stageStart = Get-Date
    & pwsh @stageArgs
    $code = $LASTEXITCODE
    $elapsed = [int]((Get-Date) - $stageStart).TotalSeconds
    if ($code -eq 0) {
        $results.Add([pscustomobject]@{ 阶段 = $name; 结果 = 'PASS'; 耗时 = "$elapsed s" })
    } else {
        $results.Add([pscustomobject]@{ 阶段 = $name; 结果 = "FAIL($code)"; 耗时 = "$elapsed s" })
        $failed++
    }
}

Write-Output ""
$results | Format-Table -AutoSize | Out-String | Write-Output
Write-Output ("真机桌面验收：{0} 个阶段，{1} 个失败，总耗时 {2} 秒" -f $results.Count, $failed, [int]((Get-Date) - $started).TotalSeconds)
if ($failed -gt 0) { exit 1 }
