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

### 清单 JSON 字段（`manifest.json`，UTF-8）

| JSON 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `id` | string | 是 | 插件标识，字符集 `[a-z0-9-]`，须与目录名一致 |
| `displayName` | string | 是 | 显示名称 |
| `version` | string | 是 | 插件自身语义化版本 |
| `icon` | string | 否 | 图标资源路径，相对插件根 |
| `capabilities` | string[] | 否 | 声明的能力（权限）列表 |
| `kind` | string | 否 | `declarative` / `wasm` / `panel` / `native-process`，默认 `wasm` |
| `preview` | string | 否 | `none` / `buttons` / `live` |
| `engines.deskmat` | string | 否 | 要求的宿主 API 版本下界，默认当前 `PLUGIN_API_VERSION` |

> shell 读取清单后映射为 core `Manifest`；字段缺失 / 非法记入 `LoadFailure.issues`。
> 目录布局与安装格式见 [ADR-0005](adr/0005-plugin-directory-layout.md)。

### 能力（权限）名表

`capabilities` 为授权候选；所有敏感能力调用经同一权限检查点判定，业务侧不得绕过。

| 能力名 | 对应上下文方法 | 说明 | v0.1 口径 |
|---|---|---|---|
| `notify` | `notify` | 系统通知 | 未授予则不投递（no-op） |
| `badge` | `set_badge` | 图标徽标数字 | 未授予则不更新 |
| `progress` | `set_progress` | 图标进度 | 未授予则不更新 |
| `preview.actions` | `set_preview_actions` | 悬停预览按钮组 | 未授予则不注册 |
| `storage.read` | 私有存储读 | 预留 | 私有存储默认放行，不挂能力门 |
| `storage.write` | 私有存储写 / 删 | 预留 | 同上，边界由命名空间隔离与配额约束 |
| `clipboard.read` | 剪贴板读 | 预留 | 暂无对应宿主方法 |

- **判定语义**：`request_capability(name)` 返回 `bool`（已授予 `true`，未声明 / 未授予 / 已撤销 `false`）；void 能力未授权按 best-effort 空操作处理，不向 guest 返回错误（ADR-0007）。
- **询问链路**：`Unknown` 状态首次访问时经 `PermissionPrompter` 弹原生“允许 / 拒绝”消息框（正文含插件名 / 能力名 / 用途），允许即 `grant` 放行、拒绝即 `deny`；未声明能力不进入询问。弹窗询问失败按拒绝兜底。
- **拒绝粘性**：被拒绝的能力后续不再重复询问；撤销后立即回到未授予状态（`Unknown`，下次访问重新判定）。设置面板权限段按“插件 × 能力”列出已授权限并逐项撤销，撤销即时经注册表 `revoke_capability` 回到 `Unknown` 并重刷列表。非缺省（`Granted` / `Denied`）授权状态序列化为 `permissions.json`，启动读回灌入授权检查点；文件缺失 / 损坏回退空状态，不阻断启动。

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

## 4. 存储隔离（D5）

- **命名空间（D5.1）**：每个插件的私有键归在 [`StorageNamespace`]（按插件 `id` 前缀）
  之下，跨插件键名在命名层不相交。物理目录隔离与读取限制由 shell/IO 层强制，core 只给
  命名规则；键内路径穿越字符（`..` 等）由 IO 层落盘前过滤。
- **配额（D5.2）**：单插件存储上限 `STORAGE_QUOTA_BYTES`（50 MiB）；写入前由
  `check_storage_quota` 判定允许 / 超额，超额写入被拒绝并提示。
- **卸载清理（D5.3）**：卸载后删除其存储目录，由 shell/IO 层执行，core 不涉及。

## 5. 加载失败隔离（C6）

- **批量归集（C6.1）**：加载管线按来源逐条处理，单插件失败计入 [`LoadReport::failed`]，
  不中断其余条目；成功条目进入 `loaded`。单个 WASM 实例崩溃不影响宿主与其他插件的
  隔离执行由运行时接线。
- **失败定位（C6.2）**：[`LoadFailure`] 携带来源（目录 / 文件名）、可解析的插件 id 与
  问题明细（字段 + 原因）；清单非法时 `plugin_id` 为 `None`，用来源兜底定位。

## 6. 边界与未决项

- 跨大版本（如插件要求 `1.x`、宿主 `0.x`）的迁移策略待 API 稳定后补充。
- 远程市场的版本元信息、灰度与强制升级不在本规范范围。
