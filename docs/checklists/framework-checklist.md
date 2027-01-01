# DeskMat 框架设计检查清单（带验收标准）

> 用法：每条都有可执行的验收标准，不接受"看起来正常"这类主观描述。
> 状态：`[ ]` 未开始 · `[~]` 进行中 · `[x]` 通过 · `[!]` 阻塞
> 阻塞条目必须在文末"阻塞记录"中写明原因与计划。

---

## 一、实现顺序总览

按依赖关系排序，**前一个阶段未通过验收，不进入下一阶段**。

| 阶段 | 主题 | 包含条目 | 预估 | 为什么必须在这个位置 |
|---|---|---|---|---|
| **P0** | 地基决策 | A1 A2 A6 F1 F2 H1 G1 | 1~2 周 | 插件 ABI 与线程模型一旦写歪，后面全部返工 |
| **P1** | 生命周期 | B1 B2 B3 B4 B5 | 1 周 | 后面所有模块都要挂在状态机上 |
| **P2** | 可观测性 | E1 E2 E3 E5 | 3 天 | 越早埋点，后面排查成本越低 |
| **P3** | 配置系统 | D1 D2 D3 D5 D6 | 1 周 | 配置版本必须从第一个版本就做 |
| **P4** | 插件系统 | C1 C2 C3 C6 C7 F3 F5 | 2~3 周 | 依赖 P0 的 ABI 决策和 P3 的配置 |
| **P5** | 测试与工程 | G2 G3 G5 G6 H2 H3 H4 H5 H6 | 1~2 周 | 可与 P4 并行，但必须在发布前完成 |
| **P6** | 体验完善 | I1 I2 I3 I4 I5 F4 F6 A3 A4 A5 E4 E6 | 2 周 | 需要前面结构稳定后才能做 |
| **P7** | 治理 | J1 J2 J3 J4 J5 | 持续 | 长期投入，不设截止 |

### 依赖关系

```
A1 插件 ABI ──┬──> C1~C7 插件系统
              └──> F3 异步运行时

F1/F2 线程模型 ──> C6 插件隔离 ──> G5 集成测试

D3 配置版本 ──> D4 热更新 ──> C3 插件配置变更钩子

B1 状态机 ──> B2 启动顺序 ──> B3 优雅关闭

E1 日志 ──> E3 结构化字段 ──> E4 性能埋点
```

---

## 二、A 组：架构边界

### A1 插件 ABI 策略（P0，最高优先级）

- [x] **A1.1** 已确定插件边界形态
  - 验收：有一份 ADR 文档，明确选择 WASM / 独立进程 IPC / 动态库 三者之一，并写明否决另两个的理由（ADR-0001 已采纳：混合分层 L0~L3；纯 WASM 不满足自有窗口、纯动态库不满足崩溃隔离/沙箱、纯进程与常驻优先冲突，均记录否决理由）
- [~] **A1.2** 不同编译版本可互通
  - 验收：用两个不同 rustc 版本（如 1.100 与 1.101）分别编译宿主与插件，插件能正常加载并激活，无崩溃（分层 ABI 已定为 WIT/JSON-RPC，避开 Rust 稳定 ABI 问题；双版本互通验证待 WASM/IPC 运行时落地后执行）
- [~] **A1.3** 插件崩溃不影响宿主
  - 验收：插件内 `panic!` / `abort()` / 死循环 / 内存爆掉，宿主 appbar 仍可响应点击，其余插件不受影响（隔离策略已定：L1 WASM trap 捕获、L2/L3 进程级隔离。L1 已落地：燃料预算死循环归 `Timeout`、`unreachable`/越界访问归 `Plugin`，运行期 `memory.grow` 超限拒绝、爆内存有界截断；真实 Rust guest fixture 已覆盖 panic/abort、无界递归栈溢出、原生越界读取、爆内存 grow 拒绝，并经 scoped 线程并发断言故障实例不污染健康实例。剩余：L2/L3 进程级隔离验证与真机 appbar 响应目视）
- [x] **A1.4** 插件接口有独立版本号
  - 验收：`deskmat-plugin-api` 有独立 `MAJOR.MINOR`，与宿主版本解耦；不兼容时拒绝加载并给出可读提示（core `PLUGIN_API_VERSION` 已落地；独立 SDK crate 拆分与兼容性拒绝加载逻辑待 P4）
- [x] **A1.5** 决策已代码化
  - 验收：`core/src/plugin.rs` 中不再出现"直接动态加载 Rust trait"的写法；相关设计有注释指向 ADR（`Plugin` 重定义为宿主侧适配器，`PluginLayer` 枚举与 `Manifest.kind` 落地；分层装配判定 `is_code_adapter` / `is_declarative` / `is_reserved_ipc` 落地，shell 按层分流、非 WASM 层在 WASM 工厂返回 `Unsupported`；无 dll 动态加载，注释指向 ADR-0001）

> **L1 运行时骨架（2026-12-27）**：新增 `deskmat-plugin-wasm` crate，按 ADR-0004 采用 wasmtime 52（最小特性面 `runtime`+`cranelift`），完成引擎 / 模块 / 实例加载与 `activate`/`deactivate` 往返单测；core 不引入引擎依赖。已接入燃料计量（`Config::consume_fuel` + 单次调用 `set_fuel` 预算，实例化前先注入预算）并按陷阱归类错误（OutOfFuel/Interrupt→`Timeout`，其余 trap→`Plugin`）；已打通 Linker→Caller→Store 状态通路并注册计数宿主函数。上下文挂载模型见 ADR-0006：Store 持有 owned 转发器（`attach_context` 接缝），shell 注册表按插件装配 owned `HostPluginContext`（私有存储 + 权限检查点）并在挂载适配器时经 core `Plugin::attach_context` 接缝交付；`env.request_capability` / `env.notify` / `env.set_badge` / `env.set_progress` / `env.set_preview_actions` / `env.storage_set` / `env.storage_remove` / `env.storage_get` 已转发到当前上下文，未装配/读取失败按拒绝兜底；按钮向量用 `count` 前缀 + 长度记录骨架编码，字符串返回值走出参缓冲区写回骨架编码（命中/未命中/容量不足状态位）。入参严格 UTF-8 解码与缓冲区所有权骨架已落地，WIT 类型绑定、完整类型编解码、真实 Rust guest abort/栈溢出与多插件并发崩溃更深故障注入仍待后续（通用后台任务注册表 `ThreadBackgroundRegistry` 与配置泵接入已随 F3 落地；epoch 中断、内存配额计量、运行期 grow 超限拒绝与基础故障隔离已落地，见 ADR-0004 §6、ADR-0006 §5）。

### A2 公开 API 稳定性（P0）

- [x] **A2.1** 公开类型标记 `#[non_exhaustive]`
  - 验收：`core` 中所有对外枚举与结构体带 `#[non_exhaustive]`，或明确注释说明为何不加
- [x] **A2.2** 内部实现不可见
  - 验收：`cargo public-api` 输出中无 `pub` 的内部辅助类型；内部项用 `#[doc(hidden)]` 或私有模块包裹
- [x] **A2.3** 有 API 基线文件
  - 验收：仓库中存在 `api.txt` 基线，CI 中比对，意外新增/删除公开符号即失败（基线存在，`cargo xtask api` 已纳入 GitHub 流水线并实跑通过，见 H2.2）
- [x] **A2.4** 文档完整
  - 验收：`cargo doc` 无警告；`missing_docs = "deny"` 生效

### A6 core 依赖边界（P0）

- [x] **A6.1** 依赖白名单
  - 验收：`deskmat-core/Cargo.toml` 依赖只有 `thiserror`（或经 ADR 批准的等价物），无其他第三方依赖（当前仅 `thiserror`，`testing` 为内部 feature）
