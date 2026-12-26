# 公开 API 基线比对（对应清单 A2.3 / H2.1）。
#
# 重新生成 deskmat-core 的公开 API 清单，与仓库根目录的 api.txt 基线逐条比对；
# 出现新增、删除或改动的公开符号时以非零退出码失败。
#
# 用法:
#   pwsh scripts/check-api.ps1            # 比对基线
#   pwsh scripts/check-api.ps1 -Update    # 用当前 API 刷新基线 api.txt
#
# 依赖: cargo-public-api（cargo install cargo-public-api）、nightly 工具链。

param(
    [switch]$Update
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$baseline = Join-Path $root "api.txt"

# 生成当前公开 API（生产默认特征集，省略 blanket / auto trait / derived 实现噪声）。
$current = & cargo +nightly public-api -p deskmat-core -sss 2>$null |
    Where-Object { $_ -ne "" } |
    Sort-Object

if ($Update) {
    $header = @(
        "# DeskMat 公开 API 基线（deskmat-core）",
        "# 生成命令: cargo +nightly public-api -p deskmat-core -sss",
        "# 说明: 仅记录生产默认特征集（不含 testing feature 的测试替身与契约函数）。",
        "# 比对: scripts/check-api.ps1 重新生成清单并与本文件比对；CI 中意外新增/删除公开符号即失败。",
        "#"
    )
    $body = ($header + $current) -join "`n"
    $body = $body -replace "`r`n", "`n"
    [System.IO.File]::WriteAllText(
        $baseline,
        $body,
        (New-Object System.Text.UTF8Encoding($false))
    )
    Write-Host "已刷新 API 基线: $baseline ($($current.Count) 个符号)"
    exit 0
}

# 读取基线，剔除注释头与空行。
# 注意: 数据行形如 `#[non_exhaustive] pub ...`，以 `#[` 开头，不能按 `#` 判定注释。
$baselineLines = @(Get-Content $baseline |
    Where-Object { $_ -ne "" -and -not $_.StartsWith("# ") -and $_ -ne "#" })

$baselineSet = [System.Collections.Generic.HashSet[string]]::new(
    [System.StringComparer]::Ordinal
)
foreach ($line in $baselineLines) { [void]$baselineSet.Add($line) }

$currentSet = [System.Collections.Generic.HashSet[string]]::new(
    [System.StringComparer]::Ordinal
)
foreach ($line in $current) { [void]$currentSet.Add($line) }

$added = @($current | Where-Object { -not $baselineSet.Contains($_) })
$removed = @($baselineLines | Where-Object { -not $currentSet.Contains($_) })

if ($added.Count -gt 0 -or $removed.Count -gt 0) {
    Write-Host "公开 API 与基线不一致:" -ForegroundColor Red
    if ($added.Count -gt 0) {
        Write-Host "  新增:"
        $added | ForEach-Object { Write-Host "    + $_" }
    }
    if ($removed.Count -gt 0) {
        Write-Host "  删除:"
        $removed | ForEach-Object { Write-Host "    - $_" }
    }
    Write-Host "如为有意变更，请运行: pwsh scripts/check-api.ps1 -Update"
    exit 1
}

Write-Host "公开 API 与基线一致 ($($current.Count) 个符号)"
exit 0
