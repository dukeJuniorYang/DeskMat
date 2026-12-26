# 依赖门禁（对应清单 A6.2 / H5.1）。
#
# A6.2：`deskmat-core` 直接依赖白名单，只允许 `thiserror`，其余第三方依赖一律失败。
# H5.1：每个 crate 的第三方直接依赖数量不超过上限；工作区内部 path 依赖不计入数量。
#
# 用法:
#   pwsh scripts/check-deps.ps1

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

# A6.2：core 直接依赖白名单。
$coreWhitelist = @("thiserror")
# 工作区内部 path 依赖：H5.1 计数时不计为第三方。
$internalCrates = @("deskmat-core", "deskmat-platform-win32")
# H5.1：单个 crate 的第三方直接依赖上限。
$maxThirdPartyDeps = 6

# 读取一个 Cargo.toml 的 `[dependencies]` 直接依赖名（不含 dev-dependencies）。
function Get-DirectDependencies {
    param([string]$CargoToml)
    $deps = [System.Collections.Generic.List[string]]::new()
    $section = ""
    foreach ($line in Get-Content $CargoToml) {
        $trimmed = $line.Trim()
        if ($trimmed -eq "" -or $trimmed.StartsWith("#")) {
            continue
        }
        if ($trimmed -match "^\[(.+)\]$") {
            $section = $matches[1].Trim()
            continue
        }
        if ($section -ne "dependencies") {
            continue
        }
        if ($trimmed -match "^(.+?)\s*=") {
            $dep = $matches[1].Trim() -replace "\.workspace$", ""
            $deps.Add($dep)
        }
    }
    return $deps
}

$failed = $false
$cargoFiles = Get-ChildItem -Path (Join-Path $root "crates") -Recurse -Filter "Cargo.toml"

foreach ($file in $cargoFiles) {
    $crate = $file.Directory.Name
    $deps = @(Get-DirectDependencies $file.FullName)
    $thirdParty = @($deps | Where-Object { $internalCrates -notcontains $_ })
    $thirdPartyCount = $thirdParty.Count

    if ($thirdPartyCount -gt $maxThirdPartyDeps) {
        Write-Host "[$crate] 第三方直接依赖 ${thirdPartyCount} 个，超过上限 ${maxThirdPartyDeps}:" -ForegroundColor Red
        $thirdParty | ForEach-Object { Write-Host "  - $_" }
        $failed = $true
    } else {
        Write-Host "[$crate] 第三方直接依赖 ${thirdPartyCount}/${maxThirdPartyDeps}"
    }

    if ($crate -eq "deskmat-core") {
        $illegal = @($deps | Where-Object { $coreWhitelist -notcontains $_ })
        if ($illegal.Count -gt 0) {
            Write-Host "[deskmat-core] 出现白名单外直接依赖:" -ForegroundColor Red
            $illegal | ForEach-Object { Write-Host "  - $_" }
            $failed = $true
        }
    }
}

if ($failed) {
    Write-Host "依赖门禁未通过（core 白名单 / 第三方依赖上限）" -ForegroundColor Red
    exit 1
}

Write-Host "依赖门禁通过（core 白名单 + 每 crate 第三方直接依赖上限 ${maxThirdPartyDeps}）"
exit 0
