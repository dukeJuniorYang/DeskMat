# DeskMat 本地 demo 启动脚本：部署演示插件并启动桌面应用。
#
# 用法（仓库根目录）：
#   pwsh scripts/run-demo.ps1
#
# 脚本会把 tests/fixtures/guest-hello 产物部署到用户插件目录
# (%LOCALAPPDATA%\DeskMat\plugins\hello)，再启动 release 或 debug 二进制。

$ErrorActionPreference = 'Stop'

# 定位仓库根（脚本位于 <root>/scripts/）。
$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $scriptDir
Set-Location $root

# 1. 确保 L1 guest 组件产物已构建；缺失时经 xtask fixtures 统一构建。
$guestWasm = Join-Path $root 'tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm'
if (-not (Test-Path $guestWasm)) {
    Write-Host "未找到 guest-hello 产物，先构建 fixtures..."
    cargo run -q -p xtask fixtures
}

# 2. 部署演示插件到用户插件目录（清单 id 必须与目录名一致）。
$pluginDir = Join-Path $env:LOCALAPPDATA 'DeskMat/plugins/hello'
New-Item -ItemType Directory -Force -Path $pluginDir | Out-Null

$manifest = @'
{
  "id": "hello",
  "displayName": "Hello Demo",
  "version": "1.0.0",
  "icon": "icon.png",
  "kind": "wasm",
  "capabilities": [],
  "engines": { "deskmat": "0.1.0" }
}
'@
Set-Content -Path (Join-Path $pluginDir 'manifest.json') -Value $manifest -Encoding UTF8
Copy-Item $guestWasm -Destination (Join-Path $pluginDir 'plugin.wasm') -Force

# 3. 选择可执行文件：优先 release，其次 debug；都缺失时先编译。
$releaseExe = Join-Path $root 'target/release/deskmat.exe'
$debugExe = Join-Path $root 'target/debug/deskmat.exe'
$exe = if (Test-Path $releaseExe) {
    $releaseExe
}
elseif (Test-Path $debugExe) {
    $debugExe
}
else {
    Write-Host '未发现编译产物，先执行 cargo build -p deskmat-shell'
    cargo build -p deskmat-shell
    $debugExe
}

# 4. 以 debug 级别日志启动，便于在 %LOCALAPPDATA%\DeskMat\logs 观察装配与钩子派发。
$env:DESKMAT_LOG = 'debug'
Write-Host "启动 DeskMat demo: $exe"
& $exe