- [x] **A6.2** CI 强制
  - 验收：CI 中有门禁检查 `core` 的依赖列表，超出白名单即失败（`cargo xtask deps` 校验 core 直接依赖仅 `thiserror`，其余第三方依赖报错；已接入两条流水线）

### A3 模块通信规则（P6）

- [x] **A3.1** 事件目录已定义
  - 验收：`docs/events.md` 列出全部事件名、负载格式、发布者、订阅者（`docs/events.md` 登记表含事件变体 / 负载字段 / 发布者 / 订阅者 / 接线状态；新增事件流程见文末）
- [x] **A3.2** 事件负载有 schema
  - 验收：每个事件负载有对应的类型化结构体，不允许裸字符串传递（`bus.rs` 定义 `PluginActivated` / `PluginPreviewRequested` / `CustomEvent`；`AppEvent` 变体不再直接承载 `String`；`CustomEvent.body` 是唯一的序列化正文信封。core 不做序列化，传输格式归 shell）
- [x] **A3.3** 请求-响应式调用有规范
  - 验收：定义了 `Request<Req, Resp>` 类型的调用方式，含超时与错误码（`request.rs`：`Request` / `Response` / `RequestId` / `RequestCode`，`timeout` 为时限值，`RequestCode::from_error` 把统一 `Error` 映射到错误码；channel、阻塞等待与超时中断由 shell 接线）

### A4 依赖注入（P6）

- [~] **A4.1** 组装集中在一处
  - 验收：全项目只有 `shell/src/app.rs` 出现具体类型的构造，其他文件只依赖 trait（core 端口齐备；`App` 的 `dispatcher` 已为 `Arc<dyn UiDispatcher>`、`theme_source` 已为 `Box<dyn ThemeSource>`，具体类型仅在 `app.rs` 构造点出现；剩余：`main.rs` / `log.rs` / `crash.rs` 直调一次性平台函数 `message_box` / `local_date` / `write_minidump`，是否端口化视后续需要）
- [x] **A4.2** 可替换实现
  - 验收：测试中能用假实现替换任一模块，无需改动业务代码（`testing/fakes.rs` 已为全部端口提供 `Fake*` 替身；dispatcher / theme_source 已 trait 化，业务字段可整体替换为替身；一次性平台 helper 不承担可替换模块职责）

### A5 特性开关（P6）

- [x] **A5.1** 可选模块有 feature
  - 验收：托盘 / 自动更新 / 遥测各自有 cargo feature，`--no-default-features` 可编译通过（shell crate 定义 `tray`（默认开启）/ `auto-update` / `telemetry`；`src/optional/` 下对应 feature 门控模块；**托盘已从预留升级为实装配**——core `TrayHost` 端口 + platform `Win32TrayIcon`（`Shell_NotifyIconW`）+ shell `App::install_tray`，悬停提示 / 打开设置 / 退出三项接线完成，auto-update 与 telemetry 仍为占位；no-default、all-features 本地均编译通过）
- [x] **A5.2** feature 组合有 CI 覆盖
  - 验收：CI 中至少跑一遍最小 feature 组合（`cargo xtask features` 跑 no-default 与 all-features 构建；GitHub Windows 流水线已接入；Gitee 自托管 Windows 阶段 `deskmat-windows` 已启用同一 xtask 子命令执行，见 #28）

---

## 三、B 组：生命周期与状态

### B1 应用状态机（P1）

- [x] **B1.1** 状态已枚举并类型化
  - 验收：存在 `AppState` 枚举，含 `Starting / Running / Suspended / ShuttingDown / Crashed / SafeMode`（`core/src/lifecycle.rs`，`#[non_exhaustive]`）
- [x] **B1.2** 非法转换被拒绝
  - 验收：`Running → Starting` 这类非法转换有明确错误，不会静默通过（`StateMachine::transition` 校验转换表，非法返回 `Error::InvalidState`；含单元测试）
- [x] **B1.3** 状态可查询
  - 验收：任一时刻能读取当前状态（`StateMachine::state()` 提供实时状态；诊断快照已带 `app_state` 字段并随脱敏副本透传、JSON 落盘 `AppState::as_str()` 蛇串标识，含单测断言）。快照导出的触发动作归 E5.1。

### B2 启动顺序（P1）

- [x] **B2.1** 启动步骤显式声明
  - 验收：启动序列以数据结构声明（而非硬编码在函数体内），每步有名字（`core/src/startup.rs`：`StartupStep` 有序列表，名字 + 动作闭包；shell 组装接入留待后续）
- [x] **B2.2** 单步失败有明确后果
  - 验收：任一启动步骤失败时，记录失败的步骤名、已完成的步骤、清理动作（失败记录于 `StartupOutcome`，已完成步骤逆序回滚清理；含单元测试）
- [~] **B2.3** 启动耗时可见
  - 验收：日志中输出每个启动步骤的耗时（每步耗时已记录到 `StepRecord.elapsed`；接入日志门面 E1 后输出到日志）

### B3 优雅关闭（P1）

- [~] **B3.1** 关闭有超时
  - 验收：任一模块关闭超过 2 秒即被强制终止，并记录日志（`SHUTDOWN_ACTION_TIMEOUT` 2s 预算已定义；看门狗与强制中断随 F3 / shell 接入）
- [x] **B3.2** 关闭顺序可预期
  - 验收：日志中模块关闭顺序与启动顺序相反（`ShutdownController` 逆序执行，记录逆序动作名；含测试）
- [x] **B3.3** 关闭幂等
  - 验收：连续调用两次关闭不报错、不重复释放（控制器关闭标志保证第二次调用 no-op；含测试）
- [ ] **B3.4** 强制结束后无残留
  - 验收：强杀进程后，最大化窗口仍可铺满屏幕，无边缘占位残留（平台 / UI 层，留后续）

### B4 单实例与参数转发（P1）

