# DeskMat 架构约定

> 核心原则：**一个能力一个文件，一个能力一个 trait；模块之间只通过 trait 交互。**

---

## 一、分层

```
┌─────────────────────────────────────────────┐
│  deskmat-shell        组装层（唯一知道所有实现的地方） │
│    └─ 依赖 core + platform-win32              │
├─────────────────────────────────────────────┤
│  deskmat-platform-win32  平台适配器            │
│    └─ 实现 core 的 trait，全是 unsafe Win32     │
├─────────────────────────────────────────────┤
│  deskmat-core         领域层（只有 trait 和类型）   │
│    └─ 零平台依赖，可单元测试                     │
└─────────────────────────────────────────────┘
```

**依赖方向只能向下**：`shell → platform → core`。禁止反向依赖，禁止 `core` 依赖任何平台 crate。

---

## 二、模块与接口对照

| 文件 | 定义的接口 | 职责 |
|---|---|---|
| `core/src/error.rs` | `Error` / `Result` | 统一错误类型，所有模块只暴露这一个 |
| `core/src/types.rs` | `Edge` / `Rect` / `ThemeMode` | 跨模块共享的值对象，**不含任何平台类型** |
| `core/src/appbar.rs` | `AppBarHost` | 屏幕边缘占位 |
| `core/src/surface.rs` | `Surface` | 可绘制窗口 |
| `core/src/bar.rs` | `BarMetrics` / `BarItem` / `BarLayout` / `BarTile` | 主栏几何令牌与列布局（图标 / 悬停胶囊 / 运行指示条） |
| `core/src/skin.rs` | `BarSkin` | 主栏配色令牌（浅 / 深 / 高对比），把半透明预混成 GDI 可用的实色 |
| `core/src/backdrop.rs` | `box_blur` / `tint` | 背景快照的后处理纯函数（近似高斯的盒式模糊 + 主题压色） |
| `core/src/autohide.rs` | `AutoHide` / `AutoHidePhase` | 仿任务栏自动隐藏状态机（延迟收起 / 贴边唤出 / 滑动偏移） |
| `core/src/console.rs` | `ConsoleHost` / `ConsoleLaunch` / `ConsoleRequest` / `ConsoleStep` | 命令行控制台端口：启动参数解析 + 「未启动 / 可见 / 隐藏」到下一步动作的纯函数 |
| `core/src/theme.rs` | `ThemeSource` / `Theme` | 系统主题读取 |
| `core/src/plugin.rs` | `Plugin` / `PluginContext` / `PluginStorage` | 插件契约 |
| `core/src/bus.rs` | `EventPublisher` / `EventSubscriber` / `EventBus` | 模块间事件与类型化负载 |
| `core/src/request.rs` | `Request<Req, Resp>` / `Response<Resp>` / `RequestId` / `RequestCode` | 请求-响应信封与错误码 |
| `core/src/dispatch.rs` | `UiHost` / `UiDispatcher` / `SurfaceHandle` / `AppBarHandle` | UI 线程投递与跨线程句柄 |

| 文件 | 实现的接口 |
|---|---|
| `platform-win32/src/appbar.rs` | `AppBarHost`（`SHAppBarMessage`） |
| `platform-win32/src/window.rs` | `Surface`（`CreateWindowExW`） |
| `platform-win32/src/backdrop.rs` | 栏体背景快照（`BitBlt` 抓屏 → `box_blur` → `tint`，缓存 DIB 贴回） |
| `platform-win32/src/theme.rs` | `ThemeSource`（读注册表） |
| `platform-win32/src/dispatcher.rs` | `UiDispatcher`（`PostMessageW` + 任务队列） |
| `platform-win32/src/console.rs` | `ConsoleHost`（`CREATE_NEW_CONSOLE` 启动 + 反查窗口句柄 + `ShowWindow` 显隐） |
| `platform-win32/src/error.rs` | Win32 错误 → `core::Error` |

---

## 三、六条硬性规则

### 1. `core` 不出现任何平台类型

```rust
// ✅ 正确
pub trait Surface { fn set_bounds(&self, bounds: Rect) -> Result<()>; }

// ❌ 错误：领域层出现 HWND，从此无法脱离 Windows 测试
pub trait Surface { fn hwnd(&self) -> HWND; }
```

