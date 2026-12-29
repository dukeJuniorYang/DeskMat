//! UI 线程投递与跨线程句柄。
//!
//! Win32 的窗口与 AppBar 都绑定在创建它们的线程上，跨线程直接调用属于未定义行为。
//! 本模块把这条约束写进类型系统，而不是靠注释和纪律：
//!
//! 1. [`Surface`] 与 [`AppBarHost`] 都不要求 `Send` / `Sync`，实现者只能是 UI 线程对象；
//! 2. 跨线程访问一律通过 [`SurfaceHandle`] / [`AppBarHandle`] 投递到 UI 线程执行；
//! 3. [`UiJob`] 要求 `Send`，任何把窗口对象捕获进闭包的写法都编译不过；
//! 4. UI 线程自己操作对象时直接用 `&mut dyn UiHost`，不经句柄，避免自投递死锁。

use crate::appbar::AppBarHost;
use crate::error::{Error, Result};
use crate::surface::Surface;
use crate::types::{Edge, Rect};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

/// 同步调用等待 UI 线程响应的上限。
///
/// 与优雅关闭的单模块超时（2 秒）保持一致：超过这个时间说明消息循环已经卡死。
pub const UI_CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// 表面在 [`UiHost`] 登记表里的编号。
///
/// 标记 `#[non_exhaustive]`：编号的底层表示可能变化（例如换成代际编号），
/// 外部一律用 [`SurfaceId::new`] 构造。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct SurfaceId(
    /// 登记表下标。
    pub u64,
);

impl SurfaceId {
    /// 用原始编号构造。
    pub fn new(raw: u64) -> Self {
        Self(raw)
    }
}

/// AppBar 在 [`UiHost`] 登记表里的编号。
///
/// 标记 `#[non_exhaustive]`，理由同 [`SurfaceId`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct AppBarId(
    /// 登记表下标。
    pub u64,
);

impl AppBarId {
    /// 用原始编号构造。
    pub fn new(raw: u64) -> Self {
        Self(raw)
    }
}

