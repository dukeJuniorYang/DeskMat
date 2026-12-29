# ADR-0007：L1 跨边界错误契约（host 导入是否向 guest 透出错误枚举）

| 项目 | 内容 |
|---|---|
| **状态** | 已采纳（2026-12-30 决策） |
| **日期** | 2026-12-30 |
| **相关检查项** | A1.3、C2、C6.1、A3.1 |
| **影响范围** | `deskmat-plugin-wasm/wit` 接口签名、core `PluginContext` / `PluginStorage` 契约；L2/L3 跨进程 IPC 错误码表 |

---

## 1. 背景

组件模型 WIT（`deskmat:l1` world）当前 `host` 导入函数签名全为 `void` / `bool` / `option` /
基本类型，未定义 `result<_, E>` 与错误枚举；`plugin` 导出钩子同样不返回错误。需要拍板：
**跨边界是否需要一套 WIT 错误类型，把宿主函数失败透出给 guest。**

错误在两个方向上发生，必须分开看：

- **方向① 宿主 → guest（钩子调用）**：宿主调用 guest 导出（`activate` / `on-event` /
  `on-config-changed` 等）。失败是 guest 自身陷阱、燃料耗尽、epoch 中断或解码错误。这类错误
  由 `classify_call` 在宿主边界内归类为 `Error::Timeout` / `Error::Plugin`，归集到
  `HookFailure`，**不回传给 guest**（guest 此时已不可用）。这条边界不需要 WIT 错误类型。
- **方向② guest → 宿主（host 导入）**：guest 调用宿主导入
  （`request-capability` / `notify` / `set-badge` / `set-progress` /
  `set-preview-actions` / `storage-get` / `storage-set` / `storage-remove`）。宿主函数
  的执行结果需要表达给 guest。

## 2. 不可协商的约束

| 编号 | 约束 | 来源 / 核实 |
|---|---|---|
| S-1 | core 保持纯决策、零引擎依赖；`PluginContext` / `PluginStorage` 不引入 wasmtime / 组件模型类型 | ADR-0004 分层铁律 |
| S-2 | guest 不可信，故障必须在宿主边界内收敛，不得把宿主内部崩溃细节暴露给 guest | A1.3 / C-2 |
| S-3 | 错误归类收口在 `deskmat-plugin-wasm` 适配器；core 只保留统一 `Error` 枚举与归类决策 | 分层矩阵 |
| S-4 | 既有返回语义不回退：能力授权用 `bool`、存储未命中用 `option` `none`，不另起错误通道 | ADR-0006 S-5 |

## 3. 候选方案

### 方案 A（采纳）：L1 host 导入保持 best-effort，不定义跨边界错误枚举

host 导入不引入 `result<_, E>`，也不在 WIT 定义错误枚举；失败按既有返回值或宿主侧日志归集：

| host 导入 | 现有返回 | 失败 / 拒绝语义表达 |
|---|---|---|
| `request-capability` | `bool` | 未授权 / 未装配按 `false`（决策值，非错误） |
| `notify` / `set-badge` / `set-progress` / `set-preview-actions` | `void` | best-effort UI 委托；投递失败记日志，不回 guest |
| `storage-get` | `option<string>` | 未命中 = `none`；IO 失败按 `none` 收敛 |
| `storage-set` / `storage-remove` | `void` | 配额拒绝 / IO 失败记日志归集，不回 guest |

core `PluginContext` / `PluginStorage` trait 保持无 `Result`，不牵动 core 契约、全部 Fake
替身、shell 实现与适配器。

**理由**：

- L1 guest 跑在宿主进程内沙箱，按不可信对待；把宿主内部错误细节透出给 guest 收益低。
- UI 委托（徽标 / 进度 / 通知 / 预览按钮）本就是异步投递，guest 侧无需感知成败。
- 存储配额 / 目录问题属于 guest 重试不会自愈的故障，静默拒绝 + 宿主日志即可。
- 避免为一个最小沙箱契约提前引入错误码表，反过来锁死 L2/L3 的 IPC 错误语义。

### 方案 B（推迟到 L2 / L3）：完整 `result` 错误契约

host 函数统一包 `result<Payload, host-error>`，WIT 定义错误枚举并附可读描述字符串；core
trait 方法改返回 `Result<_, Error>`，适配器把 core `Error` 映射为 WIT 错误变体。

**触发条件**：L2（浏览器 / 网页插件）或 L3（外部进程）跨进程 IPC 真正需要错误码表做重试、
用户展示或故障诊断时再落地。对应 ADR-0001 遗留的「JSON-RPC 方法清单与错误码表」。

## 4. core 错误变体 → 预留 WIT 错误枚举对照

方案 B 落地时的映射预留（本轮**不实现**，仅记录口径，避免后期重新归类）：

| core `Error` 变体 | 预留 WIT `host-error` | 是否属 host 导入返回语义 |
|---|---|---|
| `PermissionDenied` | `permission-denied` | 是 |
| `InvalidArgument` | `invalid-argument` | 是 |
| `Io` | `io-failure` | 是 |
| `InvalidState` | `invalid-state` | 是 |
| `Unsupported` | `unsupported` | 是 |
| `Platform` | — | 否：宿主平台内部错误，不透出 |
| `Plugin` | — | 否：属方向① guest 自身故障归类 |
| `Config` / `Protocol` | — | 否：宿主配置 / 内部通信错误 |
| `Timeout` | — | 否：属方向① 钩子超时归类 |

> 可读描述：方案 B 时错误枚举之外再附一条 `string` 诊断消息；当前 L1 诊断只进宿主日志与
> `HookFailure`，不跨边界传递。

## 5. 决策结论

- L1 WIT `host` / `plugin` 接口**不定义** `result<_, E>` 与错误枚举；现有 `void` / `bool` /
  `option` 签名保持不变。
- core `PluginContext` / `PluginStorage` 维持无 `Result`；跨边界错误归类沿用
  `classify_call`（方向①）与宿主侧日志归集（方向②）。
- 完整错误码表随 L2/L3 跨进程 IPC 需求再定，映射口径见 §4 预留对照。

## 6. 落实与校验

- 本轮不改 WIT 签名、不改 core trait；决策回填 roadmap / 台账 / SDLC 清单与 ADR-0001 /
  ADR-0004 相关措辞。
- 门禁：`cargo run -q -p xtask --offline gate` 全绿，API 基线不变。