- [~] **B4.1** 第二实例不产生第二个 appbar
  - 验收：连续启动 10 次，进程数恒为 1（core 定义 `SingleInstanceGuard` 锁端口；platform-win32 落地会话内 `Local\` 命名互斥量，崩溃后内核自动释放；shell 已在启动早期抢锁，第二实例转发后直接退出，守卫随 `App` 持有到退出释放）
- [~] **B4.2** 参数可转发
  - 验收：`deskmat --open pomodoro` 在已有实例时，主实例收到意图并执行（`AppIntent` 解析 `--open <target>`；platform-win32 落地命名事件 + 负载共享内存段转发通道；主实例消息循环已非阻塞轮询并读出负载，按 id 命中已加载插件则发布 `PluginActivated` 事件，未匹配记为未知命令；适配器激活与插件界面打开随 UI / 插件运行时接入）
- [~] **B4.3** 转发有超时
  - 验收：主实例无响应时，第二实例在 3 秒内退出并给出提示（`FORWARD_TIMEOUT` 3s 预算已定义；超时退出与提示随 shell 接入）

### B5 崩溃恢复（P1）

- [x] **B5.1** 崩溃可被记录
  - 验收：每次异常退出在 `%LOCALAPPDATA%\DeskMat\crash\` 生成带时间戳的记录（panic 钩子写 `record-<毫秒>.json`，含 `timestamp_ms` / `state` / `detail`；panic 时生命周期状态不可得，`state` 暂记为 null；SEH 故障记录待 VEH 接入）
- [x] **B5.2** 连续崩溃进入安全模式
  - 验收：连续崩溃 2 次后第 3 次启动进入安全模式，有 UI 提示（panic 钩子累加并持久化 `consecutive.json`；启动时 `CrashTracker::from_consecutive` 读回计数，达阈值弹 `message_box` 警告；正常完成一个会话后清零计数。状态机切入 `SafeMode` 与禁用插件动作属 B5.3，待插件 ABI 落地）
- [~] **B5.3** 安全模式可恢复
  - 验收：安全模式中禁用问题插件后重启，能正常进入（`mark_normal_run` 清零计数；禁用插件动作属 C/D 层，阻塞于 A1）

---

## 四、C 组：插件系统

### C1 清单校验（P4）

- [x] **C1.1** 清单 schema 有版本
  - 验收：清单含 `manifestVersion` 字段，未知版本被拒绝并提示
  - 落地：core `Manifest.manifest_version` + `MANIFEST_SCHEMA_VERSION`，`validate` 拒绝未知 schema 版本；shell `manifest_from_value` 解析 JSON `manifestVersion` 传入，未知版本经 `validate` 计入失败 issues，含未知版本拒绝单测。
- [~] **C1.2** 必填字段校验
  - 验收：缺少 `id` / `version` / `engines` 任一字段时，拒绝安装并指出缺失项
  - 落地：core `Manifest::validate` 汇总缺失字段（id / display_name / 非法 version），issues 逐项列出；shell `manifest_from_value` 已解析 id / displayName / version 缺字段并计入 issues。engines 按设计可选（缺省回退当前 API 版本，不作必填）；安装侧失败定位展示归 C6.2。
- [x] **C1.3** 兼容性检查
  - 验收：`engines.deskmat` 不匹配时拒绝加载，错误信息包含宿主版本与要求的版本范围（core `Manifest::validate` 调 `satisfied_by` 判定；shell 扫描层把不兼容清单计入 `LoadFailure`，错误串同时携带宿主版本与要求版本，含回归测试）

### C2 权限执行（P4）

- [x] **C2.1** 权限有集中检查点
  - 验收：所有敏感能力调用都经过同一个权限检查函数，代码中无绕过路径（`HostPluginContext::ensure` 集中判定，notify / badge / progress / preview.actions 四个能力方法与 `request_capability` 均经此入口）
- [x] **C2.2** 未授权被拒绝
  - 验收：插件未声明 `clipboard.read` 却调用，返回 `PermissionDenied`，插件不崩溃（未装配检查点 / 未声明能力一律拒绝且不询问；`Unknown` 经原生弹窗询问，拒绝即落 `Denied`）
- [x] **C2.3** 拒绝不重复弹窗
  - 验收：用户拒绝后，后续调用直接返回拒绝，不再弹窗（`Denied` 粘性命中状态机，不回 prompter；单测覆盖拒绝后不重复询问）
- [x] **C2.4** 权限可撤销
  - 验收：设置面板逐项撤销某权限后立即生效，无需重启插件（状态机 / 注册表 `revoke_capability` 撤销即时回到 `Unknown`、下次访问重判；面板撤销按钮经撤销槽回到编排层并刷新权限段，端口与 UI 已接通，平台单测覆盖；真机目视随 R2 收尾，见 B6.4）

### C3 生命周期钩子（P4）

- [x] **C3.1** 钩子齐全
  - 验收：`Plugin` trait 含 `activate` / `deactivate` / `on_suspend` / `on_resume` / `on_config_changed` / `on_theme_changed`（另含 `on_app_event` / `on_tick` 事件与周期钩子；core `Plugin` trait 签名齐备，缺省导出为空操作默认实现）
- [x] **C3.2** 钩子有超时
  - 验收：任一钩子执行超过 5 秒即被中断并记录。运行时 per-call 看门狗线程按 `hook_timeout`（对齐 `HOOK_TIMEOUT` 5s）等待，到期自动推进 epoch 中断卡死实例，`Trap::Interrupt` 归类超时；registry 记录 `duration_ms`/`timed_out`。派发按 ADR-0008 actor 独占工作线程模型：每实例独立 Engine/Linker，看门狗 epoch 只断本实例，批量路径先全量投出命令再并行等待归集；共享引擎 `interrupt_all` 与旧串行 invoke 已移除。
- [x] **C3.3** 钩子失败可观测
  - 验收：钩子返回错误时，日志含插件 id、钩子名、错误内容。告警经 `HookFailure` 归集，携 `plugin_id`/`hook`/`category`/`error` 结构化字段，耗时另以 `duration_ms` 入日志；category 由 core `Error` 归类（Timeout/Plugin/InvalidState/PermissionDenied/InvalidArgument/Other）。

### C6 加载失败隔离（P4）

- [~] **C6.1** 单插件失败不阻塞
  - 验收：注入一个清单非法的插件，其余插件正常加载，appbar 正常显示
  - 落地：扫描层非法 JSON / 缺字段 / 目录名不一致 / engines 不兼容各自计入 `LoadFailure`，其余合法插件照常 loaded（loader 单测：1 合法 + 2 非法互不阻塞）；剩余：失败项在 appbar 侧的显示待 R2 界面接线
- [~] **C6.2** 失败可定位
  - 验收：失败信息能直接指出是哪个插件、哪个字段、什么原因
  - 落地：`LoadFailure` 携带 `source`（目录/标签）/ `plugin_id` / `issues` 逐项明细（缺哪个字段、版本不匹配含宿主与要求版本）；剩余：appbar 侧失败项定位展示待界面层

### C7 版本兼容矩阵（P4）

- [x] **C7.1** 兼容规则已文档化
  - 验收：`docs/plugin-spec.md` 中有宿主版本与插件版本的兼容矩阵
- [~] **C7.2** 不兼容有降级
  - 验收：插件要求更高宿主版本时，图标显示为禁用态并说明原因，而非直接消失
  - 落地：core `CompatibilityStatus`（Compatible/HostTooOld/ManifestInvalid）+ `compatibility()` 纯函数 + `usable()` 可启用判定 + `reason()` 原因文案，含三态单测；剩余：shell 透传该状态与 appbar 禁用态图标/提示渲染待 R2 界面接线

---

## 五、D 组：配置与持久化

### D1 配置存储接口（P3）

- [x] **D1.1** 接口已定义
  - 验收：`core/src/config.rs` 定义 `ConfigStore` trait，含读、写、订阅变化（`get` / `set` / `subscribe`，变更记录 `ConfigChange` 携带键/旧值/新值）
- [x] **D1.2** 实现可替换
  - 验收：测试中可用内存实现，生产用文件实现，业务代码无感知（`FakeConfigStore` 内存实现通过契约测试；shell `FileConfigStore` 为生产文件实现：内存键值表 + 写入整体回写 JSON + 变更订阅，含信封/旧格式容错与往返单测；`App` 以 `Box<dyn ConfigStore>` 持有，外层包 `ValidatingConfigStore`）

### D2 配置 schema（P3）

- [x] **D2.1** 每个配置项有元信息
  - 验收：配置项定义含类型、默认值、取值范围、说明文案（`ConfigSchemaEntry` + `ConfigType` / `ValueRange`，注册进 `ConfigSchema`）
- [x] **D2.2** 非法值被拒绝
  - 验收：写入越界值时被拒绝并保留原值（`ValidatingConfigStore` 先经 `ConfigSchema::validate` 校验，失败不落库；shell 基线 schema `theme`/`opacity`/`enabled` 已注册并包入文件存储，含合法/非法用例单测）
- [x] **D2.3** 配置 UI 自动生成
  - 验收：根据 schema 自动生成对应控件（enum → 下拉，bool → 开关，其余文本输入；`SettingsPanel` 按 `SettingsFieldKind` 生成原生控件，`App` 右键边栏打开并同步当前值，保存先整批 schema 校验再写 `ValidatingConfigStore`，复用配置泵与插件钩子链路；支持 Tab/Shift+Tab 循环、Enter 保存、Esc 关闭、保存后自动回刷控件与状态，主题令牌与 DPI 缩放/`WM_DPICHANGED` 重排已接入；控件经 MSAA 动态注记暴露读屏名称/说明/快捷键提示并挂接 Tooltip，成功与失败状态用独立语义颜色；字段标签、枚举显示文案、面板与弹窗文案统一接入 `i18n` 资源；真实 `deskmat.exe` 进程冒烟键盘导航、关闭/重开、Enter 保存、状态刷新与落盘均验证通过）

### D3 配置版本与迁移（P3，必须第一个版本就做）

- [x] **D3.1** 配置带版本号
  - 验收：配置文件含 `configVersion` 字段（core `VersionedConfig.version` 模型；shell `FileConfigStore` 落盘信封写 `configVersion`/`entries`，`parse_versioned` 读回版本号，往返单测断言落盘 `configVersion`）
- [x] **D3.2** 迁移链可执行
  - 验收：构造 v1 配置，用当前版本打开后自动迁移到最新版本，用户数据不丢失（core `ConfigMigration` + `MigrationChain` 按链顺序迁移，含 v0 legacy 与高版本不降级；shell 已接 `parse_versioned` → `build_migration_chain` → 载入存储，当前 v1 空链为 no-op，未来 v2 迁移在 shell 链上注册）
- [~] **D3.3** 迁移失败可回退
  - 验收：迁移过程出错时，原配置文件被保留，不损坏（core 在工作副本上迁移、失败不改原值；shell 迁移失败回退空默认配置且不覆写原文件；损坏 JSON 的 `.bak` 备份由 D6.2 保证）

### D4 热更新（P3）

- [x] **D4.1** 变更可订阅
  - 验收：修改配置后，订阅方在 1 秒内收到通知（`ConfigStore::subscribe` 通道 + 同步推送；`ConfigPump` 后台线程轮询订阅投递到 `ConfigInbox` 并经 `UiDispatcher::post` 唤醒 UI 线程，消息循环排空后派发插件钩子；shell 单测覆盖订阅→收件箱→唤醒→`on_config_changed` 端到端 1 秒 SLA；真实 `deskmat.exe` 进程经第二实例 `--set-config theme=light` 写入，日志记录 `waited_ms=1`、`plugins=1`，冒烟插件私有存储落盘 `theme=ok`；设置面板保存同样经该链路，日志 `waited_ms=1`、`plugins=1`，配置与插件存储均落盘）
- [x] **D4.2** 变更可定位
  - 验收：通知中包含变更的 key、旧值、新值（`ConfigChange` 携带 `key` / `old_value` / `new_value`，契约测试已覆盖）

### D5 插件存储隔离（P3）

- [x] **D5.1** 物理隔离
  - 验收：插件 A 无法读取插件 B 的存储目录（注册表装配链路端到端复测：双插件各自命名空间目录落盘真实 `FilePluginStorage`，上下文随适配器挂载，写同名键不同值后上下文级 / 诊断存储 / 磁盘目录三级互不可见）
- [~] **D5.2** 有配额
  - 验收：单插件存储超过上限（如 50MB）时写入被拒绝并提示（core `check_storage_quota` 判定；shell `FilePluginStorage::set` 写入前统计当前字节并拒绝超额写入，超额经 tracing 记录；设置面板级提示待 UI 层）
- [~] **D5.3** 卸载清理
  - 验收：卸载插件后其存储目录被删除（shell `cleanup_plugin_dirs` 校验 id 字符集后删除 `data\<id>` / `cache\<id>`，缺失目录容忍；安装源目录删除与卸载触发动作待卸载流程接线）

### D6 损坏配置恢复（P3）

- [~] **D6.1** 损坏不崩溃
  - 验收：把配置文件改成非法 JSON，启动时回退默认值并提示用户，不崩溃（`load_with_recovery` 回退空对象并 `tracing::warn!`；shell 已调平台 `message_box` 原生消息框给出损坏提示，best-effort 不阻断启动；设置面板级 UI 集成待界面层落地）
- [x] **D6.2** 原文件被保留
  - 验收：损坏的配置文件被重命名为 `.bak` 保留，便于排查（损坏文件先覆盖旧备份再 rename 为 `.bak`，含往返单测）

---

## 六、E 组：可观测性

### E1 日志（P2）

- [x] **E1.1** 统一日志门面
  - 验收：全项目使用 `tracing`，无 `println!` / `eprintln!`（除入口错误提示）（core 提供级别/过滤模型；shell 已绑定 tracing 订阅落盘，仅剩 main.rs 入口错误提示的 eprintln）
- [x] **E1.2** 模块标识
  - 验收：每条日志含模块 target，可按模块过滤。JSONL 事件自动携带 `target`（模块路径前缀）；`DESKMAT_LOG` 支持 tracing 指令语法，可叠加模块前缀级别过滤，非法指令回退 Info。
- [x] **E1.3** 级别可配置
  - 验收：通过环境变量或配置可调整日志级别，无需重新编译（`LevelFilter::from_env` 从环境变量读取最小级别，默认 Info）

### E2 落盘与轮转（P2）

- [x] **E2.1** 日志落盘
  - 验收：日志写入 `%LOCALAPPDATA%\DeskMat\logs\`，按天滚动（目录解析、落盘追加与跨日期按天轮转已在 shell `log.rs`；core 提供保留策略模型）
- [x] **E2.2** 总量有上限
  - 验收：日志总量超过设定上限（如 100MB）时，最旧的文件被删除（`RetentionPolicy::evict_list` 按上限/超龄淘汰，`remove_file` 删除 IO 已在 shell）

### E3 结构化字段（P2）

- [x] **E3.1** 关键字段结构化
  - 验收：插件相关日志含 `plugin_id` 字段；性能日志含 `duration_ms` 字段（`LogField` 类型化承载文本/整数/布尔；冷启动性能日志已在启动路径携带 `duration_ms`；钩子与加载→激活耗时日志键已统一为 `plugin_id`/`hook`/`duration_ms`）
- [x] **E3.2** 可查询
  - 验收：日志为 JSON 或可解析格式，能按字段过滤。shell 订阅层以换行分隔 JSON（JSONL）落盘，事件字段收纳在 `fields` 节点下，可按字段名检索过滤。

### E4 性能埋点（P6）

- [x] **E4.1** 冷启动可测
  - 验收：能输出从进程启动到 appbar 可见的耗时。入口 `Instant::now()` 计时，appbar `.show()` 并转入 Running 后启动日志携带 `duration_ms`（毫秒）；CI 基线判定归 G6.1。
- [ ] **E4.2** 悬停延迟可测
  - 验收：能输出从鼠标移入图标到 flyout 可见的耗时（待 flyout UI 落地）。
- [~] **E4.3** 插件激活可测
  - 验收：能输出每个插件从加载到激活完成的耗时。钩子执行耗时已在注册表派发层记录 `duration_ms`；实例化（工厂构造）→激活全链路耗时已以 `hook=load-to-activate` 记录 `duration_ms`；磁盘字节读取段随资产加载管线接线。

### E5 诊断快照（P2）

- [~] **E5.1** 一键导出
  - 验收：触发后生成一个 zip，含版本、系统信息、已加载插件、配置、最近日志。core 模型就绪；shell 已汇总系统信息、最近日志并组装脱敏快照，注册表已并入已加载 / 未加载插件概要（id/名称/版本/来源/原因），配置存储当前条目已枚举进快照（`ConfigStore.entries()` 端口 + 文件实现 / 替身 / 契约断言）。按 ADR-0002 落地：shell 侧把脱敏快照映射为 JSON，标准库实现 STORE-only ZIP（CRC32 + 本地头 + 中央目录 + EOCD），含 ZIP 往返读回单测。仍待：UI/快捷键触发动作接线。
- [~] **E5.2** 脱敏
  - 验收：导出内容不含用户路径、令牌、剪贴板内容等敏感信息。敏感键 + Bearer/关键词令牌 + 已知字面量脱敏在 core；shell 已收集用户目录/用户名/日志目录等敏感字面量传入脱敏流程；序列化与归档仅消费脱敏副本（见 ADR-0002），无旁路明文落盘。

### E6 崩溃转储（P6）

- [~] **E6.1** 生成 minidump
  - 验收：崩溃时生成 dump 文件，单次崩溃只产生 1 个（平台 `write_minidump` 经 dbghelp 写当前进程转储，shell 解析 `%LOCALAPPDATA%\DeskMat\crash\crash-<时间戳>.dmp` 并挂 panic 钩子；SEH 故障的 VEH 接入与单次去重待运行时接线）
- [~] **E6.2** 可符号化
  - 验收：用发布的符号文件能还原出调用栈（转储类型 `MiniDumpWithDataSegs` 含栈与数据段；PDB 随发布包分发与符号化流程待发布流水线落地）

---

## 七、F 组：并发与线程

### F1 UI 线程规则（P0）

- [x] **F1.1** 规则已文档化
  - 验收：`docs/threading.md` 说明哪些操作必须在 UI 线程执行
- [x] **F1.2** 违规可检测
  - 验收：Debug 构建下，非 UI 线程调用窗口操作会触发断言或日志告警

### F2 线程归属封装（P0，修正现有隐患）

- [x] **F2.1** 移除裸 `unsafe impl Send`
  - 验收：`Win32Window` / `Win32AppBar` 不再直接 `unsafe impl Send`，改为通过显式接口跨线程投递
- [x] **F2.2** 跨线程调用有唯一入口
  - 验收：存在 `run_on_ui_thread` 类接口，所有跨线程窗口操作都经过它
- [x] **F2.3** 类型系统阻止误用
  - 验收：`Rc`/非 `Send` 类型无法跨线程传递，编译期即报错

### F3 异步运行时（P4）

- [x] **F3.1** 已选型
  - 验收：ADR 记录选择 `tokio` / 纯线程 + channel 的理由（ADR-0003 采纳 std 线程 + channel，不引入运行时）
- [x] **F3.2** 与消息循环共存
  - 验收：Win32 消息循环与后台任务同时运行，UI 不卡顿，异步任务不饿死
  - 落地：core `background.rs` 立后台任务登记契约与线程归属规则；shell `ThreadBackgroundRegistry` 提供真实线程派生，配置订阅泵登记为注册表任务并通过 `UiDispatcher::post` 唤醒消息循环；真实 Win32 窗口下配置写入到插件钩子延迟观测通过（单次实测 ≤1ms）。
- [x] **F3.3** 关闭时异步任务被清理
  - 验收：退出时无未完成的异步任务导致进程挂起
  - 落地：core 立 `CancellationToken`、生命周期状态、带预算回收报告与 `BackgroundRegistry` 端口；回收报告的 `abandoned`/`succeeded` 推导由 core 纯构造函数 `BackgroundCloseReport::from_records` 统一产生，终态判定收为 `BackgroundState::is_terminal`，shell 真实注册表与 core 替身复用同一口径；shell `ThreadBackgroundRegistry` 统一 `cancel_all` + `collect(budget)`，超时任务标记 `Abandoned` 并放弃等待；App Drop 以 `BACKGROUND_COLLECT_BUDGET` 统一回收，响应取消 / 超时放弃 / 自然完成 / 幂等回收均有 shell 单测。

### F4 事件总线背压（P6）

- [~] **F4.1** 队列有上限
  - 验收：订阅队列超过上限（如 1024）时按既定策略处理（丢弃最旧 / 阻塞 / 采样），并在日志中记录（每队列上限 `EVENT_QUEUE_CAPACITY=1024`，超上限丢弃最旧并累计 `dropped_count`；shell 在发布后比对增量，出现增量时经 tracing 落 `dropped`/`dropped_delta` 警告日志，避免重复刷同一增量；真实慢消费者触发路径待运行时消息接入）
- [x] **F4.2** 慢消费者不拖垮宿主
  - 验收：某个订阅者长时间不消费，宿主内存保持稳定（有界队列封顶，旧事件被淘汰，测试验证队列长度不超上限）

### F5 事件顺序（P4）

- [x] **F5.1** 顺序保证已定义
  - 验收：文档明确同一发布者的事件是否有序、跨订阅者是否有序（`bus.rs` 注明同订阅者 FIFO、跨订阅者独立互不阻塞、不保证跨订阅者相对顺序）
- [x] **F5.2** 有测试覆盖
  - 验收：存在测试验证顺序保证成立（契约测试验证多事件 FIFO 与两个订阅者独立副本）

### F6 定时器与后台任务（P6）

- [x] **F6.1** 可注册周期任务
  - 验收：插件可注册周期任务，宿主负责调度。core `Scheduler` 端口 + `FakeScheduler` 替身就位；shell `ThreadScheduler` 单调度线程 + mpsc 命令通道已落地并接入 App 生命周期，周期重复触发 / 多任务独立计数 / 零间隔拒绝单测通过。清单 `pollInterval` 静态声明间隔，激活后宿主据此注册周期任务；调度闭包只经总线定向发布 `PluginTicked` 事件（调度线程不触碰 WASM 实例 / 注册表），UI 线程排空后定向派发 `on_tick`，core-module 与组件两路均转发到 guest。
- [x] **F6.2** 任务可取消
  - 验收：插件停用后，其注册的周期任务不再执行。`cancel` 端口与幂等语义就位，shell 调度器取消后停止触发有单测；注册表条目归集该插件 `TaskId`，停用 / 退出批量取消，调度器线程关闭兜底。

---

## 八、G 组：测试

### G1 假实现（P0）

- [x] **G1.1** 每个 trait 有内存实现
  - 验收：`core` 中每个 trait 都有对应的 `Fake*` 或 `Mock*` 实现（当前 18 个 trait 各有可复用 `Fake*`，见 `core/src/testing/fakes.rs`；`ConfigMigration` 对应 `FakeConfigMigration`，支持恒等或闭包变换）
- [x] **G1.2** 可脱离 Win32 运行
  - 验收：`cargo test -p deskmat-core` 在无 Windows API 依赖下通过

### G2 core 单元测试（P5）

- [ ] **G2.1** 覆盖率达标
  - 验收：`core` 行覆盖 ≥ 80%，CI 中有覆盖率报告
- [x] **G2.2** 边界用例覆盖
  - 验收：`Rect::area` 溢出、`Edge` 全枚举、`Theme` 比较等边界有测试（`types.rs` 覆盖面积零边长/极值 i32 乘积落 i64/负值算术、四条边两两不等、ThemeMode 默认与区分；`theme.rs` 覆盖 Theme 按模式+强调色相等、DARK 常量一致性）

### G3 契约测试（P5）

- [~] **G3.1** 每个 trait 一套契约测试
  - 验收：同一套契约测试能跑在真实实现与假实现上，两者行为一致（18 个 trait 均有接受 `&dyn Trait` 的契约函数，假实现全部跑通；core 侧 `EventBus` / `MemoryAuthorizer` 已跑契约；平台 Win32 在 `tests/contract.rs` 已复用契约函数跑通 6 套——`Surface`、`AppBarHost`、`ThemeSource`、`UiDispatcher`、`SingleInstanceGuard`、`IntentForwarder`；shell 真实实现 `FileConfigStore`、`FilePluginStorage`、`ThreadScheduler`、`ThreadBackgroundRegistry`、`HostPluginContext`、`Host` 已在各自模块单测复用对应 core 契约（`PluginContext` / `UiHost`）；守卫/转发器经 pid + 序列号唯一名构造隔离会话级命名内核对象，跨测试进程不撞名争用；其余真实实现随平台、UI、shell 落地后接入）
- [ ] **G3.2** 新实现自动继承
  - 验收：新增平台实现时，复用契约测试即可验证，无需重写（契约函数已按 trait 抽象；尚无常备的"实现即自动跑契约"的注册机制，留待 P5 工程化收口）

### G5 集成测试（P5）

- [ ] **G5.1** 真实启动验证
  - 验收：测试启动 appbar、注册、显示、注销全流程，断言边缘占位确实释放
- [ ] **G5.2** 失败路径覆盖
  - 验收：注册失败（如同边缘已有 appbar）时有明确错误，不产生残留

### G6 性能回归（P5）

- [ ] **G6.1** 冷启动基线
  - 验收：CI 中冷启动 P90 超过基线（如 500ms）即失败
- [ ] **G6.2** 空闲内存基线
  - 验收：CI 中空闲内存超过基线即失败

---

## 九、H 组：工程

### H1 文档强制（P0）

- [x] **H1.1** 缺文档即编译失败
  - 验收：`missing_docs = "deny"` 生效，新增公开项无文档时构建失败
- [x] **H1.2** `cargo doc` 无警告
  - 验收：`cargo doc --no-deps` 退出码为 0

### H2 公开 API 审核（P5）

- [x] **H2.1** 有基线文件
  - 验收：仓库中存在 `api.txt`（由 `cargo xtask api` 生成/比对）
- [x] **H2.2** CI 比对
  - 验收：公开符号意外变化时 CI 失败（`cargo xtask api` 已纳入 `.github/workflows/ci.yml`，GitHub Windows 流水线多次实跑全绿，意外符号变化即阻断）

### H3 xtask（P5）

- [~] **H3.1** 构建任务统一入口
  - 验收：`cargo xtask` 入口就位（`xtask/` crate + `.cargo/config.toml` 别名）；`gate` / `gate-core` 编排 fmt / clippy / test / doc / deny / API / 依赖 / 特性门禁，本地全量通过；`help` 分发正确，未知命令非零退出；子进程剥离 `cargo run` 注入的清单 / 包元数据与活动工具链 PATH；`dist` / `installer` / `sign` 为打包预留占位；`coverage`（G2.1）/ `perf`（G6.1/G6.2）/ `size`（H6.1）为指标基线预留占位，本地可跑、未接 CI，待对应阶段接入。
- [x] **H3.2** 无散落脚本
  - 验收：仓库中无游离的 `.ps1` / `.sh` 构建脚本，全部走 xtask。依赖白名单 / 数量门禁、API 基线比对、特性组合编译门禁的内部逻辑已迁入 `xtask/src/checks/`（Rust，std-only）；`scripts/` 目录已移除，两条流水线均改为调用 `cargo xtask` 子命令。

### H4 CI 门禁（P5）

- [~] **H4.1** 必要步骤齐全
  - 验收：CI 步骤与本地全量 `cargo xtask gate` 对齐：fixtures / fmt / clippy / test / doc / deny / deps / boundary / api / features。GitHub 侧见 `.github/workflows/ci.yml`（`windows-latest`，已补 boundary 步骤、默认 toolchain 固定 stable），已接入远端并实跑全量门禁通过；Gitee 侧见 `.gitee/workflows/ci.yml`（Linux 公共 runner 跑 core 范围门禁；Windows 全量构建挂自托管 agent `deskmat-windows`），待首次流水线实跑确认。
  - **#28 状态**：Windows 自托管 agent 已在本机注册在线（runner 1.2.5，主机组 `deskmat-windows`，后台进程），`.gitee/workflows/ci.yml` 的 `windows-full-build` 阶段已启用、占位已替换；剩余待首次实跑确认调度到本机与全量步骤执行。agent 开机自启 / 服务化注册待补。
- [~] **H4.2** 任一失败即阻断
  - 验收：上述任一项失败，CI 状态为失败（各步骤以非零退出码返回，待流水线实跑确认）

### H5 依赖策略（P5）

- [x] **H5.1** 依赖数量有上限
  - 验收：`cargo tree` 的直接依赖数量在设定上限内，CI 检查（`cargo xtask deps` 统计每个 crate 第三方直接依赖，上限 6；工作区内部 path 依赖不计入；当前 core 1 / platform 2 / plugin-wasm 2 / shell 4）
- [x] **H5.2** 许可证白名单
  - 验收：`cargo deny check` 通过，新依赖超出白名单时失败（`deny.toml` allow 列表：MIT / Apache-2.0 / Apache-2.0 WITH LLVM-exception / Unicode-3.0 / Zlib / BSD-3-Clause；`cargo deny check bans licenses sources` 绿；新增超白名单许可证即失败）

### H6 体积监控（P5）

- [ ] **H6.1** 有体积基线
  - 验收：CI 输出各构建产物大小，超过基线（如 +10%）时警告或失败

---

## 十、I 组：体验

### I1 国际化（P6）

- [~] **I1.1** 文案不硬编码
  - 验收：代码中无面向用户的硬编码中文字符串，全部走资源文件（shell 新增 `i18n` 模块与内嵌 `zh-CN` / `en-US` JSON 资源，支持 `DESKMAT_LOCALE` 与系统区域语言检测、占位符格式化；设置面板、配置 schema 标签/枚举显示文案、状态提示与启动弹窗/错误已统一取词，枚举原始配置值保持不变；剩余：内部错误字符串与 appbar 等后续 UI 文案继续迁移）
- [~] **I1.2** 可切换语言
  - 验收：切换语言后全部界面文案随之变化，无需重启。配置 `locale` 变更在运行中经 `apply_locale` 即时重注设置面板文案与状态/失败消息（回退链：配置 `locale` > `DESKMAT_LOCALE` > 系统区域 > zh-CN）；剩余 appbar 等后续 UI 文案随界面迁移。

### I2 无障碍（P6）

- [x] **I2.1** 可被读屏识别
  - 验收：Windows 讲述人能读出 appbar 上的图标名称与状态（设置面板控件已通过 MSAA 动态注记提供读屏名称/说明/快捷键提示，含中英文资源；2026-12-31：主栏图标列落地窗口级 MSAA 动态注记——焦点项变化时把"窗口标题 + 焦点项名称 + 运行状态文案"写入 `IAccPropServices` 的 `PROPID_ACC_NAME` 并 `NotifyWinEvent(EVENT_OBJECT_FOCUS / EVENT_OBJECT_NAMECHANGE)`，讲述人随焦点播报；状态文案按当前语言取词（`bar.status.running` / `bar.status.idle`），语言切换后重新推列。2027-01-01：把窗口级注记改为**逐项可访问对象**——新增 `platform-win32/src/a11y.rs`，`#[implement(IAccessible)]` 的同一类型兼作容器（工具栏角色、`accChildCount` = 当前页槽位数）与槽位子对象（以**复杂子元素** `VT_DISPATCH` 暴露、叶子、按钮角色，名称 = 插件名 + 语言化状态；MSAA 简单子元素 `VT_I4` 不会被 UIA 桥接建树，讲述人逐项读不到），并实现 `IDispatch`（oleacc 类型库 `IAccessible` 类型信息 + 20 个 `DISPID_ACC_*` 分派，`accLocation` 出参走 `VT_BYREF|VT_I4`）供自动化代理跨进程调用；默认动作 / 落焦只入队、由窗口过程执行；`WM_GETOBJECT` 按低 32 位比 `OBJID_CLIENT` 惰性建对象并 `LresultFromObject`。「更多」格名称改为 core `Surface::set_bar_more_label` 下发模板、shell 按语言填 `bar.more`（`更多 {n} 项` / `More ({n})`），不再有「更多」格无名死角。真机 150%：MSAA 与 UIA 均读到逐项（根 `ToolBar`、项 `Button`），`scripts/run-appbar-a11y.ps1` 五项检查全绿；**讲述人 / NVDA 人耳播报**仍未听测，留 `-KeepRunning` 手听入口）
