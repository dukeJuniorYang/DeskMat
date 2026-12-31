# DeskMat 剩余项台账（复核快照 2026-12-29）

> 来源：`docs/checklists/framework-checklist.md` 全量复核，对照源码、`xtask gate` 与流水线现状核对。
> 状态图例：`[x]` 已收口 · `[~]` 进行中（core 决策/接缝就位或部分 shell 接线，待后续接线）· `[ ]` 未开工 · `[!]` 阻塞。
>
> ⚠️ **历史快照（2026-12-27/29）**：本台账的条目状态、单测/API 计数与第五节阻塞归类均为当时快照，已被后续收口推进覆盖（部分条目已闭环或状态翻转）。现行待办、计数与阻塞面一律以 `roadmap-2026-12-29.md` §4/§6 与 `framework-checklist.md` 为准；本文件仅保留作历史追溯，不作为当前验收依据。

## 一、总览

| 指标 | 数值 / 现状 |
|---|---|
| 清单条目总数 | 130 |
| 已收口 `[x]` | 64 |
| 进行中 `[~]` | 46 |
| 未开工 `[ ]` | 20 |
| 阻塞 `[!]` | 0 |
| 本地门禁 | `cargo xtask gate` 全绿（fmt / clippy / test / doc / deny / API / 依赖 / 边界 / features） |
| 单测计数 | core 157 · platform lib 26 + 契约 3 · plugin-wasm 66 · shell 106（2026-12-31 gate 实测；本台账为 2026-12-27 快照，最新计数以 roadmap §2 为准） |
| API 基线 | `api.txt` 1117 个符号，与基线一致 |
| 依赖上限 | core 1 / platform 2 / plugin-wasm 2 / shell 4（上限 6） |
| 流水线 | Gitee Linux runner 跑 `gate-core`；Windows 自托管 agent（`deskmat-windows`）已注册在线，`windows-full-build` 阶段已启用，待首次实跑；GitHub Actions 兜底 workflow 已对齐本地全量 gate（含 boundary）并接入远端，`windows-latest` 实跑通过 |

> 说明：`[~]` 不等于卡住——多数是 **core 纯决策 / 端口 / 替身已落地**，只差运行时、UI 或 CI 接线；真正被阻塞的条目按第五节归类。

## 二、已收口（`[x]`，63 项）

### A 组 · 架构边界
- **A1.1** 插件边界形态已定（ADR-0001 混合分层 L0~L3，另两方否决理由记录）
- **A1.4** 插件接口独立版本号（core `PLUGIN_API_VERSION`）
- **A1.5** 决策代码化（无 dll 动态加载，注释指向 ADR-0001）
- **A2.1** 公开类型 `#[non_exhaustive]`
- **A2.2** 内部实现不可见（内部辅助类型私有 / `#[doc(hidden)]`）
- **A2.4** 文档完整（`missing_docs = "deny"`）
- **A6.1** core 依赖白名单（仅 `thiserror`）
- **A6.2** CI 强制依赖白名单（`xtask deps`）
- **A3.1** 事件目录定义（`docs/events.md`）
- **A3.2** 事件负载类型化（无裸字符串，`CustomEvent.body` 为唯一信封）
- **A3.3** 请求-响应规范（`Request/Response/RequestId/RequestCode`，超时与错误码映射）
- **A4.2** 可替换实现（全部端口有 `Fake*` 替身）
- **A5.1** 可选模块 feature（tray / auto-update / telemetry，no-default 可编译）
- **A5.2** feature 组合 CI 覆盖（`xtask features`）

### B 组 · 生命周期
- **B1.1** 状态枚举类型化（`AppState`）
- **B1.2** 非法转换拒绝（`StateMachine::transition` 校验 + 测试）
- **B2.1** 启动步骤显式声明（`StartupStep` 有序列表）
- **B2.2** 单步失败有后果（`StartupOutcome` + 逆序回滚 + 测试）
- **B3.2** 关闭顺序可预期（`ShutdownController` 逆序 + 测试）
- **B3.3** 关闭幂等（二次 no-op + 测试）
- **B5.1** 崩溃可记录（panic 钩子写 `record-<毫秒>.json`）
- **B5.2** 连续崩溃进安全模式（计数持久化 + 阈值提示 + 正常会话清零）

### C 组 · 插件系统（已收口部分）
- **C1.3** 兼容性检查（`engines.deskmat` 不兼容计入 `LoadFailure`，错误串携宿主/要求版本 + 回归测试）
- **C7.1** 兼容规则文档化（`docs/plugin-spec.md` 矩阵）

### D 组 · 配置与持久化
- **D1.1** 配置存储接口（`ConfigStore` get/set/subscribe + `ConfigChange`）
- **D1.2** 实现可替换（`FakeConfigStore` + shell `FileConfigStore`，`Box<dyn ConfigStore>` 注入）
- **D2.1** 配置项元信息（`ConfigSchemaEntry` + `ConfigType`/`ValueRange`）
- **D2.2** 非法值拒绝（`ValidatingConfigStore` 先校验后落库 + 合法/非法用例）
- **D3.2** 迁移链可执行（`ConfigMigration`/`MigrationChain` + v0 legacy/高版本不降级 + shell 接线）
- **D4.2** 变更可定位（`ConfigChange` 携带 key/old/new + 契约测试）
- **D6.2** 原文件保留（损坏文件 rename `.bak` + 往返单测）

