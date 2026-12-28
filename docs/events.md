# 事件目录（A3.1）

> 本目录登记模块间事件：事件名、负载类型、发布者与订阅者。类型定义在
> `crates/deskmat-core/src/bus.rs`；请求-响应式调用另见 `core/src/request.rs`。

## 约定

- **负载必须类型化**：每个事件负载对应一个具名结构体（A3.2），不允许在事件
  变体上直接传裸 `String`。唯一例外是 [`CustomEvent`] 信封，其 `body` 是序列化
  后的正文，由发布方与订阅方按各自 schema 自解释。
- **core 不做序列化**：负载是纯 Rust 数据模型；落盘 / 跨进程 / 跨 WASM 边界的
  传输格式由 shell 或插件边界负责（见 ADR-0002）。适配器侧事件入口为 core
  `Plugin::on_app_event(&AppEvent)`；跨边界的事件名与负载编码由各层适配器负责。
- **WASM 边界骨架编码**：`deskmat-plugin-wasm` 把变体映射为事件名
  （`theme_changed` / `display_changed` / `quit_requested` / `plugin_activated` /
  `plugin_preview_requested`；`Custom` 取其 `name`），负载为目标 `plugin_id` 或
  `Custom.body`，写入 guest 线性内存固定槽位后调用 guest 可选导出
  `on_event(name_ptr, name_len, payload_ptr, payload_len)`；严格 UTF-8 校验、
  负载结构与 WIT 类型桥接仍推迟。
- **单向通知走总线**：需要"发出去并等结果"的调用不走事件，走
  [`Request`] / [`Response`] 信封（见文末「请求-响应」）。
- 订阅方匹配 [`AppEvent`] 必须保留 `_` 分支：枚举标记 `#[non_exhaustive]`，
  后续新增事件不破坏既有订阅者。

## 事件登记表

| 事件（`AppEvent` 变体） | 负载类型 | 负载字段 | 发布者 | 订阅者 | 当前接线状态 |
|---|---|---|---|---|---|
| `ThemeChanged` | 无（unit） | — | 外壳启动 / 主题变更轮询 | 界面刷新、插件 `on_app_event` 与 `on_theme_changed` 钩子 | 注册表 `dispatch_event(ThemeChanged)` 广播事件并触发次要生命周期钩子 `on_theme_changed`，失败归集为 `HookFailure`；App 订阅泵调用点排空并落告警，后台泵线程随 F3 接线 |
| `DisplayChanged` | 无（unit） | — | 显示器 / DPI 变更监听 | 界面重排、AppBar 重定位 | 类型已定义；监听接线待后续 |
| `QuitRequested` | 无（unit） | — | 用户退出动作 / 关闭消息 | 优雅关闭编排 | 总线已就位；关闭编排接线待后续 |
| `PluginActivated(..)` | `PluginActivated` | `plugin_id: String` | 插件入口被点击 | 插件激活编排、界面反馈 | 注册表定向派发接缝已就位（单目标）；App 持有总线订阅队列并在 UI 线程泵调用点排空到注册表，后台泵线程与跨线程投递随 F3 接线 |
| `PluginPreviewRequested(..)` | `PluginPreviewRequested` | `plugin_id: String` | 插件请求预览 | 预览面板 | 注册表定向派发接缝已就位（单目标）；App 订阅队列与 UI 线程泵调用点已就位，后台泵线程与跨线程投递随 F3 接线 |
| `Custom(..)` | `CustomEvent` | `name: String`、`body: String` | 插件 / 宿主扩展事件 | 声明同名事件的模块 | 信封已就位；注册表广播派发接缝与 App 订阅泵调用点已就位；事件名注册表待落地 |

## 负载类型定义

### `PluginActivated`

插件被点击的负载。

| 字段 | 类型 | 含义 |
|---|---|---|
| `plugin_id` | `String` | 被点击插件的标识（对应 `Manifest.id`） |

### `PluginPreviewRequested`

插件请求显示预览的负载。

| 字段 | 类型 | 含义 |
|---|---|---|
| `plugin_id` | `String` | 请求预览的插件标识 |

### `CustomEvent`

自定义事件信封，供插件与宿主扩展事件使用。

| 字段 | 类型 | 含义 |
|---|---|---|
| `name` | `String` | 自定义事件名（命名空间由发布方约束，注册表待落地） |
| `body` | `String` | 序列化后的正文；core 不反序列化，按双方约定的 schema 解释 |

## 请求-响应（A3.3）

单向通知之外，需要同步结果的调用使用 core 定义的信封（`core/src/request.rs`）：

| 类型 | 职责 |
|---|---|
| `Request<Req, Resp>` | 请求信封：`id`、`timeout`、`payload`；响应必须带回原 `RequestId` |
| `Response<Resp>` | 响应信封：`id`、`code`、`payload`（失败码下为 `None`） |
| `RequestId` | 请求标识，贯穿请求与响应，用于在传输层对回原始调用 |
| `RequestCode` | 错误码：`Ok` / `InvalidArgument` / `Unsupported` / `PermissionDenied` / `InvalidState` / `Timeout` / `Internal` |

规则：

- `timeout` 为等待响应的时限；**超时判定、channel 与阻塞等待由 shell 接线**，
  core 只记录时限值与错误码。
- `RequestCode::from_error` 把统一 `Error` 映射到请求错误码；`Timeout` 之外的
  平台 / 插件 / 协议 / 配置 / IO 失败统一归为 `Internal`。
- 成功响应带负载；失败响应不带负载，调用方按 `RequestCode` 分支，不直接匹配
  底层平台错误。

## 新增事件流程

1. 在 `core/src/bus.rs` 定义负载结构体（具名、带字段与构造函数），再在
   `AppEvent` 增加变体；
2. 在本表补登记事件名、负载字段、发布者、订阅者与接线状态；
3. 发布 / 订阅两侧按字段读取，不互相约定裸字符串格式；
4. 若新事件需要返回结果，改为在 `request.rs` 增加对应的 `Req` / `Resp` 负载，
   而不是在事件里塞请求-响应语义。
