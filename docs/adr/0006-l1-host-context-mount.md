# ADR-0006：L1 宿主上下文挂载模型（PluginContext 如何到达 WASM 宿主函数）

| 项目 | 内容 |
|---|---|
| **状态** | 已采纳（2026-12-27 决策） |
| **日期** | 2026-12-27 |
| **相关检查项** | A1.3、C2、C3.1、A4 |
| **影响范围** | `deskmat-plugin-wasm` 实例状态与宿主函数转发；core `Plugin` / `PluginContext` 契约后续在装配层对齐 |

---

## 1. 背景

ADR-0001 确定 L1 插件跑在宿主进程内 WASM 沙箱，插件只能经 `PluginContext` 影响宿主。
core 契约当前以 `Plugin::activate(&mut self, ctx: &mut dyn PluginContext)` 的**借用**形式按激活
批次传入上下文。wasmtime 的宿主函数（host function）在 guest 调用时由 `Linker` 闭包触发，
闭包只能经 `Caller<'_, HostState>` 访问 Store 状态——这带来一个归属问题：**钩子窗口内的
`&mut dyn PluginContext` 借用，如何安全到达宿主函数**。

## 2. 不可协商的约束

| 编号 | 约束 | 来源 / 核实 |
|---|---|---|
| S-1 | wasmtime `Linker<T>` / `Store<T>` 的状态 `T: 'static`，不能保存非静态借用 | `wasmtime-52.0.1` `linker.rs` / `store.rs` 已核实 |
| S-2 | core `Plugin: Send`，因此 `WasmPlugin` 与其 Store 状态必须可跨线程传递 | `deskmat-core` `plugin.rs` |
| S-3 | `PluginContext` 归上层装配拥有；L1 适配器不跨钩子持有上下文引用 | 分层铁律 / ADR-0001 |
| S-4 | 不在本 crate 引入原始指针 `unsafe`；unsafe 收口在 `deskmat-platform-win32` | 分层铁律（ADR-0004 S-4） |
| S-5 | 上下文未装配、跨边界读取失败或能力名非法时，能力查询一律按**拒绝**处理（deny-by-default） | C2 权限检查点 |

## 3. 候选方案

### 方案 A：Store 持有 owned 上下文转发器（采纳）

`HostState` 内放一个 `Option<Box<dyn PluginContext>>`（owned、`'static`、`Send`）。注册表为
每个插件装配好上下文（委托权限检查点 / UI 委托 / 私有存储）后，经适配器接缝把转发器装入实例
Store；宿主函数只经该转发器调用上下文，不直接持有上层借用。

- 优点：满足 `T: 'static` 与 `Send`；无 `unsafe`；转发器生命周期与实例一致，天然支持实例间隔离。
- 代价：需要装配层在激活前完成上下文挂载；core trait 上的借用参数与 owned 转发器需在装配层对齐。

### 方案 B：线程局部当前钩子槽（拒绝）

在钩子开始时把上下文绑到 thread-local，结束时解绑；宿主函数从线程局部读取。

- 拒绝原因：绑定关系隐式；F3 运行时可能发生线程迁移，thread-local 跨线程不可靠；与 ADR-0003
  的 std 线程 + channel 模型难以对齐。

### 方案 C：Store 保存原始指针借用（拒绝）

把 `&mut dyn PluginContext` 擦成原始指针存入 Store 状态。

- 拒绝原因：违反 S-1（非 `'static`）；引入原始指针 `unsafe`，违反 S-4；借用生命周期与 Store
  生命周期不一致，存在悬垂风险。

## 4. 采纳决策

- **归属**：上下文由上层装配拥有；L1 适配器不跨钩子保存上下文借用。Store 状态只承载运行时
  计量（调用计数、燃料）与 owned 转发器。
- **挂载接缝**：`WasmPlugin::attach_context(Box<dyn PluginContext>)` 把转发器装入实例 Store；
  重复装配覆盖上一个转发器。
