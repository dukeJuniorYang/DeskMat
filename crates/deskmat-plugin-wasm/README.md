# deskmat-plugin-wasm

DeskMat 的 **L1 WASM 插件运行时**：封装 WASM 引擎、链接器与实例，并实现 core 定义的
插件契约，作为宿主侧与插件模块之间的隔离边界（ADR-0001 / ADR-0004）。

## 职责边界

- 持有 WASM 运行时实例，负责插件模块的加载、链接与调用入口。
- 把 core 的 `Plugin` / `PluginContext` / `PluginStorage` 契约接到 WASM 侧宿主能力。
- 插件只能经由 `PluginContext` 影响宿主：拿不到窗口句柄，也拿不到直接绘制能力（架构规则 5）。

## 依赖方向

```
deskmat-shell → deskmat-plugin-wasm → deskmat-core
```

- 向下依赖 `deskmat-core`；引擎依赖 `wasmtime`，特性面按 ADR-0004 最小化
  （仅 `runtime` + `cranelift`，关闭缓存 / profiling / gc / threads / backtrace 等骨架暂不需要的能力）。
- 不向上依赖 `shell` 或 `platform-win32`；平台能力通过 core 端口转交。

## 禁止事项

- **core 不引入引擎依赖**：wasmtime 只归属本 crate，不得下沉到 `deskmat-core`（ADR-0004）。
- 不在本 crate 做宿主消息循环、UI 组装或配置文件持久化；这些归 `shell`。
- 不放宽许可证 / 依赖白名单；新增 wasmtime 特性面或第三方依赖需回写 H5.1 / H5.2 门禁。
- 插件崩溃与宿主隔离：单插件失败不得阻塞其他插件，失败需可定位（对应 C6 组要求）。

## 测试方式

- 单元测试用 `wat`（dev-dependency）构造临时 WASM 模块验证加载与调用；
  dev-dependencies 打开 core 的 `testing` feature 复用替身。

## WIT 契约

- `wit/` 目录是 L1 插件的组件模型接口初稿：包 `deskmat:l1`、世界 `deskmat`，
  `host` 接口（宿主能力，对齐 core `PluginContext` / `PluginStorage`）与 `plugin` 接口
  （插件生命周期 / 事件钩子）。
- `src/bindings.rs` 经 `wasmtime::component::bindgen!` 按 WIT 生成 Rust 类型契约；Host trait
  实现与世界级 Linker 注册已在组件 spike 测试链路装配。

## 适配器实现

- core-module ABI：`WasmRuntime` / `WasmPlugin`（env 宿主函数 + 线性内存指针-长度编解码），
  已接入 shell 生产工厂。
- 组件模型：`ComponentRuntime` / `ComponentPlugin`（`src/component_plugin.rs`）实现 core
  `Plugin` trait，bindgen `host` 回调经按插件持有的 `PluginContext` 转发器落到权限 / 通知 /
  徽标 / 进度 / 预览 / 私有存储，生命周期 / 事件 / 配置 / 主题钩子转发到组件 guest 导出。
  配额复用 `RuntimeLimits`：燃料预算 + `StoreLimits` 内存限额 + epoch 中断，`OutOfFuel`/`Interrupt`
  → `Timeout`。WASI preview2 上下文 / 资源表已在生产运行时装配（`wasmtime-wasi` 为正式依赖，
  `ComponentHostState` 内嵌 `WasiCtx` / `ResourceTable` 并实现 `WasiView`，Linker 经
  `add_to_linker_sync` 挂载整套 WASI 实现），真实 guest-hello 既经测试态 `FakePluginContext`
  做转发断言，也经生产 `ComponentRuntime::load` 完成生命周期往返实例化；默认内存上限 16 MiB。
  `ComponentRuntime::recognizes` 按字节识别组件产物，供 shell 并列工厂在组件 / core-module 运行时间分流。
  隔离故障断言经生产运行时落地：panic/abort、原生越界读取、无界递归栈溢出、循环分配
  `memory.grow` 超限拒绝归 `Plugin`，死循环归 `Timeout`、最小内存超限加载拒绝；生产运行时
  多插件并发崩溃隔离复测落地（3 健康 + 1 故障各独立 Store，互不污染）。fixture 产物由
  `cargo xtask fixtures` 统一构建并校验落位；CI 实跑随 Windows 自托管 agent 启用。

## 真实 Rust guest 样例

- `tests/fixtures/guest-hello/` 是独立 workspace 的最小 L1 插件 guest，按本目录 `wit/`
  契约实现 `plugin` 接口钩子，经 cargo-component 编译为 wasm32-wasip2 组件；宿主侧
  `Component::new` 解析通过，测试链路已实例化真实 guest 并回调 `activate` / `on-event` /
  `on-theme-changed` 钩子不 trap（WASI preview2 由正式依赖 `wasmtime-wasi` 提供）；guest 在
  `activate` 内回调 `notify` / `set-badge` / 私有存储读写，宿主断言通知、徽标与存储往返到达。详见该样例自身 README。
- `tests/fixtures/guest-faulty/` 是独立 workspace 的故障探针 guest，`activate` 内 `panic!`，
  经 Rust panic runtime 走 `abort`；宿主测试断言故障在边界收敛为 `wasmtime::Trap`，同一引擎 /
  链接器下健康 guest-hello 实例的独立 Store 不受影响；并发测试在 scoped 线程内拉起 3 个健康
  实例与 1 个故障实例，各开独立 Store，健康实例通知 / 徽标 / 私有存储互不串扰。
- `tests/fixtures/guest-oob/`（原生越界读取）、`guest-recursive/`（无界递归栈溢出）、
  `guest-bigmem/`（循环分配 `memory.grow` 超限拒绝）、`guest-loop/`（死循环）同为独立 workspace
  故障探针，经生产运行时分别断言归 `Plugin` / `Plugin` / `Plugin` / `Timeout`；生产 `ComponentRuntime`
  并发测试在 scoped 线程内共享引擎 / 链接器，3 个健康实例与 1 个故障实例各 `load` 独立 Store，故障
  归 `Plugin`、健康实例装配激活成功且互不污染。
- 样例工程不进主仓 workspace members；产物由 `cargo xtask fixtures` 统一构建，CI 实跑待 Windows agent。

## 相关文档

- ADR-0001 插件 ABI 策略、ADR-0004 WASM 运行时引擎选型与 crate 归属、ADR-0006 L1 宿主上下文挂载模型
- 架构分层与硬性规则：`docs/architecture.md`
