# ADR-0001：插件 ABI 策略

| 项目 | 内容 |
|---|---|
| **状态** | 已采纳（2026-12-27） |
| **日期** | 2026-12-26 |
| **决策人** | DeskMat 项目 owner |
| **相关检查项** | A1.1 ~ A1.5、C1 ~ C7、F3 |
| **影响范围** | `deskmat-core/src/plugin.rs`、整个插件运行时、插件 SDK |

---

## 1. 背景

当前 `deskmat-core` 中的 `Plugin` 是一个 Rust trait：

```rust
pub trait Plugin: Send {
    fn manifest(&self) -> &Manifest;
    fn activate(&mut self, ctx: &mut dyn PluginContext) -> Result<()>;
    fn deactivate(&mut self) -> Result<()>;
}
```

这个设计在**单进程、同一份源码编译**的前提下没有问题。但一旦插件由第三方独立编译、独立分发，就会遇到一个 Rust 语言层面的硬约束：

> **Rust 没有稳定的 ABI。** 不同 rustc 版本、甚至同版本不同编译参数编译出的 `dyn Trait`，内存布局与虚表结构都可能不同。跨编译单元传递 `dyn Trait` 属于未定义行为。

这不是"以后优化"的问题，而是**插件系统是否成立**的前提。必须在写第一行业务代码前确定。

---

## 2. 不可协商的约束

以下条件来自产品需求，任何方案都必须满足：

| 编号 | 约束 | 来源 |
|---|---|---|
| C-1 | 插件可由第三方独立编译、独立分发 | 生态目标 |
| C-2 | 插件崩溃不得导致宿主崩溃 | 检查清单 A1.3（不接受豁免） |
| C-3 | 插件不能拥有宿主同等的系统权限 | 安全基线 |
| C-4 | **浏览器插件必须可行**（需要自己的窗口与 Chromium 内核） | 已确认需求 |
| C-5 | 宿主升级后，旧插件应能继续工作 | 生态目标 |
| C-6 | 常驻内存与启动速度优先于峰值性能 | 产品定位 |

> **C-4 是决定性约束**：WASM 沙箱内不可能运行 Chromium。因此"全部插件用 WASM"的方案直接出局。

---

## 3. 候选方案

### 方案 A：WASM 沙箱（wasmtime）

插件编译为 `wasm32-wasip1/p2`，宿主用 `wasmtime` 加载执行，通过 host function 交换数据。

**优点**

- **ABI 天然稳定**：WASM 就是 ABI，与 rustc 版本无关，C-5 天然满足
- **沙箱强**：无文件、无网络、无系统调用能力，除非宿主显式授予，C-3 天然满足
- **崩溃隔离好**：WASM trap 可捕获，配合 fuel/epoch 可打断死循环，C-2 满足
- **可热更新**：替换 `.wasm` 文件即可，Windows 上无文件锁问题
- **可计量**：fuel 计量 CPU、`StoreLimits` 限制内存，天然支持配额
- **跨语言**：插件作者可用 Rust / AssemblyScript / TinyGo 等

**缺点**

- **一切都要桥接**：文件、网络、时间、随机数全部要宿主提供 host function，接口设计工作量大
- **无法拥有窗口**：C-4 不满足，浏览器类插件必须另走他路
- **体积与编译**：`wasmtime` 会让二进制增加约 10~20MB，首次编译耗时增加数分钟
- **调试困难**：WASM 内的 panic 栈不直观，需要额外映射
- **单线程**：一个实例内无并发，异步需要宿主侧设计
- **启动开销**：实例化有毫秒级开销，需要池化

### 方案 B：独立进程 + IPC

每个（或每组）插件是独立可执行文件，宿主通过命名管道 / 本地套接字通信。

**优点**

- **隔离最强**：进程级隔离，C-2 满足得最彻底
- **完全语言无关**：C++ / C# / Go / Node 均可
- **可拥有窗口**：C-4 满足，浏览器插件天然可行
- **版本独立**：协议版本化即可，C-5 满足
- **可独立重启**：插件崩溃后单独重启，不影响其他插件

