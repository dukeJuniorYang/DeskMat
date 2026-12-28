# ADR-0003：异步运行时选型

| 项目 | 内容 |
|---|---|
| **状态** | 已采纳（2026-12-26 决策） |
| **日期** | 2026-12-26 |
| **相关检查项** | F3.1、F3.2、F3.3、F1、F2、H5.1、A6.1 |
| **影响范围** | `deskmat-shell` / `deskmat-platform-win32` 的后台任务与调度；core 不引入异步运行时 |

---

## 1. 背景

F3 要求确定异步运行时方案，并保证它与 Win32 消息循环共存、关闭时清理干净。
当前现状：

- 并发协调全部基于标准库：`std::thread`、`std::sync::mpsc`、`Mutex`、`Condvar`、`Arc`。
- 跨线程访问界面统一走 `UiDispatcher` + `SurfaceHandle` / `AppBarHandle`（见 `dispatch.rs`），
  UI 线程对象不实现 `Send`。
- 尚无定时器、后台任务注册表或异步 I/O；`Cargo.lock` 中不存在 `tokio` / `mio` / `futures`。

## 2. 不可协商的约束

| 编号 | 约束 | 来源 |
|---|---|---|
| S-1 | `deskmat-core` 依赖只能是 `thiserror`，不引入异步运行时或 future 库 | A6.1 |
| S-2 | 优先控制第三方依赖数量；能不引入新 crate 就不引入 | H5.1 |
| S-3 | 新 crate 许可证必须落在白名单：MIT / Apache-2.0 / Unicode-3.0 | H5.2 |
| S-4 | 后台线程不得阻塞 UI 消息循环；碰界面只能经句柄投递 | F1 / F2 |
| S-5 | 退出时不得留下未完成任务导致进程挂起 | F3.3 / B3 |

## 3. 当前依赖基线（已核实 Cargo.lock）

- 不在依赖树：`tokio`、`mio`、`futures`、`futures-util`、`async-trait`、`pin-project`。
- 已有并发原语均为标准库；异步能力暂由线程 + channel 承担。

## 4. 候选方案

### 方案 A：标准库线程 + channel（推荐）

后台任务各自持有线程，线程间通过 mpsc / `Arc<Mutex<..>>` 协调；周期任务由一个后台
定时器线程触发，需要落界面时经 `UiDispatcher` 投递。

- 优点：
  - 零新增第三方 crate，满足 S-2 / S-3；与现有 `dispatch.rs` 模型一致，满足 S-4。
  - 心智模型直接：线程生命周期、阻塞点都显式可见，便于在优雅关闭时主动 join（S-5）。
  - core 保持纯净，满足 S-1。
- 代价：没有 `async/await` 与 future 组合能力；复杂异步编排需要手写状态机或 channel 协议。

### 方案 B：引入 tokio

使用 tokio runtime 作为后台执行器，定时器、任务 spawn、异步 I/O 都走 runtime。

- 优点：生态成熟，定时器 / 并发任务 / 异步 I/O 开箱即用，后续编排能力强。
- **当前不采纳**：
  - 引入 `tokio` 及其传递依赖（`mio`、`pin-project`、`pin-utils` 等），与 S-2 冲突。
  - 当前产品负载是周期任务 + 偶发后台作业 + 后续插件 IPC，尚无高并发异步 I/O，runtime 收益有限。
  - tokio worker 线程与 Win32 消息循环之间仍需一条 `UiDispatcher` 桥，并不会省掉现有线程规则。

### 方案 C：async-std 或其他异步运行时

生态规模与采用度弱于 tokio，不引入额外分叉；与方案 B 同样带来运行时依赖成本，**否决**。

## 5. 采纳决策

- **运行时**：当前阶段采用**方案 A**——标准库线程 + channel，不引入 tokio / async-std。
- **落地边界**：F3.2（与消息循环共存）、F3.3（关闭清理）已在 shell 落地通用
  `ThreadBackgroundRegistry`：每个任务对应标准库线程 + `JoinHandle`，`cancel_all` 置位
  `CancellationToken`，`collect(budget)` 在总预算内轮询 join，超时项标记 `Abandoned`
  并放弃等待（进程退出回收）；配置订阅泵 `spawn_config_pump` 登记为注册表任务，
  10ms 轮询订阅队列、写入 `ConfigInbox` 后经 `UiDispatcher::post` 唤醒消息循环，
  App Drop 统一 `shutdown(BACKGROUND_COLLECT_BUDGET)`；1 秒 SLA、真实 Win32 窗口延迟
  观测与 256 条高频变更压测均由 shell 单测覆盖。

### 与消息循环共存（F3.2 模型，供后续实现遵循）

- 后台 worker 一律是非 UI 线程；禁止在 worker 上直接持有或调用界面对象。
- 后台任务需要更新界面时，通过 `SurfaceHandle` / `AppBarHandle` 或 `UiDispatcher::post` 投递任务。
- 消息循环每轮 drain 有单轮上限（`MAX_JOBS_PER_DRAIN`），避免任务自投递饿死窗口消息。
- 后台线程不执行同步网络 / 磁盘长阻塞；耗时操作拆到后台，结果回传 UI。

### 关闭清理（F3.3 模型，供后续实现遵循）

- 后台任务注册表记录各线程 JoinHandle 与停止信号。
- 优雅关闭时：先置停止标志 → 通知所有 worker → 带超时 join（对齐既有 `UI_CALL_TIMEOUT` 量级）。
- 超时仍未退出的任务视为卡死，记录日志后由进程退出回收；不得在 UI 线程上无上限等待。

## 后果

**正面**

- 零新增第三方 crate，core 保持纯净；线程生命周期与阻塞点显式可见，便于优雅关闭时主动 join。
- 与现有 `UiDispatcher` + 句柄模型一致，后台任务不阻塞 UI 消息循环。

**代价 / 负面**

- 没有 `async/await` 与 future 组合能力，复杂异步编排需手写状态机或 channel 协议。
- 任务数量变多后需要抽出统一的后台任务注册表；一旦出现高并发异步 I/O 或广泛的 future 编排，需按第 7 节触发条件重开本 ADR 重新评估 tokio。

## 6. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 手写线程生命周期在任务变多后难以维护 | 后续抽出统一的后台任务注册表，集中持有线程与停止信号 |
| 后续出现高并发异步 I/O，线程模型成为瓶颈 | 满足第 7 节触发条件时重开本 ADR，再评估引入 tokio |
| 后台任务泄漏导致退出挂起 | 注册表统一 join + 超时，关闭路径补测试覆盖 |

## 7. 何时重新评估

出现下列任一情况时，应重开本 ADR 重新评估 tokio：

- 出现大量并发网络 / I/O 连接，线程-per-task 模型不可持续；
- 插件模型需要广泛的 async future 编排或流式回调；
- 第三方集成强制要求异步运行时上下文。

## 8. 后续实现清单（待落地）

- [x] F3.1 运行时选型已记录（方案 A：std 线程 + channel）
- [x] F3.2 后台任务与 Win32 消息循环共存，UI 不卡顿、任务不饿死（core 登记契约与线程归属 + shell `ThreadBackgroundRegistry` 真实线程派生；配置订阅泵经注册表运行并通过 `UiDispatcher` 唤醒，真实窗口延迟观测通过）
- [x] F3.3 退出时清理后台任务，无未完成任务导致进程挂起（core 取消信号 / 生命周期 / 带预算回收报告 + shell `ThreadBackgroundRegistry` 统一 `cancel_all` + `collect(budget)` 超时标记 Abandoned；App Drop 统一回收，响应取消 / 超时放弃 / 幂等回收单测覆盖）
