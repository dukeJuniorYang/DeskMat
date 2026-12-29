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
- `src/bindings.rs` 经 `wasmtime::component::bindgen!` 按 WIT 生成 Rust 类型契约；当前
  运行时仍走 core-module ABI（线性内存指针-长度编码），Host trait 实现与 Linker 注册
  随真实 Rust guest 工具链接入。

## 真实 Rust guest 样例

- `tests/fixtures/guest-hello/` 是独立 workspace 的最小 L1 插件 guest，按本目录 `wit/`
  契约实现 `plugin` 接口钩子，经 cargo-component 编译为 wasm32-wasip2 组件；宿主侧
  `Component::new` 解析通过。详见该样例自身 README。
- 样例工程不进主仓 workspace members；其组件产物构建纳入 xtask/CI、宿主组件 Linker
  装配与 guest↔host 往返验证仍待后续接线。

## 相关文档

- ADR-0001 插件 ABI 策略、ADR-0004 WASM 运行时引擎选型与 crate 归属、ADR-0006 L1 宿主上下文挂载模型
- 架构分层与硬性规则：`docs/architecture.md`