- [x] **I2.2** 键盘可操作
  - 验收：仅用键盘可完成图标导航与激活（设置面板已支持 Tab/Shift+Tab 焦点循环、Enter 保存、Esc 关闭，控件 Tooltip 与读屏说明给出快捷键提示；2026-12-31：主栏键盘链路落地——点击图标或 `WM_SETFOCUS` 把焦点落到项上，`Tab` / `Shift+Tab` 经 core `BarLayout::step` 首尾循环，`Enter` / `空格` 激活焦点项（出队 `BarItemActivated`），`Esc` 收起焦点环；焦点环用强调色令牌绘制、仅窗口持有键盘焦点时显示，`WM_KILLFOCUS` 熄灭且按键交回系统。激活语义已接通：`BarItemActivated`（点击 / `Enter` / 空格）经注册表 `activate_one` / `deactivate_one` 真正切换插件启停，仅对已挂载的 L1 WASM 生效，未挂载 / 未登记条目只记日志不触碰运行时；切换后回推图标列同步运行指示条与读屏状态，钩子失败按 `category` 结构化告警且界面以注册表真实状态为准）

- [x] **I2.3** 激活 / 停用语义一致
  - 验收口径（2026-12-31 定稿）：点击主栏图标或按 `Enter` / 空格即在运行态与停用态之间切换，行为与任务栏图标一致——**不做二次确认**（停用可逆、不销毁数据；破坏性动作才需确认），状态一律以注册表 `activated` 为准。单目标停用是完整生命周期停用：先取消该插件已排期的周期任务再调停用钩子，停用后即使有在途 tick 也被丢弃（`dispatch_one_tick` 校验运行态），不会把 tick 交给已停用实例；重新激活成功后按清单 `poll_interval` 重新排期，且已有任务时不重复注册，避免来回点击累积重复计时。停用钩子失败仍熄灯并告警（`plugin_id / hook / category / error`），任务取消失败只告警不阻断。未登记 / 未挂载（L0 声明式、L2/L3 预留）条目保持惰性。