- **宿主转发**：`env.request_capability(ptr, len)`、`env.notify(title_ptr, title_len, body_ptr, body_len)`、
  `env.set_badge(has_value, value)`、`env.set_progress(has_value, value)`、`env.set_preview_actions(ptr)`、
  `env.storage_set(key_ptr, key_len, value_ptr, value_len)`、`env.storage_remove(key_ptr, key_len)`、
  `env.storage_get(key_ptr, key_len, out_ptr, out_len_ptr, out_capacity)`
  经 `HostState.context` 转发到对应 `PluginContext` 方法；转发器缺失、内存不可读、长度或编码非法时
  按未授予 / 不投递处理。
- **最小入参读取**：能力名 / 通知标题 / 正文为指针 + 字节长度，按严格 UTF-8 解码（非法字节序列
  直接拒绝，不做有损替换）；预览按钮向量在 guest 内存中按 `count: u32 LE` 前缀 + `len: u32 LE +
  UTF-8` 记录编码（骨架编码，WIT 落地后替换为组件模型字符串 / 列表类型）。
- **出参写回骨架编码**：guest 拥有结果缓冲区，`out_ptr` 指向缓冲区、`out_capacity` 为容量；宿主把
  UTF-8 结果写入缓冲区、在 `out_len_ptr` 回写 `u32 LE` 长度，不增长也不释放缓冲区。状态位 `1` 命中
  已写出 / `2` 未命中（长度回写 0）/ `3` 容量不足 / `0` 未装配或失败。组件模型类型桥接与完整容错
  随 WIT 协议统一落地。

## 5. 已落地与遗留点

- **已落地（装配层对齐）**：shell 注册表为每个成功清单装配按插件持有的 owned
  `HostPluginContext`（命名空间私有存储 + 权限检查点），挂载适配器时经 core 新增的
  `Plugin::attach_context(Box<dyn PluginContext>)` 默认接缝交出；WASM 适配器覆盖该接缝把转发器
  装入实例 Store。core 侧接缝为附加式默认空实现，非 WASM 适配器不受影响。
- **遗留（签名收敛）**：core `Plugin::activate` 当前仍接收 `&mut dyn PluginContext` 借用参数；
  骨架阶段宿主函数走 `attach_context` 装入的转发器，该借用参数暂未使用。owned 上下文装配就位后，
  再决定是收敛 trait 签名（去掉借用参数）还是让转发器与借用参数指向同一实例。
- 私有存储 `storage.set` / `storage.remove` / `storage.get` 均已经转发器落地；`storage.get` 走
  §4 的出参写回骨架编码。入参严格 UTF-8 解码与缓冲区所有权归属已在骨架层落地；剩余 WIT 类型桥接与
  完整编解码容错随组件模型统一落地（`request_capability`、`notify`、`set_badge`、`set_progress`、
  `set_preview_actions`、`storage.set`、`storage.remove`、`storage.get` 已转发）。

## 后果

**正面**

- 宿主函数访问上下文的通路在满足 `T: 'static` / `Send` / 无 `unsafe` 的前提下打通；能力查询
  具备实例隔离与 deny-by-default 兜底。
- 转发器与引擎、实例同处 `deskmat-plugin-wasm`，core 与 shell 不被 wasmtime 状态污染。

**代价 / 负面**

- 装配层必须在激活前完成上下文挂载；缺少该装配时能力查询全部拒绝，行为上等价于"未授权"。
- 入参字符串在骨架层已按严格 UTF-8 解码并明确 guest 缓冲区所有权；组件模型类型对齐与完整编解码
  容错推迟到 WIT 落地阶段。

## 6. 何时重新评估

- 装配层确定按插件持有 owned 上下文后，回看 §5 的 trait 签名收敛；
- WIT 组件模型落地时，复核转发器接口与 WIT 方法集的一一对应；
- 运行时线程模型调整（线程迁移 / 工作窃取）时，复核方案 B 被拒绝的前提是否仍然成立。