/// UI 线程持有的界面对象登记表。
///
/// **只在 UI 线程上实现与调用。** 任务通过它拿到具体对象，从而实现"句柄可跨线程、
/// 对象不跨线程"。实现方可以把对象存在 `Vec<Option<Box<dyn ...>>>` 里，按编号索引。
pub trait UiHost {
    /// 按编号取表面。
    fn surface_mut(&mut self, id: SurfaceId) -> Option<&mut (dyn Surface + 'static)>;

    /// 按编号取 AppBar。
    fn appbar_mut(&mut self, id: AppBarId) -> Option<&mut (dyn AppBarHost + 'static)>;
}

/// 投递到 UI 线程执行的任务。
///
/// 闭包必须 `Send` 且不借用外部数据：窗口对象不实现 `Send`，
/// 因此"把窗口拖到后台线程用"这类写法在编译期就被拒绝。
pub type UiJob = Box<dyn FnOnce(&mut dyn UiHost) + Send + 'static>;

/// UI 线程投递入口。
///
/// 实现方通常是平台层：把任务入队，再用一条自定义消息唤醒消息循环。
pub trait UiDispatcher: Send + Sync {
    /// 把任务加入 UI 线程队列。**不等待执行**，只保证最终会被执行。
    fn post(&self, job: UiJob) -> Result<()>;

    /// 当前线程是否就是 UI 线程。
    fn is_ui_thread(&self) -> bool;

    /// 停止接收新任务（窗口即将销毁时调用）。后续 [`post`](Self::post) 应报
    /// 无效状态；实现可以不再唤醒消息循环。
    fn detach(&self);

    /// 在 UI 线程上排空队列中的待执行任务，返回本次执行数量。
    ///
    /// 只在 UI 线程调用；在其他线程调用返回 [`Error::InvalidState`]，而不是
    /// 悄悄串线执行。内存替身可在调用线程直接排空。
    fn drain(&self, host: &mut dyn UiHost) -> Result<usize>;
}

/// 同步投递一次调用并等待结果。
///
/// 在 UI 线程上调用会直接返回错误：此时应当使用 `&mut dyn UiHost`，
/// 否则会造成自己等自己的死锁。
fn call<R, F>(dispatcher: &Arc<dyn UiDispatcher>, f: F) -> Result<R>
where
    R: Send + 'static,
    F: FnOnce(&mut dyn UiHost) -> Result<R> + Send + 'static,
{
    if dispatcher.is_ui_thread() {
        return Err(Error::InvalidState(
            "已在 UI 线程：请直接使用 &mut dyn UiHost，不要经句柄同步调用".into(),
        ));
    }

    let (tx, rx) = mpsc::channel();
    dispatcher.post(Box::new(move |host| {
        let _ = tx.send(f(host));
    }))?;

    match rx.recv_timeout(UI_CALL_TIMEOUT) {
        Ok(result) => result,
        Err(_) => Err(Error::Timeout(format!(
            "等待 UI 线程响应超过 {} ms，消息循环可能已卡死",
            UI_CALL_TIMEOUT.as_millis()
        ))),
    }
}

/// 对象已注销或编号不存在。
fn missing(kind: &str, id: u64) -> Error {
    Error::InvalidState(format!("{kind} 已注销或不存在（id={id}）"))
}

/// 可跨线程持有的表面句柄。
///
/// 句柄自身是 `Send + Sync`，但它不持有窗口：每次调用都投递到 UI 线程执行。
#[derive(Clone)]
pub struct SurfaceHandle {
    id: SurfaceId,
    dispatcher: Arc<dyn UiDispatcher>,
}

impl std::fmt::Debug for SurfaceHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SurfaceHandle")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl SurfaceHandle {
    /// 用编号与投递器创建句柄。
    pub fn new(id: SurfaceId, dispatcher: Arc<dyn UiDispatcher>) -> Self {
        Self { id, dispatcher }
    }

    /// 对应的表面编号。
    pub fn id(&self) -> SurfaceId {
        self.id
    }

    /// 显示表面。
    pub fn show(&self) -> Result<()> {
        let id = self.id;
        call(&self.dispatcher, move |host| {
            host.surface_mut(id)
                .ok_or_else(|| missing("surface", id.0))?
                .show()
        })
    }

    /// 隐藏表面。
    pub fn hide(&self) -> Result<()> {
        let id = self.id;
        call(&self.dispatcher, move |host| {
            host.surface_mut(id)
                .ok_or_else(|| missing("surface", id.0))?
                .hide()
        })
    }

    /// 设置位置与大小（物理像素）。
    pub fn set_bounds(&self, bounds: Rect) -> Result<()> {
        let id = self.id;
        call(&self.dispatcher, move |host| {
            host.surface_mut(id)
                .ok_or_else(|| missing("surface", id.0))?
                .set_bounds(bounds)
        })
    }

    /// 读取当前几何信息。
    pub fn bounds(&self) -> Result<Rect> {
        let id = self.id;
        call(&self.dispatcher, move |host| {
            host.surface_mut(id)
                .map(|surface| surface.bounds())
                .ok_or_else(|| missing("surface", id.0))
        })
    }

    /// 当前是否可见。
    pub fn is_visible(&self) -> Result<bool> {
        let id = self.id;
        call(&self.dispatcher, move |host| {
            host.surface_mut(id)
                .map(|surface| surface.is_visible())
                .ok_or_else(|| missing("surface", id.0))
        })
    }

    /// 是否为顶层窗口。
    pub fn is_topmost(&self) -> Result<bool> {
        let id = self.id;
        call(&self.dispatcher, move |host| {
            host.surface_mut(id)
                .map(|surface| surface.is_topmost())
                .ok_or_else(|| missing("surface", id.0))
        })
    }
}

/// 可跨线程持有的 AppBar 句柄。
#[derive(Clone)]
pub struct AppBarHandle {
    id: AppBarId,
    dispatcher: Arc<dyn UiDispatcher>,
}

impl std::fmt::Debug for AppBarHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppBarHandle")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl AppBarHandle {
    /// 用编号与投递器创建句柄。
    pub fn new(id: AppBarId, dispatcher: Arc<dyn UiDispatcher>) -> Self {
        Self { id, dispatcher }
    }

    /// 对应的 AppBar 编号。
    pub fn id(&self) -> AppBarId {
        self.id
    }

    /// 注册一条屏幕边缘。已注册时幂等返回成功。
    pub fn register(&self, edge: Edge, thickness: i32) -> Result<()> {
        let id = self.id;
        call(&self.dispatcher, move |host| {
            host.appbar_mut(id)
                .ok_or_else(|| missing("appbar", id.0))?
                .register(edge, thickness)
        })
    }

    /// 解除注册，释放屏幕边缘。
    pub fn unregister(&self) -> Result<()> {
        let id = self.id;
        call(&self.dispatcher, move |host| {
            host.appbar_mut(id)
                .ok_or_else(|| missing("appbar", id.0))?
                .unregister()
        })
    }

    /// 更新占位区域。
    pub fn set_bounds(&self, bounds: Rect) -> Result<()> {
        let id = self.id;
        call(&self.dispatcher, move |host| {
            host.appbar_mut(id)
                .ok_or_else(|| missing("appbar", id.0))?
                .set_bounds(bounds)
        })
    }

