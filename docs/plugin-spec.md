# 插件规范与版本兼容矩阵（C7）

> 本文件登记插件清单、API 版本与宿主版本之间的兼容规则，以及不兼容时的降级行为。
> 分层 ABI（L0~L3）见 [ADR-0001](adr/0001-plugin-abi.md)；清单字段与校验代码在
> `crates/deskmat-core/src/plugin.rs`。

## 1. 版本口径

- **插件 API 版本**：宿主对外暴露的契约版本，常量 `PLUGIN_API_VERSION`（当前 `0.1.0`），
  语义化 `MAJOR.MINOR.PATCH`，与宿主自身版本解耦。
- **插件清单版本**：清单里的 `version`（插件自身版本）与 `engines.deskmat`（插件要求的
  宿主 API 版本下界）。
- **宿主版本**：加载时传入 `Manifest::validate` 的当前宿主 API 版本。

## 2. 兼容规则（SemVer 判定）

判定函数：`SemVer::satisfied_by(host)`，规则与 core 实现一致：

| 阶段 | 条件 | 兼容结论 |
|---|---|---|
| `major = 0`（0.x 开发期） | 宿主 `major = 0`，且 `(host.minor, host.patch) >= (require.minor, require.patch)` | 兼容 |
| `major >= 1` | 宿主 `major == require.major`，且 `host >= require` | 兼容 |
| 其余 | 主版本不同，或宿主版本低于要求 | 不兼容 |

清单校验（`Manifest::validate`）同时拒绝：`id` / `display_name` 为空、`version` 非法
语义化版本、`manifest_version` 未知、`engines.deskmat` 非法或不满足。

## 3. 兼容状态矩阵（C7.2）

core 判定结果为 `CompatibilityStatus`，展示层据此决定图标状态：

| 状态 | 触发条件 | 图标 / 入口表现 | 说明文案 |
|---|---|---|---|
| `Compatible` | 清单合法且宿主满足 `engines.deskmat` | 正常可点击 | — |
| `HostTooOld` | `engines.deskmat` 可解析，但宿主版本低于要求 | **禁用态**（不消失） | 提示宿主版本过低，建议升级宿主 |
| `ManifestInvalid` | 清单缺字段、版本非法、schema 版本未知等 | **禁用态**（不消失） | 展示校验问题（`ManifestCheck::issues`）中的可读原因 |

> 降级原则：不兼容的插件**不得直接从界面消失**；入口保留为禁用态并给出原因，便于排查。
> 禁用态的实际渲染属于 UI 层，core 只产出状态与原因字符串。

## 4. 边界与未决项

- 跨大版本（如插件要求 `1.x`、宿主 `0.x`）的迁移策略待 API 稳定后补充。
- 远程市场的版本元信息、灰度与强制升级不在本规范范围。