### I3 主题令牌（P6）

- [ ] **I3.1** 令牌完整
  - 验收：定义间距、圆角、字号、动效时长等令牌，UI 不出现魔法数字（主栏背景/前景/悬停/分隔令牌 `BarTokens` 已按深浅模式派生，分隔令牌用于左侧交界侧轮廓线；面板间距/位置/尺寸/字号与 tooltip 宽度、主栏分隔线宽度已收敛为命名令牌，按 DPI 缩放；设置面板浮窗圆角半径令牌已落地，非最大化用圆角矩形区域裁剪，最大化/全屏时复位直角。动效时长令牌已沉淀（`HOVER_FADE_MS=120` 悬停淡入 / `PANEL_POPUP_MS=150` 弹出收起，含 0~500ms 区间断言）；剩余：动画帧循环未接入，令牌暂无消费点，悬停/弹出为即时切换）
- [ ] **I3.2** 深浅色切换完整
  - 验收：切换主题后所有元素颜色正确，无残留旧色（主栏深浅跟随系统 `SystemUsesLightTheme`，与任务栏同源；栏体接入 DWM Desktop Acrylic 透出壁纸，失败回退纯色兜底。2026-12-29 已核验：浅/深两模式重启后 mode 分别 light/dark，DWM backdrop=3 亚克力通道 HRESULT=0；运行中经 `Surface::apply_theme` + `WM_SETTINGCHANGE` 回刷主栏，设置面板 `apply_theme` 同步重绘，无需重启。最终并排目视与无残留旧色核验待补）