### E 组 · 可观测性
- **E1.1** 统一日志门面（tracing，仅入口 `eprintln!` 例外）
- **E1.2** 模块标识（JSONL 携 `target`，`DESKMAT_LOG` 前缀过滤）
- **E1.3** 级别可配置（环境变量级别，默认 Info）
- **E2.1** 日志落盘（按天轮转，`%LOCALAPPDATA%\DeskMat\logs\`）
- **E2.2** 总量上限（`RetentionPolicy::evict_list` 淘汰 + 删除 IO）
- **E3.2** 可查询（JSONL 字段收纳于 `fields` 节点，可按名检索）

### F 组 · 并发与线程
- **F1.1** UI 线程规则文档化（`docs/threading.md`）
- **F1.2** 违规可检测（Debug 断言 / 告警）
- **F2.1** 移除裸 `unsafe impl Send`
- **F2.2** 跨线程唯一入口（`run_on_ui_thread` 类投递接口）
- **F2.3** 类型系统阻止误用（非 `Send` 编译期拦截）
- **F3.1** 异步运行时选型（ADR-0003：std 线程 + channel，不引 tokio）
- **F4.2** 慢消费者不拖垮宿主（有界队列封顶 + 测试）
- **F5.1** 顺序保证定义（同订阅者 FIFO、跨订阅者独立）
- **F5.2** 顺序测试覆盖（多事件 FIFO + 双订阅者独立副本）

### G 组 · 测试
- **G1.1** 每个 trait 有内存实现（16 个 `Fake*`，含 `FakeConfigMigration`）
- **G1.2** 可脱离 Win32 运行（`cargo test -p deskmat-core` 无平台依赖）
- **G2.2** 边界用例覆盖（Rect 面积零边长/极值落 i64/负值算术、Edge 全枚举、Theme 与 ThemeMode 比较）

### H 组 · 工程
- **H1.1** 缺文档即编译失败（`missing_docs = "deny"`）
- **H1.2** `cargo doc` 无警告
- **H2.1** API 基线文件（`api.txt`，`xtask api` 生成/比对）
- **H3.2** 无散落脚本（依赖/API/特性门禁逻辑迁入 `xtask/src/checks/`，`scripts/` 已移除）
- **H5.1** 依赖数量上限（每 crate 上限 6，`xtask deps`）
- **H5.2** 许可证白名单（`cargo deny` bans/licenses/sources 绿）

### J 组 · 治理
- **J1.1** 重大决策有记录（ADR-0001~0005 五要素齐全）
- **J1.2** 决策可追溯（代码注释指向 ADR 编号）
- **J2.1** 每个 crate 有 README（四 crate 职责边界 / 禁止事项 / 测试方式）
- **J3.1** 废弃标记约定（`#[deprecated]` + note 替代路径；当前无已废弃项）
- **J3.2** 移除周期（≥2 个次要版本，0.x 阶段 ≥1 个次要版本）
- **J4.1** 按版本记录（`CHANGELOG.md`，Keep a Changelog 分区）
- **J4.2** 破坏性变更标注（独立小节 + 迁移说明）
- **J5.1** 目录归属（CODEOWNERS）
- **J5.2** 架构边界守卫（`xtask boundary` 固化依赖边矩阵）

## 三、进行中（`[~]`，46 项）：core 就位、待接线

> 下列条目决策模型 / 端口 / 替身已在 core 落地，或 shell 已部分接线；缺口集中在运行时、UI、CI 三类接线。

