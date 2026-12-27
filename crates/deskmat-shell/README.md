# deskmat-shell

DeskMat 的**组装层（组合根）**：把 core 端口、platform 实现、WASM 运行时按接口拼装成
可运行程序。是唯一同时认识所有具体实现的地方，负责生命周期接线、消息循环、订阅与 IO 编排。

## 职责边界

- 应用组装：持有各 trait 的具体实现（`Box<dyn ...>`），绑定事件订阅、启动计划与优雅关闭。
- IO 与持久化：配置文件读取 / 校验 / 迁移、日志落盘轮转、诊断快照收集与 ZIP 导出、
  崩溃记录落盘与安全模式。
- 序列化与归档：core 不引入序列化库，serde_json 的 Value 映射与标准库手写
  STORE-only ZIP 全部落在本层（ADR-0002）。
- 可选 feature 装配：托盘（默认开启）、自动更新、遥测，各模块按 feature 门控。

## 依赖方向

```
deskmat-shell → deskmat-platform-win32 → deskmat-core
            └─→ deskmat-plugin-wasm ─→ deskmat-core
```

- 可以同时依赖 core、platform-win32、plugin-wasm；是工作区里唯一允许这样做的 crate。
- 跨层只通过 core trait 交互；shell 不把具体实现类型泄漏给其他层。

## 禁止事项

- **不开 crate 级 unsafe 豁免**：unsafe 收口在 platform-win32，shell 不写 unsafe（架构规则 4）。
- 不在 shell 里定义新的领域端口或纯决策模型；那属于 core。
- 不绕过 core trait 直接调用平台能力；新增能力先在 core 立端口，再在 platform/wasm 实现。
- 可选 feature 必须保证 `--no-default-features` 可编译；未启用的模块不注册托盘、
  不做版本检查、不采集遥测。

## 测试方式

- 端到端运行检查为主；可在 dev-dependencies 打开 core 的 `testing` feature 复用替身。
- 依赖 Win32 链接，只能在 Windows 上全量构建与集成测试；Linux 公共 runner 仅覆盖 core 范围。

## 相关文档

- 架构分层与硬性规则：`docs/architecture.md`
- 线程模型：`docs/threading.md`
- ADR：0002 快照序列化与归档、0003 异步运行时、0004 WASM 引擎、0005 插件目录布局、0006 L1 宿主上下文挂载
