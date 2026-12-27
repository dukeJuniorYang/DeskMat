# deskmat-core

DeskMat 的**领域层**：只定义接口（trait）、值对象与纯决策模型，不依赖任何平台、
UI 或序列化库。是整个工作区唯一可在 Linux 上脱离 Windows 编译并单测的 crate。

## 职责边界

- 定义跨层交互的端口 trait：事件总线、请求-响应信封、UI 投递与跨线程句柄、
  主题/表面/托盘宿主、插件契约等。
- 承载纯数据模型与纯决策：生命周期状态机、启动计划、优雅关闭、单实例、配置端口与
  schema 元信息、迁移链、日志字段、诊断快照与脱敏规则、崩溃记录、周期任务调度端口、
  后台任务登记 / 取消 / 带预算回收契约。
- 统一错误类型 `Error` / `Result`，所有上层模块只暴露这一个错误出口。

## 依赖方向

```
deskmat-shell → deskmat-platform-win32 → deskmat-core
```

- `core` 只允许依赖标准库与 `thiserror`（A6.1 白名单，见根 `Cargo.toml` 与门禁脚本）。
- 不得向上依赖 `platform-win32`、`shell` 或 `plugin-wasm`。

## 禁止事项

- **不出现任何平台类型**：不得引用 `HWND`、`RECT`、注册表、文件系统、Win32 API 等；
  一旦领域层出现平台类型，就无法脱离 Windows 测试（见架构规则 1）。
- **不引入序列化库**（serde / serde_json 等）：序列化 DTO 与 Value 映射归 `shell`（ADR-0002）。
- **不引入异步运行时**：tokio / smol 等归上层（ADR-0003）。
- **端口 trait 不实现 `Send` / `Sync`**：UI 线程对象留在 UI 线程，跨线程只给句柄（架构规则 6）。
- 不在 core 里做 IO、弹窗、取时间等有副作用的实现；这些走平台层或 shell。

## 测试方式

- 纯单元测试，不依赖 Windows。新增公开 trait 必须配套 `Fake*` 内存替身（`testing` feature）。
- 测试代码（替身、契约函数）放在 `testing` feature 后，默认关闭，不进发布二进制。

## 相关文档

- 架构分层与硬性规则：`docs/architecture.md`
- 线程模型：`docs/threading.md`
- ADR：0001 插件 ABI、0002 快照序列化、0003 异步运行时、0004 WASM 引擎、0006 L1 宿主上下文挂载
