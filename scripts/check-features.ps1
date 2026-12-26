# 特性开关门禁（对应清单 A5.2）。
#
# 验证可选模块 feature 的最小 / 最大组合都能编译：
#   - `--no-default-features`：不启用托盘 / 自动更新 / 遥测；
#   - `--all-features`：启用全部可选模块。
#
# shell 依赖 Win32 链接，本脚本只能在 Windows 上运行；Linux 公共 runner 不执行。
#
# 用法:
#   pwsh scripts/check-features.ps1

$ErrorActionPreference = "Stop"

$cases = @(
    @{ Name = "no-default"; Args = @("--no-default-features", "-p", "deskmat-shell") },
    @{ Name = "all-features"; Args = @("--all-features", "-p", "deskmat-shell") }
)

$failed = $false
foreach ($case in $cases) {
    Write-Host "== feature 组合: $($case.Name) =="
    & cargo build @($case.Args)
    if ($LASTEXITCODE -ne 0) {
        $failed = $true
    }
}

if ($failed) {
    Write-Host "特性开关门禁未通过（存在编译失败的 feature 组合）" -ForegroundColor Red
    exit 1
}

Write-Host "特性开关门禁通过（no-default / all-features 均可编译）"
exit 0
