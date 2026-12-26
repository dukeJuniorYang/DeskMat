#!/usr/bin/env bash
# 依赖门禁（对应清单 A6.2 / H5.1）。
#
# A6.2：`deskmat-core` 直接依赖白名单，只允许 `thiserror`，其余第三方依赖一律失败。
# H5.1：每个 crate 的第三方直接依赖数量不超过上限；工作区内部 path 依赖不计入数量。
# 与 scripts/check-deps.ps1 逻辑一致，供 Linux/CI 环境使用。
#
# 用法:
#   bash scripts/check-deps.sh

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# A6.2：core 直接依赖白名单（空格分隔）。
core_whitelist="thiserror"
# 工作区内部 path 依赖：H5.1 计数时不计为第三方（空格分隔）。
internal_crates="deskmat-core deskmat-platform-win32"
# H5.1：单个 crate 的第三方直接依赖上限。
max_third_party=6

failed=0

for toml in "$root"/crates/*/Cargo.toml; do
  crate="$(basename "$(dirname "$toml")")"

  mapfile -t deps < <(
    awk '
      /^\[/{section=$0; next}
      /^[[:space:]]*#/ || /^[[:space:]]*$/{next}
      section == "[dependencies]" && $0 ~ /=/ {
        line=$0
        sub(/=.*/, "", line)
        gsub(/^[[:space:]]+|[[:space:]]+$/, "", line)
        sub(/\.workspace$/, "", line)
        print line
      }
    ' "$toml"
  )

  third_party=()
  for dep in ${deps[@]:-}; do
    [[ -z "$dep" ]] && continue
    if ! grep -qw "$dep" <<<"$internal_crates"; then
      third_party+=("$dep")
    fi
  done

  count=${#third_party[@]}
  if (( count > max_third_party )); then
    echo "[$crate] 第三方直接依赖 $count 个，超过上限 $max_third_party: ${third_party[*]}"
    failed=1
  else
    echo "[$crate] 第三方直接依赖 $count/$max_third_party"
  fi

  if [[ "$crate" == "deskmat-core" ]]; then
    for dep in ${deps[@]:-}; do
      [[ -z "$dep" ]] && continue
      if ! grep -qw "$dep" <<<"$core_whitelist"; then
        echo "[deskmat-core] 出现白名单外直接依赖: $dep"
        failed=1
      fi
    done
  fi
done

if (( failed != 0 )); then
  echo "依赖门禁未通过（core 白名单 / 第三方依赖上限）"
  exit 1
fi

echo "依赖门禁通过（core 白名单 + 每 crate 第三方直接依赖上限 $max_third_party）"
exit 0
