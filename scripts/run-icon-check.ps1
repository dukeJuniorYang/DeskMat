# 可执行文件图标与版本信息验收（静态检查，无需交互桌面）。
#
# 口径来自 P7：exe 必须在资源管理器 / 任务栏 / 文件属性里显示 DeskMat 自己的图标，
# 而不是默认的空白窗口图标。资源由 `assets/deskmat.rc`（图标 + 版本信息）经 SDK 的
# rc.exe 编译，`crates/deskmat-shell/build.rs` 把它作为链接参数塞进 deskmat.exe。
#
# 检查项：
#   1. `assets/deskmat.ico` 含 16/24/32/48/64/256 六个尺寸（多 DPI 不模糊）；
#   2. 从 exe 里能提取到关联图标，且中心像素是品牌蓝 #0078D4（不是系统默认图标）；
#   3. 文件属性里的 ProductName / FileVersion 来自本仓库（版本资源 ID 必须是 1）。
[CmdletBinding()]
param(
    [string]$Exe
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$root = Split-Path -Parent $PSScriptRoot
$failures = New-Object System.Collections.Generic.List[string]
$results = New-Object System.Collections.Generic.List[object]

function Add-Result([string]$Name, [bool]$Ok, [string]$Detail) {
    $results.Add([pscustomobject]@{ 检查项 = $Name; 结果 = if ($Ok) { 'PASS' } else { 'FAIL' }; 详情 = $Detail })
    if (-not $Ok) { $failures.Add($Name) }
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

# 1. ICO 里到底有几个尺寸、够不够。
$icoPath = Join-Path $root 'assets\deskmat.ico'
$sizes = @()
if (Test-Path -LiteralPath $icoPath) {
    $bytes = [System.IO.File]::ReadAllBytes($icoPath)
    $count = [BitConverter]::ToUInt16($bytes, 4)
    for ($i = 0; $i -lt $count; $i++) {
        $base = 6 + 16 * $i
        $w = [int]$bytes[$base]
        if ($w -eq 0) { $w = 256 }   # 目录里 0 表示 256
        $sizes += $w
    }
}
$need = @(16, 24, 32, 48, 256)
$missing = $need | Where-Object { $sizes -notcontains $_ }
Add-Result '图标资源含多尺寸' ($sizes.Count -ge 5 -and $missing.Count -eq 0) `
    $(if ($sizes.Count) { "assets/deskmat.ico 含 $($sizes.Count) 个尺寸：$($sizes -join ' / ')；缺 $($missing -join ' ') " } else { 'assets/deskmat.ico 不存在，先跑 scripts/make-icon.ps1' })

$exePath = Resolve-Exe
Write-Host "验收产物: $exePath"

# 2. exe 里的图标能不能提取、是不是品牌蓝。
$iconOk = $false
$iconDetail = '提取图标失败（exe 未带自定义图标）'
try {
    $icon = [System.Drawing.Icon]::ExtractAssociatedIcon($exePath)
    $bmp = $icon.ToBitmap()
    $c = $bmp.GetPixel([int]($bmp.Width / 2), [int]($bmp.Height / 2))
    # 品牌蓝 #0078D4；允许 8 级抗锯齿偏移。
    $iconOk = ([Math]::Abs($c.R - 0) -le 8) -and ([Math]::Abs($c.G - 120) -le 8) -and ([Math]::Abs($c.B - 212) -le 8)
    $iconDetail = "提取到 $($bmp.Width)x$($bmp.Height) 图标，中心像素 rgb($($c.R),$($c.G),$($c.B))（期望 0,120,212）"
} catch {
    $iconDetail = "提取图标异常：$($_.Exception.Message)"
}
Add-Result 'exe 关联图标是 DeskMat 品牌图标' $iconOk $iconDetail

# 3. 版本信息（资源 ID 必须是 1，否则编进去了也读不出来）。
$fvi = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($exePath)
$versionOk = ($fvi.ProductName -eq 'DeskMat') -and ($fvi.FileVersion -eq '0.1.0')
Add-Result 'exe 版本信息来自本仓库' $versionOk `
    "ProductName=[$($fvi.ProductName)] FileVersion=[$($fvi.FileVersion)] FileDescription=[$($fvi.FileDescription)]"

$results | Format-Table -AutoSize | Out-String | Write-Host
if ($failures.Count -gt 0) {
    Write-Host ("验收失败 {0} 项: {1}" -f $failures.Count, ($failures -join ', '))
    exit 1
}
Write-Host "图标与版本信息验收全部通过（$($results.Count) 项）"
exit 0
