# deskmat-platform-win32

DeskMat 的 **Windows 平台适配器**：实现 `deskmat-core` 定义的各端口 trait，
把 Win32 / 注册表 / 系统对话框等平台能力封装成 core 接口。是全仓 `unsafe` 唯一允许存在的层。

## 职责边界

- 用 Win32 API 实现 core 端口：appbar（`SHAppBarMessage`）、表面窗口（`CreateWindowExW`）、
  主题读取（注册表）、UI 投递器（`PostMessageW` + 任务队列）、单实例守卫（命名互斥量）
  与启动意图信号（命名事件 + 共享内存段）。
- 平台相关的副作用收口于此：本地时间查询、崩溃 minidump 转储、损坏配置等系统提示弹窗。
- 把 Win32 / 系统错误统一映射为 `core::Error`。

## 依赖方向

```
deskmat-shell → deskmat-platform-win32 → deskmat-core
```

- 只向下依赖 `deskmat-core`；不反向依赖 `shell`，也不直接认识 `plugin-wasm`。
- 平台能力只通过 core trait 暴露给上层，不在接口签名里泄漏 Win32 句柄类型。

## 禁止事项

- **`unsafe` 只允许出现在本 crate**：workspace 级 `unsafe_code = "deny"`，不开 crate 级豁免；
  每个需要 unsafe 的 impl 块 / 函数各自 `#[allow(unsafe_code)]`，块内写明安全前提（架构规则 4）。
- 不得在本 crate 做业务决策、组装或跨模块编排；那是 `shell` 的职责。
- 不得引入 core 禁止的序列化 / 异步运行时等上层关注点。
- 新增 unsafe 点必须可检索、可审计，并在注释中标注不变量。

## 测试方式

- 手工验证 + 冒烟测试为主；可在自身 dev-dependencies 打开 core 的 `testing` feature
  复用契约测试替身。链接依赖 MSVC Build Tools + Windows SDK，只能在 Windows 运行。

## 相关文档

- 架构分层与硬性规则：`docs/architecture.md`
- 线程模型：`docs/threading.md`
- 本地工具链：`docs/dev-environment.md`