### 3.1 core 决策 / 端口就位，待运行时或 shell 接线
| 条目 | 已落地 | 剩余缺口 |
|---|---|---|
| A1.2 双版本互通 | ABI 定为 WIT/JSON-RPC，避开 Rust 稳定 ABI；口径已定：stable 与 MSRV 1.98 分编宿主/guest，按 WIT 契约版本校验，不比对 Rust 内部 ABI | 双工具链编译宿主/guest 加载激活实测待 R1/R3 环境；本轮无代码改动、无版本断言进门禁 |
| A1.3 崩溃隔离 | 隔离策略已定（L1 WASM trap 捕获、L2/L3 进程级隔离） | 故障注入（panic/abort/死循环/爆内存）验证待运行时 |
| B1.3 状态可查询 | `StateMachine::state()`；诊断快照 `DiagnosticSnapshot.app_state` 已纳入状态字段并随脱敏副本透传，JSON 落盘 `app_state` | 快照导出触发动作随 R2 UI 接入 |
| B2.3 启动耗时可见 | `StepRecord.elapsed` 记录每步耗时 | 接入日志门面输出每步耗时 |
| B3.1 关闭有超时 | `SHUTDOWN_ACTION_TIMEOUT` 2s 预算 | 看门狗与强制中断随 F3 / shell 接线 |
| B4.1 第二实例单实例 | 命名互斥量 + 早期抢锁 + 守卫随 App 持有 | 双开 10 次手工进程数验证 |
| B4.2 参数可转发 | 事件 + 共享段通道、意图映射、发布 `PluginActivated` | 适配器激活 / 界面打开随 UI + 运行时 |
| B4.3 转发有超时 | `FORWARD_TIMEOUT` 3s 预算 + `decide` 决策 | 应答握手通道、等待计时、无响应提示 |
| B5.3 安全模式恢复 | `mark_normal_run` 清零计数；启动判定就位 | 禁用问题插件动作属 C/D 层，阻塞 A1 / 运行时 |
| C1.1 清单 schema 版本 | `manifest_version` + `MANIFEST_SCHEMA_VERSION`，拒绝未知版本 | shell 原始 JSON DTO 解析补全 |
| C1.2 必填字段校验 | `validate` 汇总缺失字段逐项列出 | shell 缺字段解析补全 |
| C2.1 权限集中检查点 | `PermissionAuthorizer::authorize` 唯一端口；shell `HostPluginContext` 四个对外能力转发点（notify/badge/progress/preview.actions）均经 `allowed` 判定，无私自绕过路径 | 授权入口编排方法随 R2 UI 弹窗接入 |
| C2.2 未授权拒绝 | 未声明 / 未授予判定 `PermissionDecision::Denied`；跨边界按 ADR-0007 best-effort 空操作，不回 guest 错误，插件不崩溃；组件路径真实 Rust guest 在拒绝模式复测：通知 / 徽标不落地、不 trap，私有存储豁免能力门仍可往返 | 授权弹窗 / 撤销联动随 R2 UI |
| C2.3 拒绝不重复弹窗 | `PermissionState::Denied` 粘性，`deny` 后直接拒绝、不再询问 | 弹窗触发随 UI 接入 |
| C2.4 权限可撤销 | `revoke` 立即清除状态、回到 Unknown；上下文转发器 `revoke` 委托就位 | 撤销后即时生效联动随 UI / 运行时 |
| C3.1 钩子齐全 | `Plugin` trait 含 activate/deactivate/on_suspend/on_resume/on_config_changed/on_theme_changed；注册表已提供次要钩子批量派发与 `ThemeChanged` 事件联动；App 状态机启动进入 Running、监听 `WM_POWERBROADCAST` 在挂起/恢复转换时触发 `on_suspend`/`on_resume`；WASM 侧已转发 `on_suspend` / `on_resume` / `on_config_changed` / `on_theme_changed` 到 guest 可选导出（缺导出空操作、陷阱归 `Error::Plugin`、配置变更带 presence 位编码），WAT 与生产适配器端到端单测覆盖 | — |
| C3.2 钩子有超时 | `HOOK_TIMEOUT` 5s 常量；单次钩子燃料预算（步数闸）每调用重置，epoch 外部中断通路已开（`set_epoch_deadline`/`epoch_deadline_trap`/`interrupt_all`），`RuntimeLimits.hook_timeout` 墙钟预算端口对齐常量；派发计时起点覆盖全钩子，超时对照补 `timed_out` 观测标记，超时归 `Timeout` | 按墙钟预算主动触发看门狗中断随 F3 调度模型接线；当前强制打断由燃料耗尽 / epoch 中断收敛 |
| C3.3 钩子失败可观测 | `HookFailure` 承载 id/钩子名/错误与 `HookFailureCategory` 类别（Timeout/Plugin/InvalidState/PermissionDenied/InvalidArgument/Other，由 core `Error` 归类）；激活/停用/事件/次要钩子批量派发均归集失败并在 App 泵落告警，日志携 `plugin_id`/`hook`/`category`/`error`/`elapsed_ms` | 钩子超时中断计时随运行时挂载（C3.2） |
| C6.1 单插件失败不阻塞 | 扫描器单目录失败入 `LoadReport::failed`，不中断批次 | 真实加载后 appbar 显示待 UI |
| C6.2 失败可定位 | `LoadFailure` 携来源/id/原因 | 同上 |
| C7.2 不兼容降级 | 兼容规则与拒绝状态模型就位 | 图标禁用态并说明原因随 UI 落地 |
| D3.1 配置带版本号 | `VersionedConfig.version` + 文件信封 `configVersion` | 后续 v2 版本演进 |
| D3.3 迁移失败可回退 | 工作副本迁移、失败不改原值；shell 回退空默认、不覆写原文件 | 损坏 JSON `.bak` 由 D6.2 兜底 |
| D4.1 变更可订阅（1s SLA） | `ConfigStore::subscribe` + 同步推送；`spawn_config_pump` 登记到 `ThreadBackgroundRegistry`，10ms 轮询订阅写入 `ConfigInbox` 后经 `UiDispatcher::post` 唤醒消息循环，UI 线程排空派发 `on_config_changed`；App Drop 统一 `shutdown(BACKGROUND_COLLECT_BUDGET)` 取消 + 超时回收；shell 单测覆盖替身端到端 1 秒 SLA、真实 Win32 窗口延迟观测（实测 ≤1ms）与 256 条高频变更按序 1 秒 SLA 压测（实测约 11ms）；单实例 `--set-config key=value` 手动写入通路已在真实 `deskmat.exe` 进程冒烟（`theme=light`，日志 `waited_ms=1`、`plugins=1`，插件钩子落盘 `theme=ok`）；R2 最小原生设置面板（右键打开、按 schema 生成控件）保存复用同一写入/泵/派发链路，真实进程冒烟三项配置落盘且插件存储落盘 `ok` | — |
| D5.1 物理隔离 | 命名空间 + `FilePluginStorage` 目录隔离；API 级互不可见 + 文件系统级落位断言（clock 文件只落 `clock` 目录、跨目录无该文件） | 运行时双实例存储目录隔离端到端随插件装配链路复测 |
| D5.2 有配额 | `check_storage_quota` 50MiB + shell 写入前统计拒绝超额 | 面板级提示待 UI |
| D5.3 卸载清理 | `cleanup_plugin_dirs` 删 `data\<id>`/`cache\<id>`，缺目录容忍 | 卸载触发动作 / 安装源目录删除待卸载流程 |
| D6.1 损坏不崩溃 | `load_with_recovery` 回退 + 原生 `message_box` 提示 | 设置面板级 UI 集成待界面层 |
| E3.1 关键字段结构化 | `LogField` 类型化；冷启动日志携 `duration_ms` | `plugin_id` 待插件运行时挂载 |
| E4.1 冷启动可测 | 入口计时 + 界面可见后 `duration_ms` | 接入 CI 基线后固化 |
| E5.1 一键导出 | 快照模型 + 系统信息/日志/插件概要/配置汇总 + STORE-only ZIP 往返单测 | UI / 快捷键触发动作接线 |
| E5.2 脱敏 | 敏感键 + Bearer/关键词 + 字面量脱敏，仅消费脱敏副本 | 触发导出后复核完整链路 |
| E6.1 生成 minidump | dbghelp 写 `crash-<时间戳>.dmp` + panic 钩子 | SEH VEH 接入与单次去重待运行时 |
| F3.2 与消息循环共存 | core 后台任务登记契约 + 线程归属规则；shell `ThreadBackgroundRegistry` 真实线程派生；配置订阅泵经注册表运行并通过 `UiDispatcher` 唤醒，真实 Win32 窗口延迟观测通过 | — |
| F3.3 关闭清理异步任务 | `CancellationToken` + 回收报告 + `ThreadBackgroundRegistry` 统一 `cancel_all` + `collect(budget)` 超时标记 Abandoned；App Drop 统一 `shutdown(BACKGROUND_COLLECT_BUDGET)`；单测覆盖响应取消、超时放弃、自然完成与幂等回收 | — |
| F4.1 队列上限与丢弃日志 | 1024 上限 + 丢弃最旧 + `dropped_count` 增量警告日志 | 真实慢消费者触发路径待运行时消息 |
| F6.1 可注册周期任务 | `Scheduler` 端口 + `FakeScheduler` | 后台调度线程 + 插件注册接线 |
| F6.2 任务可取消 | `cancel` 端口 + 幂等语义 | 任务与插件生命周期绑定待插件系统 |
| G3.1 契约测试覆盖 | 16 个 trait 契约函数 + 替身全跑通 | 平台真实实现仅 Surface/AppBarHost/ThemeSource 三套接入，其余随平台/UI/shell |