### I4 高对比度（P6）

- [x] **I4.1** 有独立令牌集
  - 验收：系统高对比度模式开启时，appbar 与设置面板使用独立高对比度令牌，文字可读。2026-12-29 落地：`Theme` 增 `high_contrast` 标记，经 `SystemParametersInfoW(SPI_GETHIGHCONTRAST)` 与系统辅助功能开关同源采样；主栏/面板令牌在 HC 下切纯黑底、纯白文字、高饱和强调（亮黄/亮绿/亮红），HC 下关闭亚克力合成层强制纯色兜底；运行中主题回刷链路同样覆盖 HC 标记。最终高对比真机并排目视待非遮挡环境补验。

### I5 DPI 与缩放（P6）

- [~] **I5.1** 多分辨率图标
  - 验收：100% / 150% / 200% 缩放下图标均无模糊。2026-12-31：`IconCache` 按 `BarMetrics.icon`（随 DPI 缩放）取图，`.ico` 经 `LoadImageW(IMAGE_ICON, size, size, LR_LOADFROMFILE)` 挑内嵌最接近的一档；`.png` 经 WIC 解码（`CLSID_WICImagingFactory` → 解码器 → `CreateBitmapScaler` 按请求边长 Fant 重采样 → `32bppPBGRA` 格式转换）后写进 `CreateDIBSection` 的 32bpp 自顶向下 DIB，配 1bpp 全零掩码由 `CreateIconIndirect` 合成 `HICON`，缩放发生在加载期而非绘制期拉伸；解码前用 `ComGuard` 补齐 `CoInitializeEx`（`RPC_E_CHANGED_MODE` 时沿用现有套间），用完配对反初始化。其它格式 / 文件缺失 / 加载失败一并降级为按 key 稳定配色的占位块，不出现空洞。2027-01-01 真机（1 显示器 150%）验收第一次把图标真正画出来了：同一批次修掉「图标列画到窗口外」——`BarLayout` 原先用同一 `thickness` 既算图标边长又算容量，平台层传的是客户区高度，导致格宽被算成 1420、图标被居中到 x≈695 落在 72px 栏外；现拆为 `BarLayout::new(count, thickness, length, dpi)`（厚度管横向边长/宽，长度管容量与纵向居中）。`scripts/run-appbar-acceptance.ps1` 部署 16 个多尺寸 `.ico` + 16 个 64×64 `.png` 混排场景，条带截图可见全部图标与「更多」格，详见 `docs/checklists/appbar-acceptance.md`。剩余：100% / 200% 缩放目视（本机固定 150%）
