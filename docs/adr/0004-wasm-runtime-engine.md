# ADR-0004：L1 WASM 运行时引擎选型、crate 归属与特性面

| 项目 | 内容 |
|---|---|
| **状态** | 已采纳（2026-12-27 决策） |
| **日期** | 2026-12-27 |
| **相关检查项** | A1.1、A1.4、C3.1、A6.1、H5.1、H5.2 |
| **影响范围** | 新增 `deskmat-plugin-wasm` crate；`deskmat-core` 不引入引擎依赖；MSRV 抬升；许可证白名单扩容 |

---

## 1. 背景

ADR-0001 采纳混合分层：L1 插件跑在宿主进程内的 WASM 沙箱，用 WIT + WASI Preview 2 绑定。本 ADR 落地 L1 的工程切口：

- WASM 引擎选哪个；
- 运行时代码放在哪个 crate；
- 引擎版本与 MSRV 如何联动；
- 如何在满足依赖数量与许可证门禁的前提下裁剪引擎特性面。

当前现状：

- 工作区为三 crate：`deskmat-core`（纯决策、仅 `thiserror`）、`deskmat-platform-win32`（unsafe 收口）、`deskmat-shell`（组装根）。
- 尚无 WASM 引擎、无插件运行时；core 侧 `Plugin` / `Manifest` / `PluginContext` 接口与错误映射已就位。

## 2. 不可协商的约束

| 编号 | 约束 | 来源 |
|---|---|---|
| S-1 | `deskmat-core` 直接依赖只能是 `thiserror`，引擎不得进入 core | A6.1 |
| S-2 | 每 crate 第三方直接依赖上限 6；优先控制传递依赖 | H5.1 |
| S-3 | 依赖许可证必须落在白名单：MIT / Apache-2.0 / Apache-2.0 WITH LLVM-exception / Unicode-3.0 / Zlib / BSD-3-Clause（仅 `encoding_rs` 来源，见 §4.3） | H5.2 |
| S-4 | unsafe 收口在平台层；引擎自身的 unsafe 不渗透到 core 决策层 | 分层铁律 |
| S-5 | 引擎版本的 Rust 下限不得高于工作区 MSRV；抬升 MSRV 需显式记录 | A2 / H1 |

## 3. 候选方案

### 方案 A：wasmtime（推荐）

使用 ByteDance 维护的 wasmtime 作为引擎，承载 Engine / Module / Linker / Store / Instance。

- 优点：
  - 组件模型（WIT / WASI Preview 2）由官方主线维护，与 ADR-0001 的 L1 绑定方向一致；
  - 每个插件独立 `Store`，天然支持后续做内存配额与 trap 隔离；
  - cranelift 后端可裁剪特性面，便于控制传递依赖与许可证。
- 代价：传递依赖体量较大；版本较新，对工具链版本有要求。

### 方案 B：wasmer 或其他引擎

- **当前不采纳**：组件模型成熟度与主线跟进弱于 wasmtime；不另起引擎分叉，避免在 ADR-0001 绑定方向上再引入二选一成本。

## 4. 采纳决策

### 4.1 引擎与 crate 归属

- **引擎**：wasmtime。
- **归属**：新增独立 crate `crates/deskmat-plugin-wasm`，承载引擎、链接器、实例封装与 core `Plugin` 适配器；core 只保留接口与错误类型，shell 后续组装时再引用本 crate。引擎依赖不进 core，也不污染组装根。

### 4.2 版本与 MSRV 联动

- 采用 **wasmtime 52.0.1**。该版本要求 Rust **1.98**；旧 13.x 系列虽能匹配更低工具链，但组件模型不成熟，不满足 ADR-0001 的 L1 绑定方向。
- 据此把根 `Cargo.toml` 的 `rust-version` 从 1.77 抬升到 **1.98**，各 crate 经 `rust-version.workspace = true` 继承；README / dev-environment 文档同步。

### 4.3 特性面裁剪

骨架阶段关闭引擎暂不需要的特性，`default-features = false`，开启 `["runtime", "cranelift", "component-model"]`：

- 关闭缓存（剔除 `dirs-sys` / `option-ext` 的 MPL-2.0）；
- 关闭 profiling（剔除 `ittapi` 的 GPL-2.0-only OR BSD-3-Clause 双授权）；
- 关闭 gc / threads / backtrace 等暂不需要的能力。

裁剪后基础许可证为 `Apache-2.0 WITH LLVM-exception`（cranelift / wasmtime / pulley / regalloc2 / target-lexicon）与 `Zlib`（foldhash）；开启 `component-model` 后，canonical ABI 的 latin1↔UTF-8 转换内建依赖 `encoding_rs`（`(Apache-2.0 OR MIT) AND BSD-3-Clause`，无法经子特性剔除），经评审放行 `BSD-3-Clause` 并在 `deny.toml` 注明其唯一来源；未放行任何 GPL / MPL 单项许可证。

## 5. 骨架范围（本次落地）

- `WasmRuntime`：复用 `Engine` + 空 `Linker`，`load` 编译模块并实例化。
- `WasmPlugin`：持有独立 `Store<()>` 与 `Instance`，缓存 `activate` / `deactivate` 两个 `TypedFunc<(), ()>`，对外实现 core `Plugin`，错误经 `Error::Plugin` 映射。
- 测试：dev-dep `wat` 解析一段只导出空 `activate` / `deactivate` 的最小 WAT，走加载 → 激活 → 停用往返。

## 6. 明确推迟（后续迭代）