**缺点**

- **通信开销**：每次调用涉及序列化与上下文切换，高频调用性能差
- **协议设计成本高**：需要定义完整的消息格式、错误码、超时、流式语义
- **部署复杂**：多个可执行文件、需要进程生命周期管理、需要端口/管道命名方案
- **内存开销**：每个进程有独立运行时开销
- **调试链路长**：问题可能出在宿主、协议、或插件三方

### 方案 C：动态库（.dll 动态加载）

插件编译为 `.dll`，宿主用 `libloading` 加载，通过 `abi_stable` / `stabby` / C ABI 交互。

**优点**

- **性能最好**：直接函数调用，零序列化
- **接口最丰富**：可以传递复杂结构体、回调、甚至 vtable
- **内存开销最小**

**缺点**

- **ABI 风险最高**：必须用 `abi_stable` / `stabby` 等工具约束类型布局，任何疏漏都是 UB
- **无隔离**：插件崩溃 = 宿主崩溃，**C-2 不满足**
- **无沙箱**：插件可直接调用任何 Win32 API，**C-3 不满足**
- **热更新困难**：Windows 上已加载的 dll 文件被锁定，替换需要重启或复杂的影子拷贝
- **版本锁定**：编译器版本、编译参数必须严格一致，C-5 难以保证
- **安全风险**：加载第三方 dll 等同于运行任意代码

> **方案 C 不满足 C-2 和 C-3 两条不可协商约束，直接否决。**

---

## 4. 对比矩阵

| 维度 | A：WASM | B：进程 IPC | C：动态库 |
|---|---|---|---|
| ABI 稳定性（C-5） | ✅ 天然稳定 | ✅ 协议版本化 | ❌ 需工具约束，风险高 |
| 崩溃隔离（C-2） | ✅ trap 可捕获 | ✅✅ 最彻底 | ❌ 直接崩溃 |
| 沙箱能力（C-3） | ✅✅ 默认无权限 | ✅ 需主动设计 | ❌ 无 |
| 支持自有窗口（C-4） | ❌ 不可能 | ✅ 天然支持 | ✅ 支持 |
| 调用性能 | ⚠️ 有桥接开销 | ❌ 序列化开销 | ✅✅ 最快 |
| 常驻内存 | ⚠️ 引擎约 10~20MB | ❌ 每进程独立开销 | ✅ 最小 |
| 热更新 | ✅ 直接替换 | ✅ 重启进程 | ❌ 文件锁 |
| 第三方语言支持 | ⚠️ 有限 | ✅✅ 任意 | ✅ 任意 |
| 协议/接口设计成本 | ⚠️ 中 | ❌ 高 | ⚠️ 中（ABI 约束） |
| 调试难度 | ❌ 难 | ⚠️ 中 | ✅ 易 |

**没有单一方案能同时满足 C-1 ~ C-6。**

---

## 5. 推荐方案：D，混合分层

**结论：按插件形态分层，不同层用不同 ABI。** 这不是妥协，而是因为"插件"这个词本身涵盖了两种完全不同的东西。

| 层 | 形态 | ABI | 适用 |
|---|---|---|---|
| **L0 声明式** | 仅 `manifest.json`，无代码 | 无（纯数据） | 快捷方式、开关、链接 |
| **L1 逻辑插件** | WASM 模块 | **WASM + host function** | 番茄钟、剪贴板、汇率、通知 |
| **L2 面板插件** | 宿主提供 WebView2，插件写 HTML/JS | **JSON-RPC（进程内）** | 设置面板、仪表盘 |
| **L3 原生应用** | 独立可执行文件 | **命名管道 + JSON-RPC** | 浏览器、终端、编辑器 |

### 为什么这样分