### 3.2 工程化 / CI 部分就位，待流水线实跑
| 条目 | 已落地 | 剩余缺口 |
|---|---|---|
| A2.3 API 基线比对 | `api.txt` 基线 + `xtask api` 本地比对 | CI 自动比对待流水线实跑确认（H2.2） |
| H2.2 CI 比对 | `xtask api` 已纳入 `ci.yml` | 待流水线实跑 |
| H3.1 xtask 统一入口 | `gate`/`gate-core`/`api`/`deps`/`boundary`/`features` 就位，子进程环境剥离 | `dist`/`installer`/`sign` 为预留占位，待打包阶段 |
| H4.1 必要步骤齐全 | 步骤定义齐备（fixtures/fmt/clippy/test/doc/deny/deps/boundary/api/features）；Gitee Linux 跑 `gate-core`，Windows 阶段挂自托管 agent `deskmat-windows`；GitHub 兜底 workflow 已同序对齐并实跑通过 | Gitee 待首次流水线实跑确认 Windows 全量步骤在自托管主机执行；GitHub 兜底已由 `windows-latest` 实跑通过 |
| H4.2 失败即阻断 | 各步骤非零退出码返回 | 待流水线实跑确认 |
| E6.2 可符号化 | dump 类型 `MiniDumpWithDataSegs` 含栈与数据段 | PDB 随发布包分发 + 符号化流程待发布流水线 |

### 3.3 低优先、可推迟
| 条目 | 现状 | 处置 |
|---|---|---|
| A4.1 组装集中 | dispatcher/theme_source 已 trait 化；`main.rs`/`log.rs`/`crash.rs` 仍直调一次性平台函数（message_box/local_date/write_minidump） | 一次性 helper 非可替换模块，是否端口化视后续需要；不阻塞业务替身替换 |

## 四、未开工（`[ ]`，21 项）

### 4.1 测试 / 性能 / 体积工程化
| 条目 | 验收目标 | 归属 |
|---|---|---|
| G2.1 覆盖率达标 | core 行覆盖 ≥80% + CI 覆盖率报告 | 工程化；阈值 ≥80% 已固化 xtask 常量，llvm-cov 采集待 R3 |
| G3.2 新实现自动继承 | 平台实现即自动跑契约的注册机制 | 工程化 |
| G5.1 真实启动验证 | appbar 注册/显示/注销全流程集成测试，断言边缘占位释放 | 端到端 / UI |
| G5.2 失败路径覆盖 | 注册失败（同边缘已有 appbar）明确错误、无残留 | 端到端 |
| G6.1 冷启动基线 | CI 冷启动 P90 超基线（如 500ms）即失败 | 性能工程化；≤500ms 已固化常量，进程采样待 R3 |
| G6.2 空闲内存基线 | CI 空闲内存超基线即失败 | 性能工程化；≤80MiB 已固化常量，进程采样待 R3 |
| H6.1 体积基线 | CI 输出产物大小，超基线（+10%）警告/失败 | 工程化 / 发布；+10% 已固化常量，release 基线快照待发布阶段 |

### 4.2 UI 层
| 条目 | 验收目标 | 归属 |
|---|---|---|
| B3.4 强杀无残留 | 强杀后窗口铺满、无边缘占位残留 | 平台 / UI |
| D2.3 配置 UI 自动生成 | 最小原生设置面板已落地（右键打开、按 schema 生成枚举下拉 / Bool 复选框 / 文本框，保存走 schema 整批校验与配置泵派发；Tab/Shift+Tab 焦点循环、Enter 保存、Esc 关闭、保存后控件/状态回刷、主题令牌与 DPI/`WM_DPICHANGED` 重排已接入，真实进程冒烟通过）；文案资源化与 `i18n` 模块（zh-CN/en-US）、MSAA 读屏名称/说明/快捷键提示、Tooltip、成功/错误状态色已接入；面板运行中语言重注已落地；剩余：appbar 等完整无障碍 | UI |
| E4.2 悬停延迟可测 | 鼠标移入到 flyout 可见耗时 | flyout UI |
| I1.1 文案不硬编码 | 面向用户文案走资源文件（设置面板、schema 标签/枚举显示文案、状态提示、启动弹窗已统一走 `i18n` 资源；内部错误字符串与后续 UI 待迁移） | 国际化 / UI |
| I1.2 可切换语言 | 回退链已落地：配置 `locale` → `DESKMAT_LOCALE` 环境变量 → 系统区域 → zh-CN；schema 新增 `locale` 枚举（`auto`/`zh-CN`/`en-US`，默认 `auto`）；`locale` 变更后 `apply_locale` 重建 Messages 并重注面板标题/按钮/标签/下拉选项/Tooltip/读屏注记，保留选中值，无需重启 | 剩余：真机多语言并排目视；主栏非面板文案的运行中语言跟随（如有） |
| I2.1 读屏可识别 | 讲述人读出图标名称与状态（设置面板控件已通过 MSAA 动态注记暴露名称/说明/快捷键提示；appbar 图标待补） | 无障碍 / UI |
| I2.2 键盘可操作 | 仅键盘完成导航与激活（设置面板 Tab/Shift+Tab/Enter/Esc 与快捷键提示已完成；appbar 图标导航待补） | 无障碍 / UI |
| I3.1 主题令牌完整 | 主栏背景/前景/悬停/分隔令牌 `BarTokens` 已按深浅模式派生（对齐 Win11 任务栏配色），分隔令牌已用于左侧交界侧轮廓线；面板间距/位置/尺寸/字号、tooltip 宽度与主栏分隔线宽度已收敛为命名令牌并按 DPI 缩放；设置面板浮窗圆角半径令牌已落地，非最大化圆角、最大化/全屏直角；保存按钮 hover 背景令牌（浅 `#E5E5E5` / 深 `#2D2D2D` / HC `#1A1A1A`）与过渡时长令牌 `HOVER_FADE_MS` / `PANEL_POPUP_MS` 已沉淀；悬停跟踪按 Win32 官方规则在 `WM_MOUSEMOVE` 时机重注册 `TrackMouseEvent`（跟踪状态位避免高频移动反复重置计时），LEAVE 内立即重注册与 PostMessage 延迟重注册两类忙等做法已弃用；三态 hover 精确色值（浅 `#E5E5E5` / 深 `#2D2D2D` / HC `#1A1A1A`）已固化进单测断言，作为受限环境下替代像素目视比对的代码层证据。剩余：真机目视验证离开后再次进入的悬停刷新、悬停/弹出渐变帧动画；当前桌面 GCU 清单不含自编译 deskmat、规则禁止 shell 拉起程序，hover 背景像素与再次进入交互时序需在非遮挡人工环境完成 | UI |
| I3.2 深浅色切换完整 | 主栏深浅跟随系统 `SystemUsesLightTheme`（与任务栏同源）；配置 `theme` 偏好 `auto`/`light`/`dark` 已叠加系统采样：`auto` 跟随系统，手动 `light`/`dark` 仅覆盖 mode（accent 与高对比标记沿用系统），运行中系统主题变更仅在 `auto` 下回刷，配置 `theme` 变更后更新偏好并重刷主栏与面板。栏体接入 DWM Desktop Acrylic 透出壁纸、失败回退纯色兜底。2026-12-29 真机核验：切浅色/深色注册表后重启 appbar，日志 mode 分别为 light/dark；两模式 `DwmGetWindowAttribute(38)=3`（DWMSBT_TRANSIENTWINDOW）HRESULT=0，亚克力通道挂上；appbar 矩形 48×955 右侧定位正确。运行中主题切换通路已落地：`Surface::apply_theme` 端口 + shell 监听 `WM_SETTINGCHANGE`，比对快照后重算主栏令牌并重绘、派发 `ThemeChanged`，无需重启；设置面板 `apply_theme` 同步重算背景/文字/控件令牌并重建画刷重绘，与主栏同源。受限：宿主窗口全屏置顶遮挡，任务栏与竖条最终合成像素未并排目视对比，毛玻璃透壁纸与窄条边缘截断待非遮挡环境验收。剩余：无残留旧色核验、最终并排目视验收 | UI |
| I4.1 高对比度令牌集 | 已落地：`Theme.high_contrast` 经 `SPI_GETHIGHCONTRAST` 与系统同源采样；主栏/面板 HC 令牌为纯黑底、纯白文字、高饱和强调（亮黄/亮绿/亮红），HC 下关闭亚克力强制纯色兜底，运行中回刷链路覆盖 HC 标记。受限：高对比真机并排目视待非遮挡环境验收 | UI |
| I5.1 多分辨率图标 | 100%/150%/200% 无模糊 | UI |
| I5.2 缩放变化不错乱 | 运行中改缩放布局自适应（启动期已声明 Per-Monitor V2 DPI 感知、栏厚按 DPI 缩放、占位按工作区裁剪并采用 `ABM_SETPOS` 系统返回矩形对齐；剩余：主栏 `WM_DPICHANGED` 运行中重定位、多显示器负坐标） | UI |