- WIT 组件模型绑定与类型桥接：基础复合类型（string/list/record/variant/option/enum/flags/result）双向 spike 已打通，WIT 接口初稿（`deskmat:l1/host`、`deskmat:l1/plugin`）与 `bindgen!` 类型契约已落地（`wit/` 目录）；Host trait 实现、组件 Linker 注册与真实 Rust guest 产物装配已随组件适配器落地（生产 WASI preview2 由正式依赖 `wasmtime-wasi` 挂载）；编解码容错：enum / result / variant / option 越界判别值（`unexpected discriminant` 归 `Plugin`）、字符串与列表越界长度载荷（`string pointer/length out of bounds of memory` 内存陷阱归 `Plugin`）已在边界收敛验证；flags 未定义位按 canonical 规范掩码忽略；跨边界错误契约见 [ADR-0007](0007-l1-boundary-error-contract.md)；
- `PluginContext` 跨边界 host function 全集（权限、日志、事件、存储）：已打通 Linker → Caller → Store 状态注册通路；上下文挂载模型见 ADR-0006（Store 持有 owned 转发器 + `attach_context` 接缝），`request_capability` / `notify` / `set_badge` / `set_progress` / `set_preview_actions` / `storage.set` / `storage.remove` / `storage.get` 已经转发器转发并做最小入参读取（按钮向量为 `count` 前缀 + 长度记录的骨架编码，字符串返回值走出参缓冲区写回骨架编码）；入参严格 UTF-8 解码与缓冲区所有权归属已在骨架层落地（非法 UTF-8 / 越界 / 负长度拒绝，WAT 单测覆盖）；组件模型 enum / result / variant / option 越界判别值、字符串与列表越界长度载荷、非法 UTF-8 容错已落地，flags 未定义位掩码忽略；
- fuel 单次调用预算与 trap 归类已落地（耗尽/中断→`Timeout`，其余陷阱→`Plugin`，WAT 单测）；epoch 中断（`Engine::increment_epoch` 外部主动终止 + `Store::epoch_deadline_trap`，与燃料预算互补：燃料是确定性步数上限，epoch 是外部可打断通路）与内存配额计量（`StoreLimits` 限额器 + `RuntimeLimits.max_memory_bytes`）已落地。已覆盖的隔离 / 故障注入 WAT 断言：最小内存超限模块在加载阶段被拒绝、实例间线性内存互不串扰、epoch 后台线程打断死循环归类超时；运行期 `memory.grow` 未超限放行 / 超限返回 -1 且实例仍存活；越界内存访问 trap 归类为插件故障；有界循环增长到上限即被截住、宿主不崩溃；单实例故障不影响同一运行时的健康实例。仍推迟：真实 Rust guest 编译产物的 abort / 栈溢出、多插件并发崩溃下共享资源不被污染的更深故障注入（对应 A1.3 验证）；
- 事件桥接：core 类型化接缝 `Plugin::on_app_event(&AppEvent)`、注册表派发（广播 / 定向单目标、失败归集）与 App 订阅队列/UI 线程泵调用点已就位；WASM 侧已把事件名 / 负载按骨架编码写入固定槽位并转发到 guest 可选导出 `on_event(name_ptr, name_len, payload_ptr, payload_len)`（WAT 单测覆盖无负载 / 定向 / 自定义事件，缺导出按空操作处理）；后台泵线程、跨线程投递与严格负载 schema 随 F3 调度模型 / WIT 接线，仍推迟；
- 次要生命周期钩子桥接：WASM 侧把 `on_suspend()` / `on_resume()` / `on_config_changed(key_ptr, key_len, old_ptr, old_len, new_ptr, new_len, presence)` / `on_theme_changed()` 转发到 guest 可选导出，缺导出按空操作处理、guest 陷阱按 `Error::Plugin` 归类；配置变更的 key / 旧值 / 新值依次写入 guest 线性内存偏移 0 起的连续区间，`presence` 低两位标记旧值 / 新值是否为 `Some`（区分 `None` 与空串）；四类钩子 WAT 单测与 shell 生产适配器端到端失败归集已覆盖；入参严格 UTF-8 与缓冲区所有权骨架已落地，完整类型编解码随 WIT 接线；
- 双 rustc 版本互通验证（A1.2）。

## 后果

**正面**

- 引擎隔离在独立 crate `deskmat-plugin-wasm`，`deskmat-core` 与组装根 `shell` 都不被 wasmtime 污染，依赖边界可由门禁守卫。
- 最小特性面把传递依赖与许可证面压到最低，避免引入缓存 / profiling 等未白名单授权。

**代价 / 负面**

- 二进制随 wasmtime 引擎增加体积；MSRV 被引擎 Rust 下限耦合抬升到 1.98。
- 后续需要 gc / threads / profiling 等特性时，必须先过许可证门禁再按需把新许可证提交白名单评审；每次升级引擎都要核对其 Rust 下限并同步文档与根 `rust-version`。

## 7. 风险与缓解

| 风险 | 缓解 |
|---|---|
| wasmtime 传递依赖随版本膨胀 | 保持最小特性面；依赖数量与许可证由 `cargo xtask deps` / `cargo deny` 门禁拦截 |
| 后续需要 gc / threads /  profiling 等特性，重新拉入未白名单许可证 | 开特性前先过许可证门禁，按需把新许可证提交白名单评审 |
| 引擎版本与 MSRV 继续耦合抬升 | 升级引擎前先核对其 Rust 下限，同步更新根 `rust-version` 与文档 |

## 8. 何时重新评估

- 出现跨引擎迁移需求（如组件模型方向变更）；
- wasmtime 许可协议或工具链下限发生不可接受的变化；
- L1 性能 / 体积基线证明当前引擎后端不达标。