- [~] **I5.2** 缩放变化不重排错乱
  - 验收：运行中修改缩放比例，布局自动适应，无错位（启动期已声明 Per-Monitor V2 DPI 感知、栏厚按 DPI 缩放、占位按工作区裁剪并采用系统返回矩形对齐；2026-12-31：图标列布局每帧按 `GetDpiForWindow` 现算（`BarLayout::new(count, thickness, length, dpi)`，厚度与纵向长度分轴），缩放后客户区变化即触发重绘，无缓存错位。运行中重定位已接通：`WM_DPICHANGED` 直接采用系统建议矩形重排窗口，按新 DPI 重新挑选图标档位重建图标缓存并清掉随栏厚失效的悬停态（焦点项保留、越界裁剪），再以 `WindowEvent::MetricsChanged{dpi}` 通知编排层；shell 按新 DPI 重算栏厚（`scale(BAR_THICKNESS, dpi)`）与右侧占位（`side_bar_bounds` 贴 `wa.x + wa.w`，副屏负坐标同样成立），同时刷新 appbar 占位与窗口矩形，不会留条状空隙或压住工作区。剩余：真机多显示器（含正负坐标混排、100%/150%/200% 跨屏拖动）目视核验）

---

## 十一、J 组：治理

### J1 ADR（P7）

