# DeskMat 线程规则

> 对应检查项：F1.1（规则文档化）、F1.2（违规可检测）、F2.1 ~ F2.3（线程归属与类型约束）
> 最后更新：2026-12-26

---

## 一、为什么需要这份文档

Win32 的窗口（`HWND`）与 AppBar 都带**线程亲和性**：只能在创建它们的线程上操作。
跨线程调用 `SetWindowPos`、`ShowWindow`、`SHAppBarMessage` 不会返回明确的错误，
而是表现为随机失败、消息丢失、偶发死锁——这类问题在生产环境极难定位。

因此 DeskMat 从一开始就把这条约束写进类型系统，而不是靠约定。

---

## 二、三个概念

| 概念 | 代表类型 | 能在哪个线程用 |
|---|---|---|
| **UI 线程对象** | `Win32Window`、`Win32AppBar`，以及 `Surface` / `AppBarHost` 的任何实现 | **只能在 UI 线程** |
| **跨线程句柄** | `SurfaceHandle`、`AppBarHandle` | 任意线程（内部投递到 UI 线程执行） |
| **纯数据** | `Theme`、`AppEvent`、`Rect`、`Error`、配置项 | 任意线程（`Send`/`Sync`） |

**UI 线程 = 运行消息循环的那个线程**，当前实现里就是 `main` 线程：
`App::build()` 与 `App::run()` 都在它上面执行。

---

## 三、五条规则

### 1. 窗口与 AppBar 的操作必须在 UI 线程

`Surface` / `AppBarHost` **不实现 `Send`**，因此编译器不会让你把对象搬到别的线程：

```rust
// ✅ 正确：UI 线程内直接操作
let surface = host.surface_mut(id).ok_or(...)?;
surface.show()?;

// ❌ 编译失败：`Box<dyn Surface>` 不是 Send，无法 move 进 thread::spawn
std::thread::spawn(move || { surface.show().unwrap(); });
```

### 2. 其他线程只能拿句柄

```rust
// ✅ 正确：句柄可跨线程，调用被投递回 UI 线程
let handle = app.surface_handle();
std::thread::spawn(move || {
    let _ = handle.set_bounds(Rect::new(0, 0, 48, 1080));
});
```

句柄的每次调用都是**同步投递**：任务入队 → `PostMessageW` 唤醒消息循环 →
UI 线程执行 → 结果经 channel 回传。等待上限 [`UI_CALL_TIMEOUT`]（2 秒），
超时返回 `Error::Timeout`，意味着消息循环已经卡死。

### 3. UI 线程内不要调句柄

UI 线程自己调句柄会变成"自己等自己"：任务投进队列，但能执行它的正是当前线程。

```rust
// ❌ 运行时错误：Error::InvalidState("已在 UI 线程…")
let _ = handle.show();

// ✅ 正确：UI 线程直接拿 &mut dyn Surface
surface.show()?;
```

代码里用 `dispatcher.is_ui_thread()` 判断，直接返回错误而不是挂死。

### 4. 任务闭包必须 `Send`，且不得捕获窗口对象

`UiJob` 的类型是 `Box<dyn FnOnce(&mut dyn UiHost) + Send>`。
闭包只能捕获普通数据（编号、坐标、字符串）；一旦捕获 `&dyn Surface`，
`Send` 约束不满足，编译期即报错。

### 5. UI 线程不可长时间阻塞

消息循环停摆 = 界面假死 + 后台句柄调用超时。因此：

- UI 线程上禁止 `join` 后台线程、禁止同步网络/磁盘长操作；
- 任何单步操作应控制在 16ms 量级，超过就需要拆到后台线程；
- 后台线程等 UI 线程的上限是 2 秒（`UI_CALL_TIMEOUT`），不要用它做长事务。

---

## 四、违规如何暴露

| 场景 | 表现 |
|---|---|
| 跨线程移动窗口对象 | **编译错误**（类型不是 `Send`） |
| 在错误线程调写操作（`show`/`set_bounds`/`register` 等） | 返回 `Error::InvalidState`，附提示"只能在 UI 线程上操作" |
| 在错误线程调只读操作（`bounds`/`is_visible`/`is_registered`） | Debug 构建 `debug_assert!` 直接 panic 暴露；Release 下返回当前值 |
| 在 UI 线程调句柄 | 返回 `Error::InvalidState`，不会死锁 |
| 消息循环卡死 | 句柄调用 2 秒后返回 `Error::Timeout` |
| 任务投递时窗口已销毁 | 返回 `Error::InvalidState("窗口已销毁")` |

只读操作之所以用断言而非返回错误，是因为 `Surface::bounds(&self) -> Rect`
的签名不返回 `Result`；把签名改成 `Result` 会把错误处理成本摊到所有调用点，
收益不划算。等 UI 层接入、出现真实跨线程读取需求时再统一改签名。

---

## 五、实现骨架

```
UI 线程                                   后台线程
─────────                                 ─────────
App::run()
  loop {
    dispatcher.drain(&mut host)  ←──  queue.pop_front()  ←── handle.show()
    GetMessageW(...)                              ↑            （入队 + PostMessage）
    DispatchMessageW(...)                         │                 │
  }                                               │                 │
                                                  └── PostMessageW(WM_DESKMAT_JOB)
  执行任务：job(&mut host) ────────────────────────→ 结果经 mpsc 回传 → handle 返回
```

- 任务队列：`std::sync::Mutex<VecDeque<UiJob>>`，锁只在取/放任务时持有，任务本身在锁外执行；
- 唤醒消息：`WM_DESKMAT_JOB`（`WM_APP + 2`，与 `WM_APPBAR_NOTIFY = WM_APP + 1` 错开）；
- 单轮上限：`MAX_JOBS_PER_DRAIN = 1024`，防止任务自投递把窗口消息饿死。

---

## 六、未来要遵守的约定

- **插件回调**：WASM 插件在宿主侧只允许在 UI 线程调用 `PluginContext`；
  进程型插件（L3）通过 IPC 回到宿主后，同样在 UI 线程落地，不得直接碰窗口。
- **定时器与后台任务**（F6）：注册的周期任务执行在后台线程，需要碰界面时只能持句柄。
- **异步运行时**（F3）：`tokio` 的 worker 线程属于后台线程，规则同上。

---

## 七、相关文件

| 文件 | 作用 |
|---|---|
| `crates/deskmat-core/src/dispatch.rs` | 句柄、任务类型、投递契约与 5 条单元测试 |
| `crates/deskmat-platform-win32/src/dispatcher.rs` | 队列 + `PostMessageW` 实现 |
| `crates/deskmat-platform-win32/src/window.rs` | `ensure_ui_thread` 守卫 |
| `crates/deskmat-platform-win32/src/appbar.rs` | `ensure_ui_thread` 守卫 |
| `crates/deskmat-shell/src/app.rs` | `Host` 登记表与 `pump_messages` 消息循环 |