- **L1 用 WASM**：满足 C-1/C-2/C-3/C-5，是"逻辑插件"的最优解。绝大多数插件属于这一层。
- **L3 用进程**：唯一能满足 C-4（浏览器）的形态。这类插件数量少但权重高，性能开销可接受。
- **L2 是 L3 的轻量版**：WebView2 本身就在独立进程，用 JSON-RPC 复用 L3 的协议设计，不额外增加概念。
- **L0 不需要 ABI**：纯数据，宿主直接渲染，零风险。

### 代价

- 需要维护**两套**通信机制（WASM host function + 进程 IPC）
- 插件作者需要理解"我的插件属于哪一层"
- 宿主需要按层路由生命周期与权限

**这个代价是值得的**：它把"不可能的统一方案"换成了"两套各自清晰的方案"。

---

## 6. 决策记录（2026-12-27 拍板）

| # | 决策项 | 采纳结论 | 备注 |
|---|---|---|---|
| 1 | 插件分层形态 | **混合分层 L0~L3**（方案 D） | 不采用纯进程（与 C-6 常驻优先冲突），不采用纯 WASM（不满足 C-4 自有窗口） |
| 2 | L1 WASM 接口 | **WIT + WASI Preview 2 组件模型** | 接口即契约、自动生成绑定；需在落地时验证 wasmtime 版本的组件模型支持 |
| 3 | L2/L3 IPC 协议 | **命名管道 + JSON-RPC 2.0** | 不引入 MessagePack/bincode（不可读）与 gRPC（HTTP/2 + protobuf 偏重） |
| 4 | 支持语言 | **v0.1 仅 Rust** | 协议按"可扩展到多语言"设计，但不承诺其他语言 SDK；未来放开时再补绑定 |
| 5 | 最低 Windows 版本 | **仅 Win11 22H2+** | 直接使用 WebView2、亚克力、现代 DWM 特性，不做 Win10 降级 |

### 分层 ABI 对照

| 层 | 形态 | ABI / 接口 | 适用 |
|---|---|---|---|
| L0 声明式 | 仅 `manifest.json`，无代码 | 无（纯数据） | 快捷方式、开关、链接 |
| L1 逻辑插件 | WASM 模块 | WIT + WASI Preview 2，host function | 番茄钟、剪贴板、汇率、通知 |
| L2 面板插件 | 宿主提供 WebView2，插件写 HTML/JS | JSON-RPC（进程内） | 设置面板、仪表盘 |
| L3 原生应用 | 独立可执行文件 | 命名管道 + JSON-RPC 2.0 | 浏览器、终端、编辑器 |

---

## 7. 后果

### 若采纳方案 D（推荐）

**正面**

- 插件崩溃不影响宿主，满足硬性约束
- 插件默认无权限，安全模型清晰
- 浏览器等重型插件有可行路径
- 插件可独立编译分发，生态可成立
- 宿主升级后旧插件大概率仍可用

**负面**

- 需要维护两套通信机制
- 二进制体积增加（WASM 引擎）
- 插件开发者需要理解分层概念
- 进程型插件的启动与内存开销需要额外优化
- 接口设计工作量显著大于"直接调函数"

### 若不采纳（选方案 C 动态库）

- 短期开发速度快
- 但 C-2、C-3 两条约束不满足，**插件生态无法开放给第三方**
- 且 Rust ABI 问题会持续产生难以定位的崩溃

---

## 8. 对现有代码的影响

采纳方案 D 后，`deskmat-core/src/plugin.rs` 需要改造：

| 现在 | 之后 | 落地状态 |
|---|---|---|
| `Plugin` 是 Rust trait，宿主直接持有 | `Plugin` 变为**宿主侧的内部适配器**，按层分发到 WASM 运行时或 IPC 客户端 | trait 注释已重定义为宿主侧适配器；运行时分发待 P4 |
| `PluginContext` 由宿主直接实现 | `PluginContext` 成为**跨边界的协议定义**（WIT 接口 / JSON-RPC 方法集） | 待运行时落地 |
| `Manifest` 是普通结构体 | `Manifest` 增加 `kind: L0\|L1\|L2\|L3` 与 `manifestVersion` 字段 | `kind: PluginLayer` 已落地；`manifestVersion` 待补 |
| 无权限检查 | 每个能力调用都经过统一权限检查点 | 待 C2 权限检查点落地 |