### 4.3 插件运行时（未开工的运行时侧）
| 条目 | 验收目标 | 归属 |
|---|---|---|
| E4.3 插件激活可测 | 每个插件加载到激活完成耗时 | 插件运行时 |

## 五、阻塞面归类

### 阻塞面 R1：插件运行时（WASM/IPC 实例化与生命周期）
**缺口**：fixture 构建在 CI 流水线实跑（随 #39 Windows 自托管 agent 启用；本地 `cargo xtask fixtures` 统一构建入口已落地）、L0/L2/L3 分层适配器挂载（组件路径多插件并发崩溃隔离已落地；组件侧死循环超时、panic/abort 归 Plugin、最小内存超限加载拒绝、原生越界访问、无界递归栈溢出与循环分配 `memory.grow` 超限拒绝的爆内存 grow 归 Plugin 均已覆盖）。跨边界错误契约已定（ADR-0007）：L1 host 导入保持 best-effort、不定义 `result<_, E>` 与 WIT 错误枚举，完整错误码表与 core `Error` → WIT 变体映射推迟 L2/L3 跨进程 IPC。编解码容错探针已补齐：variant/enum/option/result 越界判别值在 canonical 层拒绝，string/list 长度越界以内存访问陷阱收敛，非法 UTF-8 拒绝；flags 未定义位按规范掩码忽略。手写 WAT 正常往返探针已移除，模块内 WAT 仅保留非法输入 / 越界判别值 / 陷阱探针；真实 Rust guest 正常往返由 `guest-bridge` fixture 承接。
**当前已有**：L1 wasmtime 引擎 / 模块 / 实例加载与 activate/deactivate 往返单测；燃料计量（`consume_fuel` + 单次调用预算，实例化前先注入预算）与陷阱归类（OutOfFuel/Interrupt→`Timeout`，其余 trap→`Plugin`），死循环/`unreachable` WAT 单测；Linker→Caller→Store 状态通路与计数宿主函数，实例间状态隔离单测；上下文挂载模型（ADR-0006，Store 持有 owned 转发器 + `attach_context` 接缝），`request_capability` / `notify` / `set_badge` / `set_progress` / `set_preview_actions` / `storage.set` / `storage.remove` / `storage.get` 经转发器转发，授予/拒绝/未装配 deny-by-default、通知与数值/按钮向量/存储写入删除读取到达录制上下文的 WAT 单测（出参走缓冲区 + 长度回写，覆盖命中/未命中/容量不足）；shell 装配层按插件 owned 上下文对齐：注册表条目装配 `HostPluginContext`（私有存储 + 权限检查点），挂载适配器时经 core `Plugin::attach_context` 接缝交付，含命名空间存储读写与 deny-by-default 注册表单测；core 类型化事件接缝 `Plugin::on_app_event(&AppEvent)`，注册表 `dispatch_event` 按广播 / 定向单目标派发并归集 `OnEvent` 钩子失败，含路由与失败不中断其余条目的单测；次要生命周期钩子（挂起 / 恢复 / 配置变更 / 主题切换）在 core `Plugin` trait 有默认空实现，注册表新增 `dispatch_suspend` / `dispatch_resume` / `dispatch_config_changed` / `dispatch_theme_changed` 批量派发并归集对应 `HookFailure`，`ThemeChanged` 事件在广播后联动触发 `on_theme_changed`；`FakePlugin` 记录四类钩子调用，批量派发 / 失败不中断 / 事件联动均有 shell 单测；App 持有总线订阅队列，在 UI 线程消息循环内设 `dispatch_pending_events` 泵调用点排空到注册表，失败落告警；App 生命周期状态机接线：`App` 持有 `StateMachine` 与 `ConfigInbox`，启动收尾由 Starting 转入 Running，消息循环处理 `WM_POWERBROADCAST` 在 Running→Suspended / Suspended→Running 合法转换时派发 `dispatch_suspend` / `dispatch_resume`（重复或非法转换不触发钩子），两类 `HookFailure` 均落告警，shell 单测覆盖状态转换/非法转换/配置排空/失败不中断；`ConfigStore::subscribe` 队列与变更推送保持同步；配置后台订阅泵与统一回收：`spawn_config_pump` 把订阅泵登记为 `ThreadBackgroundRegistry` 任务，按 10ms 轮询订阅写入共享 `ConfigInbox`，变更批次经 `UiDispatcher::post` 唤醒消息循环，UI 线程排空收件箱派发 `dispatch_config_changed`；`ThreadBackgroundRegistry` 在总预算内轮询 join，超时任务标记 `BackgroundOutcome::Abandoned` 并放弃等待；App Drop 统一 `shutdown(BACKGROUND_COLLECT_BUDGET)`；shell 单测覆盖订阅→收件箱→UI 唤醒投递、停止 join 时效、真实 Win32 窗口延迟观测（单次实测 ≤1ms）、256 条高频变更按序 1 秒 SLA 压测（实测约 11ms），以及注册表响应取消 / 超时放弃 / 自然完成 / 幂等回收；WASM 侧事件转发已落地：`AppEvent` 映射为骨架事件名 / 负载，写入固定槽位后调用 guest 可选导出 `on_event`（无负载 / 定向 / 自定义事件 WAT 单测，缺导出按空操作处理）；WASM 侧四类次要钩子转发已落地：`WasmPlugin` 缓存可选导出 `on_suspend()` / `on_resume()` / `on_config_changed(key_ptr, key_len, old_ptr, old_len, new_ptr, new_len, presence)` / `on_theme_changed()`，配置变更 key / 旧值 / 新值连续写入 guest 内存并用 presence 位区分 `None`/空串，缺导出按空操作、陷阱按 `Error::Plugin` 归类，WAT 单测覆盖转发 / 缺导出 / 陷阱；shell 端到端测试用生产 `WasmAdapterFactory` 装载 WAT，经注册表与 App 生命周期转换 / 配置排空路径验证挂起、主题切换与配置失败归集及恢复成功；shell 装配接缝就位：L1 模块字节读取（`plugin.wasm`）、字节→适配器工厂端口 `PluginAdapterFactory` 与注册表 `attach_adapter_from_bytes` 挂载方法、生产 WASM 适配器工厂（壳层持复用 `WasmRuntime`）；启动期 `run()` 已接通 L1 装配管线：逐条目读字节 → 工厂实例化 → 挂载，资产读取 / 实例化失败归集 `LoadFailure` 且不中断批次；生命周期编排接线：启动批量激活、退出（App Drop）反向批量停用，失败归集 `HookFailure` 落告警，工厂替身 / 未知 id / 重复挂载 / 构造失败 / 停用失败路径有 shell 单测；隔离端口与故障注入骨架：`RuntimeLimits`（`fuel_per_call` / `max_memory_bytes`）+ `StoreLimits` 限额器，加载阶段最小内存超限模块被拒绝，实例间线性内存写入回读互不串扰；`WasmRuntime::interrupt_all` 经 `Engine::increment_epoch` 外部打断实例，`epoch_deadline_trap` 归 `Timeout`，后台线程打断死循环实例的 WAT 单测通过；运行期 `memory.grow` 未超限放行 / 超限返回 -1 且实例存活、越界内存访问 trap 归 `Plugin`、有界循环增长到上限被截住宿主不崩溃、单实例故障不影响同运行时健康实例的 WAT 单测通过；入参严格 UTF-8 解码（非法字节序列 / 越界 / 负长度拒绝，不做有损替换）与结果缓冲区所有权骨架已落地，按钮向量改为 `count` 前缀 + 长度记录编码，WAT 单测覆盖非法 UTF-8 标题 / 多记录帧 / 非法 UTF-8 记录 / 负长度拒绝；core `Plugin` 适配器 trait、`Manifest`、权限/钩子/配额决策模型；组件模型可行性 spike：wasmtime `component-model` 特性下 `string` / `list<string>` 双向 canonical ABI 桥接，记录（record）、variant（无载荷 + 字符串载荷）、`option<string>`、enum、flags、`result<string,string>` 入参 lowering / 出参 lift 双向往返，独立组件 Linker / Store，组件 WAT 往返单测覆盖多字节 UTF-8 字符串、字符串列表、记录、variant、option、enum、flags 与 result（Ok/Err 双态）双向往返；WIT 接口初稿落地：`wit/` 目录包 `deskmat:l1`、世界 `deskmat`，`host` 接口（宿主能力：能力查询 / 通知 / 徽标 / 进度 / 预览动作 / 私有存储）与 `plugin` 接口（插件钩子：激活 / 停用 / 事件 / 挂起 / 恢复 / 配置变更 / 主题切换，含 `plugin-event` / `config-change` record），`bindgen!` 生成类型契约并附编译期 record 路径 / 字段解析测试；真实 Rust guest 工具链样例：独立 fixture `tests/fixtures/guest-hello`（剥离主 workspace）按 `deskmat:l1` world 实现 `plugin` 接口空钩子，经 cargo-component 产出 wasm32-wasip2 组件，宿主 `Component::new` 解析通过（产物缺失时测试跳过）；真实 Rust guest 宿主装配打通：`bindgen!` 生成的 `host::Host` trait 由装配录制状态实现（能力查询 deny-by-default，通知 / 徽标录制），经世界级 Linker 注册 host import，dev 链路挂载 WASI preview2（`wasmtime-wasi` 同步实现 + 资源表，仅 dev 构建不进生产二进制），实例化真实 guest 并回调 `activate` / `on-event` / `on-theme-changed` 钩子不 trap；guest 在 `activate` 内主动回调 `notify` / `set-badge` / `storage-set` / `storage-get`，宿主以真实 `HashMap` 私有存储承接读写，测试断言通知到达、徽标值与存储键往返命中，`storage-get` 的 `option<string>` 返回经边界 lift 后回 guest 再通知；真实 Rust guest 故障隔离首片：独立 fixture `tests/fixtures/guest-faulty`（`activate` 内 `panic!` → Rust panic runtime `abort`），宿主测试在同一引擎 / 链接器下为故障与健康 guest 各开独立 `Store`，故障 `activate` 收敛为可 `downcast` 的 `wasmtime::Trap`（带 wasm backtrace），健康 guest-hello 的通知 / 徽标 / 存储往返不受影响；多插件并发隔离：scoped 线程并发拉起 3 个健康实例与 1 个故障实例，共享同一引擎 / 组件 / 链接器、各开独立 Store，故障收敛为 Trap，健康实例通知 / 徽标 / 私有存储互不串扰，线程错误不传染主线程；组件模型 `Plugin` 适配器骨架：`ComponentRuntime` / `ComponentPlugin` 实现 core `Plugin` trait，bindgen host 回调经按插件持有 `PluginContext` 转发器落到权限 / 通知 / 徽标 / 进度 / 预览 / 私有存储，事件 / 挂起 / 恢复 / 配置 / 主题钩子转发到组件 guest 导出，错误归 `Plugin`，未装配上下文 deny-by-default（兜底单测覆盖）；组件适配器测试链路 WASI preview2 装配：测试态内嵌 `WasiCtx` / `ResourceTable` 并实现 `WasiView`，经 `add_to_linker_sync` 挂入 Linker，真实 guest-hello 在 WASI 装配下实例化，`activate` 回调经 core `FakePluginContext` 落地，通知（activated / 回读 ok）、徽标 `Some(3)`、私有存储 `roundtrip=ok` 往返断言通过；组件侧配额与隔离接线：`ComponentRuntime` 复用 `RuntimeLimits`，引擎开 `consume_fuel` + `epoch_interruption`，Store 挂 `StoreLimits` 限额器与 epoch 截止陷阱、实例化前注入燃料，`ComponentPlugin` 缓存单次预算并在各钩子前重置燃料，`OutOfFuel`/`Interrupt` → `Timeout`、其余 Trap → `Plugin`，提供 `interrupt_all` epoch 打断入口；组件适配器生产 WASI preview2 装配：`wasmtime-wasi` 由 dev 依赖提升为正式依赖，生产 `ComponentHostState` 内嵌 `WasiCtx` / `ResourceTable` 并实现 `WasiView`，Linker 经 `add_to_linker_sync` 挂载整套 WASI 实现，链入 Rust std 的真实 guest 可在生产 `ComponentRuntime::load` 路径实例化；默认内存上限由 1 MiB 抬到 16 MiB（容纳 Rust std guest 最小内存与堆/栈增长，超限 grow 仍由限额器拒绝），经生产运行时实例化的真实 guest 生命周期往返单测通过，许可证 / 封禁 / 来源 / 依赖数量门禁通过（wasm crate 第三方直接依赖 2/6，API 基线不变）；shell 工厂并列路由已落地：`WasmAdapterFactory` 并列持有 core-module `WasmRuntime` 与组件 `ComponentRuntime`，`ComponentRuntime::recognizes` 按字节做组件格式识别（`Component::new` 解析、不实例化），`build` 命中组件走组件运行时、否则回退 core-module 运行时，注册表装配接缝与失败归集不变，组件 / core-module 识别判别单测通过；组件适配器隔离故障断言经生产运行时落地：故障 guest panic/abort 归 `Plugin`、死循环 guest `loop {}` 燃料耗尽归 `Timeout`、最小内存超限组件加载阶段被限额器拒绝，新增独立 fixture `guest-loop` 死循环探针（独立 workspace、`target/` 不入库）；shell 端到端链路覆盖：真实组件 guest 经生产 `WasmAdapterFactory` → 注册表 `attach_from_bytes_or_record` → 生命周期 `Running` 激活，装配与激活不 trap、无失败归集；组件适配器深度故障探针：原生越界读取（`read_volatile` 越址）归 `Plugin`、无界递归耗尽调用栈（放开单次燃料让栈先耗尽）归 `Plugin`，新增独立 fixture `guest-oob` / `guest-recursive`（独立 workspace、`target/` 不入库）；满足 `deskmat:l1` world 的手写组件 WAT 路径成本高、语法脆弱，故障探针统一走 Rust fixture；组件适配器爆内存 grow 断言：`activate` 按 64 KiB 块持续分配，限额高于 guest 最小内存（约 18 页）但低于增长目标、放开单次燃料预算让内存限额先生效，`memory.grow` 被拒后归 `CoreError::Plugin`，新增独立 fixture `guest-bigmem`（独立 workspace、`target/` 不入库）；组件适配器并发崩溃隔离复测：共享生产 `ComponentRuntime` 引擎 / 链接器 / 限额，scoped 线程并发拉起 3 个健康 guest-hello 与 1 个故障 guest-faulty，各 `load` 独立 `Store`，故障归 `CoreError::Plugin`、健康实例装配激活均成功且独立 Store 未被污染、join 错误不传染主线程；xtask fixture 构建门禁：`cargo xtask fixtures` 遍历 `tests/fixtures/*` 独立 workspace，在各自目录跑 `cargo component build --target wasm32-wasip2` 并校验 wasm 产物落位，`gate` 前置先构建，工具链缺失时告警放行；插件钩子执行耗时埋点：注册表派发层为 activate/deactivate/事件/挂起/恢复/配置/主题钩子计时，`debug` 日志带 `plugin`/`hook`/`elapsed_ms`（失败附 `error`），耗时不入 `HookFailure` 结构；组件模型编解码容错首片：enum / result / variant 越界判别值（enum 0/1/2 之外取 3、result 0/1 之外取 2、variant 0/1 之外取 2）在 canonical 层 `unexpected discriminant` 收敛为错误、不以未定义枚举值进入宿主，非燃料/中断解码错误经 `classify_call` 归 `Plugin`；字符串越界长度载荷（`ptr=0`、`len=100000` 超出单页内存）canonical 解码以 `string pointer/length out of bounds of memory` 内存访问陷阱收敛、归 `Plugin`，列表元素数越界探针已同路径补齐；加载→激活全链路观测：注册表挂载起点记录 `loaded_at`，激活完成后以 `hook=load-to-activate` 输出 `elapsed_ms`（失败附 `error`），与单次钩子 `activate` 耗时分列；组件 record 边界往返：真实 Rust guest `guest-hello` 接收 `PluginEvent`（name/body）与 `ConfigChange`（key + 两个 `option<string>`）后经私有存储回显，宿主直连链路断言字段无损（`none` 以哨兵 `__none__` 与空串区分）；组件编解码容错探针补齐：option 越界 tag（2，超出 0/1）在 canonical 层拒绝，list 元素计数越界（ptr=0、len=100000）以内存访问陷阱收敛，flags 未定义位（bit3）按规范掩码忽略为空集、不污染已定义位；类型桥接真实 guest  fixture `guest-bridge` 落地：独立世界 `deskmat:bridge-spike`（`bridge` 导入录制 / `probe` 导出触发），真实 Rust guest 覆盖 string/list/record/variant/option/enum/flags/result 八类正常往返，宿主测试态独立 `bindgen!` 装配后对照录制值与返回值无损，产物缺失跳过。
**被阻塞条目**：
- A1.2 双 rustc 版本互通验证
- A1.3 插件崩溃隔离故障注入验证（epoch 中断 / 内存限额端口、加载拒绝、实例内存隔离、epoch 打断死循环、运行期 `memory.grow` 超限拒绝、越界访问 trap、爆内存有界截断、单实例不影响健康实例已落地；真实 Rust guest panic/abort 收敛为 Trap、多插件并发崩溃下健康实例上下文与私有存储隔离已落地；真实 Rust guest 栈溢出、爆内存 grow 已落地并归 `Plugin`；组件路径多插件并发崩溃复测已落地）
- B4.2 适配器激活（事件消费侧）
- B5.3 安全模式禁用问题插件
- C2.1~C2.4 权限执行与撤销联动
- C3.2 钩子超时中断、C3.3 钩子失败日志挂载
- C6.1/C6.2 真实加载隔离与定位
- E3.1 `plugin_id`/`hook`/`elapsed_ms` 钩子字段已挂载；E4.3 加载→激活全链路耗时已落地（挂载起点 `loaded_at`，激活后以 `hook=load-to-activate` 记录 `elapsed_ms`）
- F4.1 慢消费者路径
- F6.1/F6.2 周期任务调度与插件绑定
- D5.1 跨目录隔离真实验证

