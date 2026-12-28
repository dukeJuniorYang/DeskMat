# 更新日志

本项目遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 与
[语义化版本](https://semver.org/lang/zh-CN/)。变更条目分类见 `docs/governance.md`。

## 未发布

### 新增

- **core（领域层）**：`Plugin::attach_context(Box<dyn PluginContext>)` 附加式默认接缝，供装配层把按插件持有的 owned 上下文转发器装入适配器；`Plugin::on_app_event(&AppEvent)` 类型化事件入口，对齐 A3.1 事件目录。
- **shell（组装层）**：注册表条目按插件装配 `HostPluginContext`（命名空间私有存储 + 权限检查点），挂载适配器时经 `attach_context` 接缝交付；`PluginRegistry::dispatch_event` 按广播 / 定向单目标派发事件，单条失败归集为 `OnEvent` 钩子记录且不中断其余条目；App 持有总线订阅队列，在 UI 线程消息循环内设事件泵调用点排空到注册表（后台泵线程与跨线程投递随 F3 调度模型接线）。
- **plugin-wasm（插件引擎）**：事件跨边界骨架转发——`AppEvent` 映射为事件名 / 负载字符串，写入 guest 线性内存固定槽位后调用 guest 可选导出 `on_event(name_ptr, name_len, payload_ptr, payload_len)`；模块未提供处理函数时按空操作处理，无负载 / 定向 / 自定义事件均有 WAT 单测覆盖。
- **plugin-wasm（插件引擎）**：次要生命周期钩子跨边界骨架转发——`WasmPlugin` 缓存 guest 可选导出 `on_suspend()` / `on_resume()` / `on_config_changed(key_ptr, key_len, old_ptr, old_len, new_ptr, new_len, presence)` / `on_theme_changed()`，缺导出时按空操作处理；配置变更把 key / 旧值 / 新值依次写入 guest 线性内存，`presence` 低两位区分 `None` 与空字符串；guest 陷阱按 `Error::Plugin` 归类。WAT 单测覆盖四类钩子转发、缺导出空操作与陷阱归类；shell 端到端测试覆盖生产 WASM 适配器工厂 → 注册表 → App 生命周期转换 / 配置排空 / 主题钩子失败归集。
- **shell（组装层）**：补 L1 插件资产字节读取（`plugin.wasm` 定位与读取、缺失/不可读归集为问题明细）；新增字节→适配器工厂端口 `PluginAdapterFactory` 与注册表 `attach_adapter_from_bytes` 挂载接缝，配套生产 WASM 适配器工厂（壳层持有复用 `WasmRuntime`）。启动期 `run()` 已接通 L1 装配管线：逐条目读字节 → 工厂实例化 → 挂载，读取 / 实例化失败归集 `LoadFailure` 且不中断批次。生命周期编排接线：启动时批量激活已挂载适配器，退出（`App` Drop）时反向批量停用，激活 / 停用失败归集 `HookFailure` 并落告警，不中断其余条目。L0/L2/L3 分层适配器挂载待各自 ABI 接线。
- **shell（组装层）**：次要生命周期钩子批量派发与 App 调度接线——注册表补 `dispatch_suspend` / `dispatch_resume` / `dispatch_config_changed` / `dispatch_theme_changed`，按登记顺序广播到已挂载适配器并归集对应 `HookFailure`，不中断其余条目；总线 `ThemeChanged` 事件在通用事件派发后联动触发 `on_theme_changed`。App 持有生命周期状态机与配置订阅队列：启动进入 Running，监听 `WM_POWERBROADCAST` 在 Running↔Suspended 合法转换时派发 `dispatch_suspend` / `dispatch_resume`，失败落告警；WASM 侧四类次要钩子已转发到 guest 可选导出，端到端失败归集有 shell 单测。
- **shell（组装层）**：生产后台任务注册表 `ThreadBackgroundRegistry` 落地——实现 core `BackgroundRegistry` 的真实线程 `spawn` / `cancel` / `cancel_all` / `collect(budget)`，按全局预算轮询 join，预算内未退出的任务标记 `BackgroundOutcome::Abandoned` 并记录告警后放弃等待；`shutdown` 统一执行取消 + 回收并输出任务记录，覆盖响应取消、超时放弃、自然完成与 core 契约单测。
- **shell（组装层）**：配置变更后台订阅泵接入通用注册表——`ConfigPump` 逻辑改为通过 `spawn_config_pump` 登记到 `ThreadBackgroundRegistry`，按 10ms 轮询 `ConfigChangeSubscriber` 写入共享 `ConfigInbox` 并经 `UiDispatcher::post` 唤醒消息循环，UI 线程每轮排空收件箱派发 `dispatch_config_changed`；App Drop 用注册表 `shutdown(BACKGROUND_COLLECT_BUDGET)` 统一取消与超时回收；单测覆盖真实 Win32 窗口下配置写入到插件钩子延迟观测（实测 ≤1ms）、256 条高频变更按序 1 秒 SLA 压测（实测约 11ms）、停止 join 时效与注册表回收。
- **shell / core / platform-win32**：手动冒烟观测通路——单实例 `AppIntent` 支持 `--set-config <key>=<value>`，第二实例经共享内存负载转发给主实例，由 UI 线程经 `ValidatingConfigStore` 写入文件配置；配置泵、UI 派发与后台任务关闭回收输出结构化日志（`key` / `old_value` / `new_value` / `waited_ms` / `plugins` / `close_ms`）。真实 `deskmat.exe` 进程冒烟：第二实例写入 `theme=light` 后，配置文件落盘、日志依次记录写入成功→泵投递→派发到插件钩子（`waited_ms=1`、`plugins=1`），WASM 冒烟插件 `on_config_changed` 落盘私有存储标记 `theme=ok`，正常退出回收 `config-pump`。
- **plugin-wasm（插件引擎）**：隔离配额与 epoch 中断端口——新增 `RuntimeLimits`（`fuel_per_call` / `max_memory_bytes`）与 `with_limits` 构造器，`StoreLimits` 限额器挂到实例 Store；`WasmRuntime::interrupt_all` 经 `Engine::increment_epoch` 外部主动终止卡死实例，配合 `epoch_deadline_trap`（与燃料预算互补：燃料是确定性步数上限，epoch 是外部可打断通路）。WAT 单测覆盖：最小内存超限模块在加载阶段被限额器拒绝、两个实例线性内存写入回读互不串扰、后台线程推进 epoch 打断死循环实例并归类为 `Timeout`；运行期 `memory.grow` 未超限放行 / 超限返回 -1 且实例仍存活、越界内存访问 trap 归 `Plugin`、有界循环增长到上限被截住宿主不崩溃、单实例故障不影响同运行时健康实例。真实 Rust guest abort / 栈溢出与多插件并发崩溃共享资源隔离待后续。

### 变更

### 废弃

### 移除

### 修复

- **platform-win32（单实例意图唤醒）**：第二实例写入共享负载并置位事件后，额外向主实例窗口类 `DeskMatBarWindow` 投递 `WM_NULL` 唤醒阻塞在 `GetMessageW` 的消息循环，避免转发意图（`--open` / `--set-config`）滞留到下一次偶然的窗口消息才被 `poll_intent` 读取；真实桌面进程冒烟已验证 `--set-config` 立即生效。

### 安全

### 破坏性变更

- **core `Plugin` 适配器 trait（内部接口，非第三方稳定 ABI）**：原松散字符串入口 `on_event(&str, &str)` 移除，替换为类型化 `on_app_event(&AppEvent)`。迁移：适配器实现者改为实现类型化入口，事件名与负载编码交由各层跨边界适配器负责；测试替身与契约断言已同步。pre-1.0 阶段不保留旧名兼容。

## [0.1.0] - 2026-12-27

首个公开骨架版本。当前处于 **pre-1.0**，公开 API 尚未稳定，阶段推进过程中可能调整。

### 新增

- **core（领域层）**：领域 trait、值对象与纯决策模型，含事件目录 / 负载 schema、请求-响应信封、
  配置存储端口与内存实现、配置 schema 校验与非法值拒绝、配置版本迁移链、事件总线（FIFO 顺序 +
  有界队列背压）、周期任务端口、声明式启动计划模型、诊断快照 core 模型与脱敏规则；core 零平台依赖。
- **platform-win32（平台适配器）**：Win32 实现，所有 `unsafe` 收口在本 crate。
- **shell（组装层）**：组装根、消息循环与跨层接线；日志落盘与轮转、文件型配置存储、崩溃记录与
  安全模式、托盘 / 自动更新 / 遥测特征开关骨架。
- **plugin-wasm（插件引擎）**：L1 wasmtime 运行时骨架（ADR-0004）。
- **xtask（统一任务入口）**：格式、clippy、测试、文档、许可证、依赖白名单与数量、公开 API 基线、
  特性组合、分层边界等门禁，统一经 `cargo xtask` 编排。
- **工程化**：钉定 MSRV 1.98；依赖白名单与每 crate 第三方直接依赖上限；公开 API 基线 `api.txt`；
  ADR-0001～0004 记录插件 ABI、快照归档、异步运行时选型、WASM 引擎归属。

### 破坏性变更

- pre-1.0 阶段不承诺公开 API 稳定；后续阶段对 trait、类型与字段的调整可能不另行保留兼容旧名。
- 插件 ABI 以 ADR-0001 决策为准；WIT 绑定、host function 与故障隔离尚未接线，运行时契约后续可能修订。

### 废弃

- 暂无。

### 移除

- 暂无。

### 修复

- 暂无。

### 安全

- 暂无。

[0.1.0]: https://gitee.com/futbyte/DeskMat