**不变的部分**：`appbar` / `surface` / `theme` / `bus` / `error` / `types` 六个模块不受影响。这正是分层的价值。

---

## 9. 验收标准映射

本 ADR 落地后，应能通过以下检查项：

| 检查项 | 验收标准 | 状态 |
|---|---|---|
| A1.1 | 本 ADR 状态改为"已采纳" | ✅ 已采纳，分层/接口/协议/语言/系统版本已记录 |
| A1.2 | rustc 1.100 与 1.101 编译的插件均可加载 | ⏳ 待 WASM/IPC 运行时落地后做双版本互通验证 |
| A1.3 | 插件 `panic!` / `abort()` / 死循环 / 内存爆掉，宿主仍可响应 | ⏳ 待运行时进程/沙箱隔离落地后做故障注入验证 |
| A1.4 | 插件 API 有独立 `MAJOR.MINOR` 版本号 | ✅ `PLUGIN_API_VERSION` 已在 core；独立 `deskmat-plugin-api` crate 待 SDK 拆分 |
| A1.5 | 代码中不再有"直接动态加载 Rust trait"的写法 | ✅ core 仅保留宿主侧适配器 trait，注释指向本 ADR；无 dll 动态加载 |

---

## 10. 被否决的方案记录

| 方案 | 否决原因 |
|---|---|
| 纯 WASM | 不满足 C-4（浏览器插件需要窗口与 Chromium） |
| 纯动态库 | 不满足 C-2（崩溃隔离）、C-3（沙箱） |
| 纯进程模型 | 与 C-6（常驻内存与启动速度）冲突，轻量插件开销过大 |

---

## 11. 待补充

**已落地（core 决策模型）**

- [x] `PluginLayer` 分层枚举（L0~L3）与 `Manifest.kind` 字段
- [x] 独立 `PLUGIN_API_VERSION` 语义化版本常量

**待运行时 / SDK 落地**