### 2. 每个模块一个文件，文件名等于能力名

新增能力时，先在 `core` 加 trait，再在 `platform` 加实现，最后在 `shell` 组装。三处改动，互不侵入。

### 3. 模块之间不持有彼此的引用

跨模块通知一律走 `EventBus`。删除任意一个模块，其他模块不需要改代码。

### 4. `unsafe` 只允许出现在 `platform-win32`

`workspace.lints.rust.unsafe_code = "deny"`，**没有任何 crate 开 `#![allow(unsafe_code)]`**：
每个需要 `unsafe` 的 `impl` 块或函数各自 `#[allow(unsafe_code)]`，新增 unsafe 点必须显式打开，
且块内必须写明安全前提。这样 `unsafe` 的分布是可以被检索和审计的。

### 5. 插件只能通过 `PluginContext` 影响宿主

插件拿不到窗口句柄、拿不到绘制能力。想改图标徽标就调 `set_badge`，想弹预览就调 `set_preview_actions`。

### 6. 端口 trait 不实现 `Send` / `Sync`

`Surface` / `AppBarHost` 代表**只属于 UI 线程**的对象，契约层就不声明 `Send`：

```rust
// ✅ 正确：对象留在 UI 线程，跨线程只给句柄
pub trait Surface { /* ... */ }
pub struct SurfaceHandle { id: SurfaceId, dispatcher: Arc<dyn UiDispatcher> }

// ❌ 错误：一旦 trait 要求 Send，实现方只能 unsafe impl Send 硬凑，UB 从这里开始
pub trait Surface: Send + Sync { /* ... */ }
```

跨线程访问一律走 `SurfaceHandle` / `AppBarHandle`，由 `UiDispatcher` 投递回消息循环执行；
UI 线程内直接用 `&mut dyn UiHost`，不经句柄（否则自己等自己）。

---

## 四、新增一个功能的完整流程

以「添加托盘图标」为例：

1. `core/src/tray.rs` — 定义 `TrayHost` trait
2. `core/src/lib.rs` — 加 `pub mod tray;`
3. `platform-win32/src/tray.rs` — 用 `Shell_NotifyIconW` 实现
4. `platform-win32/src/lib.rs` — 导出
5. `shell/src/app.rs` — 持有 `Box<dyn TrayHost>` 并组装

**其他任何文件都不需要改。**

> 上述五步已在 2027-01-01 的托盘切片中按原样落地（core `tray` / platform `Win32TrayIcon` /
> shell `App::install_tray`），可作为后续新增可选能力的模板；验收口径见
> `docs/checklists/tray-acceptance.md`。

---

## 五、测试策略

| 层 | 方式 |
|---|---|
| `core` | 纯单元测试，不依赖 Windows |
| `platform-win32` | 手工验证 + 冒烟测试 |
| `shell` | 端到端运行检查 |

`core` 的 trait 让测试可以注入假实现：

```rust
struct FakeSurface;
impl Surface for FakeSurface {
    fn show(&self) -> Result<()> { Ok(()) }
    // ...
}
```

---

## 六、当前状态

- [x] `core`：8 个模块，全部 trait + 类型，零平台依赖
- [x] `platform-win32`：appbar / window / theme / dispatcher 四个实现
- [x] `shell`：组装 + 消息循环 + 投递队列
- [x] 线程模型：端口 trait 不带 `Send`/`Sync`，跨线程只给句柄，全仓 `unsafe impl Send` 为 0
- [x] 错误模型：`Error` 覆盖权限/配置/协议/超时/IO，全部公开类型带 `#[non_exhaustive]`
- [x] 文档门禁：`missing_docs = "deny"`、`unsafe_code = "deny"` 且不开 crate 级豁免，`cargo doc` 无警告
- [x] `docs/threading.md`（UI 线程规则文档）
- [x] `core` 单元测试 5 条（含真实跨线程投递），`cargo test -p deskmat-core` 通过
- [x] 冒烟测试：appbar 成功注册并显示，主题读取正确
- [x] `cargo clippy --workspace --all-targets -- -D warnings` 零警告
- [ ] Slint UI 层
- [ ] 插件运行时（wasmtime）