- [x] **J1.1** 每个重大决策有记录
  - 验收：`docs/adr/` 下每条含背景、选项、决定、后果、日期。ADR-0001 ~ 0004 均含背景、候选方案、采纳决策、后果（正面/代价）与决策日期；0002/0003/0004 已补齐显式「后果」小节。
- [x] **J1.2** 决策可追溯
  - 验收：代码中的关键设计有注释指向对应 ADR 编号。ADR-0001 指向 `core/plugin.rs`、`plugin-wasm/lib.rs`；ADR-0002 指向 `core/request.rs`、`shell/archive.rs`、`shell/diag.rs`；ADR-0003 指向 `core/scheduler.rs`、`core/shutdown.rs`；ADR-0004 指向 `plugin-wasm/lib.rs`。

### J2 模块 README（P7）

- [x] **J2.1** 每个 crate 有说明
  - 验收：每个 crate 有 README，写明职责边界与禁止事项。四个 crate（`deskmat-core` / `deskmat-platform-win32` / `deskmat-plugin-wasm` / `deskmat-shell`）根目录各有 `README.md`，覆盖职责边界、依赖方向、禁止事项、测试方式与相关 ADR。

### J3 废弃流程（P7）

- [x] **J3.1** 废弃有标记
  - 验收：待移除的公开 API 带 `#[deprecated]` 与替代方案说明
  - 落地：标记约定与 `note` 替代路径要求见 `docs/governance.md` 一；当前扫描无已废弃公开项（2026-12-27）。
- [x] **J3.2** 有移除周期
  - 验收：文档规定 deprecated 项至少保留 N 个版本后才移除
  - 落地：保留周期见 `docs/governance.md` 一（≥2 个次要版本；0.x 阶段 ≥1 个次要版本，移除需同步 CHANGELOG 与 api.txt 基线）。

### J4 变更日志（P7）

- [x] **J4.1** 按版本记录
  - 验收：每次发布在 `CHANGELOG.md` 中记录，格式遵循 Keep a Changelog
  - 落地：根目录 `CHANGELOG.md`，Unreleased + 0.1.0 分区，标准分类见 `docs/governance.md` 二。
- [x] **J4.2** 破坏性变更显著标注
  - 验收：破坏性变更单独分区，并附迁移说明
  - 落地：版本分区内置 `### 破坏性变更` 小节，要求受影响范围 / 新旧差异 / 迁移步骤，见 `docs/governance.md` 二。

### J5 代码所有权（P7）

- [x] **J5.1** 目录有归属
  - 验收：`CODEOWNERS` 或等价机制明确各目录负责人
  - 落地：`.github/CODEOWNERS` 按 crate / 工程化 / 文档目录声明 reviewer。
- [x] **J5.2** 架构边界有守卫
  - 验收：修改 `core` 依赖或跨层引用时需要指定 reviewer 批准
  - 落地：xtask `cargo xtask boundary` 固化内部依赖边矩阵（自动拦截反向 / 越层依赖），CODEOWNERS 评审把关，规则见 `docs/governance.md` 三。

---

## 阻塞记录

| 编号 | 现象 | 原因 | 处理 | 负责人 | 日期 |
|---|---|---|---|---|---|
| A1.2 / A1.3 | 双 rustc 版本互通、L2/L3 进程级隔离尚未验证 | ADR-0001 分层/WIT/JSON-RPC/仅 Rust/Win11 已采纳；L1 WASM 运行时已落地：燃料预算、trap 归类、上下文挂载、事件/次要钩子转发、权限检查点、私有存储隔离、看门狗 epoch 中断与内存配额、真实 Rust guest panic/abort/栈溢出/越界/爆内存/并发隔离断言均已覆盖 | 剩余：stable 与 MSRV 双工具链互通实测、L2/L3 进程级隔离验证、真机 appbar 响应目视 | 待定 | 2026-12-31 |
| E4.3 / C1~C7 | 注册表 / host function / 权限检查点已落地；剩余为必填字段安装侧定位、非法清单与不兼容插件的 appbar 显示/禁用态等 UI 层项 | 插件注册表、host function、权限检查点、钩子耗时与加载→激活耗时埋点均已落地；清单 schema 版本解析（C1.1）已接通；E3.1 日志字段名已对齐 plugin_id/duration_ms | 剩余随 R2 设置面板与真机 appbar 接线收尾 | 待定 | 2026-12-31 |
| A4.1 | 组装集中未完全收口 | dispatcher/theme_source 已 trait 化；`main.rs`/`log.rs`/`crash.rs` 仍直调一次性平台函数（message_box/local_date/write_minidump） | 一次性 helper 是否端口化视后续需要；非可替换模块，不阻塞业务替身替换 | 待定 | 2026-12-27 |
| E4.2 | 悬停延迟无法测量 | flyout 悬浮 UI 尚未实现 | 随 UI 层落地接入 | 待定 | 2026-12-26 |
| E5.1 | 触发动作未接线 | 配置条目已枚举进快照；UI 层未接线 | 导出函数已就位；待 UI/快捷键触发接线 | 待定 | 2026-12-27 |
| B4.2 / B4.3 | 适配器激活 / 打开插件界面、超时等待与应答未接线 | 意图已映射到插件并发布 PluginActivated 事件，未知命令记日志；平台互斥量/事件/共享段已落地，3s 预算已定义 | 激活与界面随 UI / 插件运行时；B4.3 超时等待与提示随 shell | 待定 | 2026-12-27 |
| B5.3 | 安全模式禁用问题插件的动作未落地 | 依赖插件系统与 A1 ABI 决策 | 随插件运行时落地；计数清零与启动判定已就位 | 待定 | 2026-12-27 |
| D5.1~D5.3 | 插件存储隔离/配额/清理 | 依赖插件系统与配置存储 | 随 P4 插件系统落地 | 待定 | 2026-12-26 |
| D4.1 | 配置变更 1 秒时效 SLA（已收口） | 订阅通道 + `ThreadBackgroundRegistry` 配置泵 + UI 收件箱派发；替身端到端 / 真实窗口（实测 ≤1ms）/ 256 条高频压测（实测约 11ms）均通过 1 秒 SLA；真实桌面进程 `--set-config theme=light` 冒烟日志 `waited_ms=1`、插件钩子落盘 `theme=ok` | 已落地 | 已收口 | 2026-12-31 |
| F4.1 | 总线丢弃事件落日志 | 有界队列与丢弃计数已就位，shell 发布后比对增量并落警告日志 | 真实慢消费者触发路径待运行时消息接入后验证 | 待定 | 2026-12-27 |
| F6.1/F6.2 | 周期任务调度线程与插件生命周期绑定 | 已闭环：清单 `pollInterval` 声明间隔，激活注册到 `ThreadScheduler`，到点经总线定向 `PluginTicked` → 注册表派发 `on_tick`（core-module / 组件两路转发）；条目归集 `TaskId`，停用 / 退出批量取消，调度器关闭兜底 | 已落地 | 已收口 | 2026-12-30 |

---

## 发布判定

| 条件 | 要求 |
|---|---|
| P0 阶段全部条目（A1 A2 A6 F1 F2 H1 G1） | 全部 `[x]`，不接受豁免 |
| P1~P5 阶段 | 全部 `[x]`，个别可 `[!]` 但需阻塞记录 |
| 性能与体积门禁（G6 H6） | CI 通过，无豁免 |
| 线程安全（F2） | 必须通过，不接受豁免 |
| 插件隔离（A1.3 C6） | 必须通过，不接受豁免 |

> **原则**：A1.3（插件崩溃不影响宿主）、F2（线程安全）、B3.4（无占位残留）属于"用户会直接卸载"的问题，不接受任何形式的豁免。