    /// 设置是否自动隐藏。
    pub fn set_auto_hide(&self, enabled: bool) -> Result<()> {
        let id = self.id;
        call(&self.dispatcher, move |host| {
            host.appbar_mut(id)
                .ok_or_else(|| missing("appbar", id.0))?
                .set_auto_hide(enabled)
        })
    }

    /// 当前是否已注册。
    pub fn is_registered(&self) -> Result<bool> {
        let id = self.id;
        call(&self.dispatcher, move |host| {
            host.appbar_mut(id)
                .map(|appbar| appbar.is_registered())
                .ok_or_else(|| missing("appbar", id.0))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex, OnceLock};
    use std::thread::{JoinHandle, ThreadId};

    /// 记录调用次数的假表面。
    struct FakeSurface {
        shows: Arc<AtomicUsize>,
        visible: bool,
    }

    impl Surface for FakeSurface {
        fn show(&self) -> Result<()> {
            self.shows.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn hide(&self) -> Result<()> {
            Ok(())
        }

        fn set_bounds(&self, _bounds: Rect) -> Result<()> {
            Ok(())
        }

        fn bounds(&self) -> Rect {
            Rect::new(0, 0, 10, 20)
        }

        fn is_visible(&self) -> bool {
            self.visible
        }

        fn is_topmost(&self) -> bool {
            true
        }

        fn apply_theme(&self, _theme: &crate::theme::Theme) -> Result<()> {
            Ok(())
        }
    }

    /// 记录注册状态的假 AppBar。
    struct FakeAppBar {
        registered: bool,
    }

    impl AppBarHost for FakeAppBar {
        fn register(&mut self, _edge: Edge, _thickness: i32) -> Result<()> {
            self.registered = true;
            Ok(())
        }

        fn unregister(&mut self) -> Result<()> {
            self.registered = false;
            Ok(())
        }

        fn set_bounds(&mut self, _bounds: Rect) -> Result<()> {
            Ok(())
        }

        fn set_auto_hide(&mut self, _enabled: bool) -> Result<()> {
            Ok(())
        }

        fn is_registered(&self) -> bool {
            self.registered
        }
    }

    /// 假登记表。
    struct FakeHost {
        surfaces: Vec<Option<Box<dyn Surface>>>,
        appbars: Vec<Option<Box<dyn AppBarHost>>>,
    }

    impl FakeHost {
        fn new() -> Self {
            Self {
                surfaces: Vec::new(),
                appbars: Vec::new(),
            }
        }
    }

    impl UiHost for FakeHost {
        fn surface_mut(&mut self, id: SurfaceId) -> Option<&mut (dyn Surface + 'static)> {
            self.surfaces
                .get_mut(id.0 as usize)
                .and_then(|slot| slot.as_deref_mut())
        }

        fn appbar_mut(&mut self, id: AppBarId) -> Option<&mut (dyn AppBarHost + 'static)> {
            self.appbars
                .get_mut(id.0 as usize)
                .and_then(|slot| slot.as_deref_mut())
        }
    }

    /// 队列投递器：任务入队，由后台"UI 线程"取出执行。
    ///
    /// 注意本结构体**不能**持有 [`FakeHost`]：登记表里的对象不是 `Send`，
    /// 这正是本模块要保证的约束。登记表只活在 UI 线程内部。
    struct QueueDispatcher {
        queue: Mutex<VecDeque<UiJob>>,
        wake: Condvar,
        ui_thread: OnceLock<ThreadId>,
    }

    impl QueueDispatcher {
        fn new() -> Self {
            Self {
                queue: Mutex::new(VecDeque::new()),
                wake: Condvar::new(),
                ui_thread: OnceLock::new(),
            }
        }

        /// UI 线程主循环：取到任务就执行，收到停止信号且队列为空时退出。
        fn run(&self, host: &mut FakeHost, stop: &AtomicBool) {
            loop {
                let job = {
                    let mut queue = self
                        .queue
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    loop {
                        if let Some(job) = queue.pop_front() {
                            break Some(job);
                        }
                        if stop.load(Ordering::Acquire) {
                            break None;
                        }
                        queue = self
                            .wake
                            .wait(queue)
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                    }
                };
                match job {
                    Some(job) => job(host),
                    None => break,
                }
            }
        }
    }

    impl UiDispatcher for QueueDispatcher {
        fn post(&self, job: UiJob) -> Result<()> {
            self.queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push_back(job);
            self.wake.notify_one();
            Ok(())
        }

        fn is_ui_thread(&self) -> bool {
            self.ui_thread.get() == Some(&std::thread::current().id())
        }

        fn detach(&self) {
            // 队列替身无窗口句柄需要释放。
        }

        fn drain(&self, host: &mut dyn UiHost) -> Result<usize> {
            let mut done = 0;
            loop {
                let job = self
                    .queue
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .pop_front();
                match job {
                    Some(job) => {
                        job(host);
                        done += 1;
                    }
                    None => break,
                }
            }
            Ok(done)
        }
    }

    /// 一条后台 UI 线程的句柄，测试结束必须 `shutdown`。
    struct UiThread {
        dispatcher: Arc<QueueDispatcher>,
        stop: Arc<AtomicBool>,
        join: JoinHandle<()>,
    }

    impl UiThread {
        /// 启动后台线程，并在线程内部构造登记表。
        ///
        /// 登记表必须在线程里创建 —— 它不是 `Send`，无法从外面搬进去，
        /// 这正好验证了"对象不跨线程"这条约束。
        fn spawn<F>(build: F) -> Self
        where
            F: FnOnce() -> FakeHost + Send + 'static,
        {
            let dispatcher = Arc::new(QueueDispatcher::new());
            let stop = Arc::new(AtomicBool::new(false));
            let owned = Arc::clone(&dispatcher);
            let flag = Arc::clone(&stop);
            let join = std::thread::spawn(move || {
                let _ = owned.ui_thread.set(std::thread::current().id());
                let mut host = build();
                owned.run(&mut host, &flag);
            });
            Self {
                dispatcher,
                stop,
                join,
            }
        }

        fn as_dispatcher(&self) -> Arc<dyn UiDispatcher> {
            Arc::clone(&self.dispatcher) as Arc<dyn UiDispatcher>
        }

        fn shutdown(self) {
            self.stop.store(true, Ordering::Release);
            self.dispatcher.wake.notify_all();
            let _ = self.join.join();
        }
    }

    #[test]
    fn handle_dispatch_reaches_object_on_ui_thread() {
        let shows = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&shows);
        let ui = UiThread::spawn(move || {
            let mut host = FakeHost::new();
            host.surfaces.push(Some(Box::new(FakeSurface {
                shows: counter,
                visible: false,
            })));
            host
        });

        // 本线程是"后台线程"，句柄调用必须被投递到 UI 线程执行
        let handle = SurfaceHandle::new(SurfaceId(0), ui.as_dispatcher());
        let shown = handle.show();
        assert!(shown.is_ok(), "投递应成功: {shown:?}");
        assert_eq!(
            shows.load(Ordering::SeqCst),
            1,
            "任务应在 UI 线程被执行一次"
        );

        let bounds = handle.bounds();
        assert!(bounds.is_ok(), "同步读取应返回结果: {bounds:?}");
        if let Ok(rect) = bounds {
            assert_eq!(rect.h, 20);
        }

        ui.shutdown();
    }

    #[test]
    fn handle_call_from_ui_thread_is_rejected() {
        // 把 UI 线程记为当前线程：任务会在"自己线程"上投递，必须直接拒绝而不是死锁
        let dispatcher = QueueDispatcher::new();
        let _ = dispatcher.ui_thread.set(std::thread::current().id());
        let dispatcher: Arc<dyn UiDispatcher> = Arc::new(dispatcher);

        let result = SurfaceHandle::new(SurfaceId(0), dispatcher).show();
        assert!(
            matches!(result, Err(Error::InvalidState(_))),
            "UI 线程同步调用应被拒绝: {result:?}"
        );
    }

    #[test]
    fn unknown_id_reports_invalid_state() {
        let ui = UiThread::spawn(FakeHost::new);
        let result = SurfaceHandle::new(SurfaceId(99), ui.as_dispatcher()).is_visible();
        assert!(
            matches!(result, Err(Error::InvalidState(_))),
            "不存在的编号应报 InvalidState: {result:?}"
        );
        ui.shutdown();
    }

    #[test]
    fn appbar_handle_reaches_object_on_ui_thread() {
        let ui = UiThread::spawn(|| {
            let mut host = FakeHost::new();
            host.appbars
                .push(Some(Box::new(FakeAppBar { registered: false })));
            host
        });

        let handle = AppBarHandle::new(AppBarId(0), ui.as_dispatcher());
        let registered = handle.register(Edge::Right, 48);
        assert!(registered.is_ok(), "注册应成功: {registered:?}");

        let state = handle.is_registered();
        assert!(state.is_ok(), "查询应成功: {state:?}");
        if let Ok(flag) = state {
            assert!(flag, "注册后应为已注册状态");
        }

        ui.shutdown();
    }

    #[test]
    fn handles_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<SurfaceHandle>();
        assert_send_sync::<AppBarHandle>();
    }
}
