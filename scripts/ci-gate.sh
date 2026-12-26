#!/usr/bin/env bash
# Gitee CI 门禁（Linux 公共 runner 可运行的部分）。
#
# 对应清单 H4.1 / A2.3 / H2.2。这里只执行不依赖 Win32 链接的 core 范围门禁：
#   格式 / core clippy / core 单测 / core 文档 / 许可证与漏洞 / 依赖门禁 / 公开 API 基线。
#
# 平台层与 shell 的全量构建、集成测试依赖 Win32/MSVC，只能在 Windows 自托管 agent 上跑，
# 见 gitee 流水线中标记为 “Windows 全量构建” 的阶段（当前未启用）。
#
# 前置:  runner 上已装好 rustup/cargo；stable（rustfmt, clippy）+ nightly 工具链。

set -euo pipefail

echo "== 1/6 格式检查 =="
cargo fmt -- --check

echo "== 2/6 core clippy（deny warnings）=="
cargo clippy -p deskmat-core --all-targets -- -D warnings

echo "== 3/6 core 单元测试 =="
cargo test -p deskmat-core

echo "== 4/6 core 文档 =="
cargo doc -p deskmat-core --no-deps

echo "== 5/7 许可证 / 漏洞检查 =="
cargo deny check

echo "== 6/7 依赖门禁（core 白名单 + 第三方依赖上限）=="
bash scripts/check-deps.sh

echo "== 7/7 公开 API 基线比对 =="
bash scripts/check-api.sh

echo "Linux core 门禁全部通过"