- [x] `wasmtime` 52.0.1 组件模型可行性验证：`string` / `list<string>` 跨边界桥接 spike 打通（`deskmat-plugin-wasm/src/component.rs` 组件 WAT 往返断言；多字节 UTF-8 已覆盖）
- [~] 组件模型复合类型桥接：记录（record）、variant、`option<string>`、enum、flags、`result<string,string>` 入参 lowering / 出参 lift 双向往返已打通（`component.rs` 往返断言，Ok/Err 双态均覆盖）；编解码容错探针已补齐，剩余为真实 guest 工具链收尾
- [x] 完整 WIT 接口初稿（`deskmat:l1/host` 宿主能力、`deskmat:l1/plugin` 插件钩子，`wit/` 目录 + `bindgen!` 类型契约；Host trait 实现经测试链路装配，生产适配器随运行时接线）
- [~] 真实 Rust 组件 guest 工具链：样例 guest（`tests/fixtures/guest-hello`）经 cargo-component 编译为 wasm32-wasip2 组件并被 wasmtime 52 解析；测试链路已实现 `host::Host` trait、经世界级 Linker 注册 host import 并挂载 WASI preview2（正式依赖 `wasmtime-wasi`），实例化真实 guest 并回调 `activate` / `on-event` / `on-theme-changed` 钩子不 trap；guest 在 `activate` 内主动回调 `notify` / `set-badge` / `storage-set` / `storage-get`，宿主以真实 `HashMap` 私有存储承接读写并断言通知、徽标与存储往返到达（含 `option<string>` 返回 lift）；剩余：fixture 构建在 CI 实跑（随 #39 Windows agent），再替代手写组件 WAT 夹具
- [~] 真实 Rust guest 故障隔离：独立 fixture `tests/fixtures/guest-faulty`（`activate` 内 `panic!` → Rust panic runtime `abort`）在宿主边界收敛为可 `downcast` 的 `wasmtime::Trap`，同一引擎 / 链接器下健康 guest-hello 独立 Store 不受影响（`component.rs` 隔离断言）；并发场景下 3 个健康实例与 1 个故障实例在 scoped 线程各开独立 Store，故障收敛为 Trap，健康实例通知 / 徽标 / 私有存储互不串扰。核心模块 ABI 侧 unreachable / 越界 / 限额增长 / 死循环 epoch 打断 / 单实例故障不波及健康实例已有 WAT 覆盖。真实 guest 无界递归栈溢出、循环分配爆内存 grow 已落地并归 `Plugin`；组件路径多插件并发崩溃隔离已落地。
- [~] 组件模型 `Plugin` 适配器骨架：`ComponentRuntime` / `ComponentPlugin`（`component_plugin.rs`）实现 core `Plugin` trait，bindgen `host` 回调经按插件持有的 `PluginContext` 转发器落到权限 / 通知 / 徽标 / 进度 / 预览 / 私有存储（ADR-0006），生命周期 / 事件 / 配置 / 主题钩子转发到组件 guest 导出，错误归 `Plugin`；未装配上下文 deny-by-default。生产 WASI preview2 装配已落地：`wasmtime-wasi` 由 dev 依赖提升为正式依赖，生产 `ComponentHostState` 内嵌 `WasiCtx` / `ResourceTable` 并实现 `WasiView`，Linker 经 `add_to_linker_sync` 挂载整套 WASI 实现，真实 guest 可在生产 `ComponentRuntime::load` 路径实例化；测试态另以 core `FakePluginContext` 落地回调并断言通知 / 徽标 / 私有存储往返。组件侧配额已接线：`ComponentRuntime` 复用 `RuntimeLimits`，引擎开燃料计量 + epoch 中断，Store 挂 `StoreLimits` 限额器与 epoch 陷阱，各钩子调用前重置燃料，`OutOfFuel`/`Interrupt` → `Timeout`、其余 Trap → `Plugin`，并提供 `interrupt_all`；默认内存上限 16 MiB。shell 工厂并列路由已落地：`WasmAdapterFactory` 并列持有 core-module `WasmRuntime` 与组件 `ComponentRuntime`，`ComponentRuntime::recognizes` 按字节识别组件产物，`build` 命中组件走组件运行时、否则回退 core-module 运行时。组件侧隔离故障断言经生产运行时落地：panic/abort 归 `Plugin`、死循环归 `Timeout`、最小内存超限加载拒绝；shell 端到端覆盖真实组件 guest 经工厂装配 → 注册表挂载 → 激活链路；深度故障探针（原生越界读取、无界递归栈溢出、循环分配 `memory.grow` 超限拒绝）经生产运行时归 `Plugin`，故障探针走 Rust fixture（手写 deskmat world 组件 WAT 路径成本高）；生产运行时多插件并发崩溃隔离复测落地：scoped 线程共享引擎 / 链接器 / 限额，3 健康 + 1 故障各 `load` 独立 `Store`，故障归 `Plugin`、健康实例装配激活成功且互不污染。跨边界错误契约见 [ADR-0007](0007-l1-boundary-error-contract.md)：L1 host 导入 best-effort、不定义 WIT 错误枚举。剩余：fixture 构建在 CI 实跑（随 #39 Windows 自托管 agent；本地 `cargo xtask fixtures` 构建入口已落地）。
- [ ] JSON-RPC 方法清单与错误码表
- [x] 插件目录结构与安装包格式（见 [ADR-0005](0005-plugin-directory-layout.md)）
- [x] L1 宿主上下文挂载模型（见 [ADR-0006](0006-l1-host-context-mount.md)）
- [x] L1 跨边界错误契约（见 [ADR-0007](0007-l1-boundary-error-contract.md)）
- [ ] `manifestVersion` 字段与插件 API 兼容性拒绝加载逻辑
- [ ] 独立 `deskmat-plugin-api` crate 拆分（SDK 版本与宿主解耦）
