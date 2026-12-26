//! 模块间事件总线。
//!
//! 模块之间不允许直接持有彼此的引用，所有跨模块通知都走总线。
//! 这样任意一个模块被替换或删除，其他模块不需要改代码。

use std::sync::mpsc::{Receiver, Sender};

/// 应用级事件。
///
/// 标记 `#[non_exhaustive]`：事件目录会随功能扩展，订阅方必须保留 `_` 分支。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AppEvent {
    /// 系统主题发生变化。
    ThemeChanged,
    /// 显示器配置或 DPI 发生变化。
    DisplayChanged,
    /// 用户请求退出。
    QuitRequested,
    /// 某个插件被点击。
    PluginActivated(String),
    /// 某个插件请求显示预览。
    PluginPreviewRequested(String),
    /// 自定义事件，供插件使用。
    Custom(String),
}

/// 事件订阅者。
pub trait EventSubscriber: Send {
    /// 尝试取出一个事件；无事件时立即返回 `None`（非阻塞）。
    fn try_recv(&mut self) -> Option<AppEvent>;
}

/// 事件发布者。
pub trait EventPublisher: Send + Sync {
    /// 发布一个事件。
    fn publish(&self, event: AppEvent);
}

/// 基于标准库通道的事件总线。
///
/// 单生产者语义、多消费者：每次 [`EventBus::subscribe`] 都会得到一个独立队列。
///
/// ## 顺序保证（F5.1）
///
/// - **同一订阅者**：事件按 `publish` 调用顺序 FIFO 到达，不重排、不丢序；
/// - **跨订阅者**：各队列独立，互不阻塞、互不丢事件；**不保证**两个订阅者之间的相对先后；
/// - **多线程发布**：`Mutex` 串行化发送动作，但不保证跨线程事件的全局到达顺序。
pub struct EventBus {
    senders: std::sync::Mutex<Vec<Sender<AppEvent>>>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    /// 创建总线。
    pub fn new() -> Self {
        Self {
            senders: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// 创建一个新的订阅队列。
    ///
    /// 返回的订阅者是 [`EventSubscriber`] 的具体实现，外部按 trait 使用，
    /// 不需要引用具体类型。
    pub fn subscribe(&self) -> Box<dyn EventSubscriber> {
        let (tx, rx) = std::sync::mpsc::channel();
        // 锁中毒时恢复内部数据，避免单次 panic 导致总线永久不可用。
        self.senders
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(tx);
        Box::new(MpscSubscriber { rx })
    }
}

impl EventPublisher for EventBus {
    fn publish(&self, event: AppEvent) {
        let mut guard = self
            .senders
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 订阅者已全部释放时，移除失效的 sender，避免无限增长。
        guard.retain(|tx| tx.send(event.clone()).is_ok());
    }
}

/// 标准库通道实现的事件订阅者。
///
/// 仅作为 [`EventBus::subscribe`] 的返回类型存在，不对外公开名称。
struct MpscSubscriber {
    rx: Receiver<AppEvent>,
}

impl EventSubscriber for MpscSubscriber {
    fn try_recv(&mut self) -> Option<AppEvent> {
        self.rx.try_recv().ok()
    }
}