### 阻塞面 R2：UI 层（界面与交互委托）
**缺口**：配置面板高级交互（输入控件自动生成已有最小原生面板落地，设置面板文案资源化、MSAA 读屏名称/快捷键提示、Tooltip、错误状态色、主题令牌已接入；AppBar 启动期 Per-Monitor V2 DPI 感知、栏厚 DPI 缩放、工作区裁剪与系统返回矩形对齐已落地；主栏背景/前景/悬停/分隔令牌 `BarTokens` 已按深浅模式派生，深浅跟随系统主题与任务栏同源，栏体接入 Desktop Acrylic 透出壁纸、失败回退纯色，分隔令牌用于左侧交界侧轮廓线；剩余 appbar 无障碍、悬停 flyout、图标禁用态、预览/通知/徽标委托、快捷键触发、亚克力真机核验、运行中缩放重定位与多显示器适配）。
**被阻塞条目**：
- B4.2 插件界面打开、C7.2 禁用态图标
- D2.3 配置控件自动生成、D5.2 面板提示、D6.1 面板级集成
- E5.1 快照导出触发、E4.2 悬停延迟
- I1.1/I1.2/I2.1/I2.2/I3.1/I3.2/I4.1/I5.1/I5.2
- G5.1/G5.2 端到端界面流程

