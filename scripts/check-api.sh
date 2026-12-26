#!/usr/bin/env bash
# 公开 API 基线比对（对应清单 A2.3 / H2.1）。
#
# 重新生成 deskmat-core 的公开 API 清单，与仓库根目录的 api.txt 基线逐条比对；
# 出现新增、删除或改动的公开符号时以非零退出码失败。
#
# 用法:
#   bash scripts/check-api.sh            # 比对基线
#   bash scripts/check-api.sh --update   # 用当前 API 刷新基线 api.txt
#
# 依赖: cargo-public-api（cargo install cargo-public-api）、nightly 工具链。
# 与 scripts/check-api.ps1 逻辑一致，供 Linux/CI 环境使用。

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
baseline="$root/api.txt"

update=0
if [[ "${1:-}" == "--update" ]]; then
  update=1
fi

# 生成当前公开 API（生产默认特征集，省略 blanket / auto trait / derived 实现噪声）。
mapfile -t current < <(cargo +nightly public-api -p deskmat-core -sss 2>/dev/null |
  grep -v '^$' | sort)

if (( update == 1 )); then
  {
    echo "# DeskMat 公开 API 基线（deskmat-core）"
    echo "# 生成命令: cargo +nightly public-api -p deskmat-core -sss"
    echo "# 说明: 仅记录生产默认特征集（不含 testing feature 的测试替身与契约函数）。"
    echo "# 比对: scripts/check-api.sh 重新生成清单并与本文件比对；CI 中意外新增/删除公开符号即失败。"
    echo "#"
    printf '%s\n' "${current[@]}"
  } > "$baseline"
  echo "已刷新 API 基线: $baseline (${#current[@]} 个符号)"
  exit 0
fi

# 读取基线，剔除注释头与空行。
# 注意: 数据行形如 `#[non_exhaustive] pub ...`，以 `#[` 开头，不能按 `#` 判定注释。
mapfile -t baseline_lines < <(
  grep -v '^$' "$baseline" |
  grep -v -E '^#( |$)' || true
)

printf '%s\n' "${baseline_lines[@]}" | sort > /tmp/deskmat-base.txt
printf '%s\n' "${current[@]}" | sort > /tmp/deskmat-cur.txt

# comm -13: 仅在当前清单、不在基线（新增）；comm -23: 仅在基线、不在当前（删除）。
mapfile -t added < <(comm -13 /tmp/deskmat-base.txt /tmp/deskmat-cur.txt)
mapfile -t removed < <(comm -23 /tmp/deskmat-base.txt /tmp/deskmat-cur.txt)

if (( ${#added[@]} > 0 || ${#removed[@]} > 0 )); then
  echo "公开 API 与基线不一致:"
  if (( ${#added[@]} > 0 )); then
    echo "  新增:"
    printf '    + %s\n' "${added[@]}"
  fi
  if (( ${#removed[@]} > 0 )); then
    echo "  删除:"
    printf '    - %s\n' "${removed[@]}"
  fi
  echo "如为有意变更，请运行: bash scripts/check-api.sh --update"
  exit 1
fi

echo "公开 API 与基线一致 (${#current[@]} 个符号)"
exit 0