### 阻塞面 R3：CI / 工程化流水线（含发布流水线）
**缺口**：Windows 流水线首次实跑确认（API 比对、失败阻断、全量构建）；覆盖率 / 性能 / 体积基线；契约自动继承机制；PDB 分发与符号化。
**被阻塞条目**：
- A2.3 / H2.2 CI API 比对实跑
- H4.1 Windows 全量构建（agent `deskmat-windows` 已注册在线、阶段已启用，待实跑调度确认）
- H4.2 失败阻断实跑确认
- G2.1/G2.2 覆盖率与边界用例、G3.2 契约自动继承
- G6.1/G6.2 性能基线、H6.1 体积基线
- E6.2 PDB 符号化流程
- H3.1 `dist`/`installer`/`sign` 打包占位

### 阻塞面 R4：平台 / 端到端残留
- B3.4 强杀后边缘占位残留（平台 + UI，发布前不可豁免）
- G5.1/G5.2 真实启动与失败路径集成测试

### 阻塞面 R5：低优先推迟（不阻塞主链路）
- A4.1 一次性平台 helper 端口化（非可替换模块）

## 六、当前可安全推进（不被 R1/R2/R3 阻塞）的候选切口

> 下列方向不依赖插件运行时 / UI / 流水线注册，可在现有 core / shell / 平台边界内落地或补接缝：

1. **core 纯决策补全**：复核 `background.rs` / `scheduler.rs` / `shutdown.rs` 决策模型是否还有未立的边界规则与契约测试。
2. **shell 接缝对齐**：为注册表补 `activate_one(id, ctx)` 单插件激活入口（对齐事件单目标语义，仍用现有 `PluginContext` trait，FakePlugin 可测）；不解除 R1 阻塞，但为运行时接线预留入口。
3. **工程化补强**：补 G2.2 已存在核心类型的边界用例；为 xtask 补覆盖率 / 性能基线的预留命令骨架（不接 CI 前先落本地可跑）。
4. **文档 / 台账维护**：回填 ADR 追溯、README 措辞、CHANGELOG 分区；核对清单条目状态与源码一致性。
5. **B4.3 纯决策复核**：`decide` 与超时预算已就位；可补第二实例无响应路径的纯决策单测，应答握手通道本身仍归 R1/R3。

## 七、发布判定对照（摘自框架清单）

| 发布条件 | 现状 |
|---|---|
| P0（A1 A2 A6 F1 F2 H1 G1）全 `[x]` | 基本就位；A1.2/A1.3 验证项挂 R1，A2.3 CI 比对挂 R3 |
| P1~P5 全 `[x]`，个别可 `[!]` 且有记录 | B/C/D/E/F 多为 core 就位待接线，R1/R2/R3 未解除 |
| 性能与体积门禁（G6 H6）CI 通过 | 未开工（R3） |
| 线程安全（F2）必须通过 | 已收口（F2.1~F2.3） |
| 插件隔离（A1.3 C6）必须通过 | 决策就位，故障注入验证挂 R1 |
| 不可豁免项 | A1.3 隔离、F2 线程安全、B3.4 无残留——前两项决策就位，实测验证挂 R1/R4 |
