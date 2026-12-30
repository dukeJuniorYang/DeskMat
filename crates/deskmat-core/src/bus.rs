//! 模块间事件总线。
//!
//! 模块之间不允许直接持有彼此的引用，所有跨模块通知都走总线。
//! 这样任意一个模块被替换或删除，其他模块不需要改代码。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// 单个订阅者队列的上限（F4.1）。
///
/// 超过上限时按"丢弃最旧"策略淘汰，避免慢消费者把宿主内存拖垮（F4.2）。
pub const EVENT_QUEUE_CAPACITY: usize = 1024;

/// 插件被点击的负载。
///
/// 刻意不用裸字符串：事件携带的字段在类型上固定，订阅方按字段读取，
/// 避免在跨模块边界上传无 schema 的 `String`（A3.2）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PluginActivated {
    /// 被点击插件的标识。
    pub plugin_id: String,
}

impl PluginActivated {
    /// 用插件标识构造负载。
    pub fn new(plugin_id: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
        }
    }
}

/// 插件请求显示预览的负载。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PluginPreviewRequested {
    /// 请求预览的插件标识。
    pub plugin_id: String,
}

impl PluginPreviewRequested {
    /// 用插件标识构造负载。
    pub fn new(plugin_id: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
        }
    }
}

/// 自定义事件负载（供插件与宿主扩展事件使用）。
///
/// `name` 是事件名，`body` 是序列化后的正文；正文由发布方与订阅方按各自
/// schema 自解释，core 不做反序列化。裸字符串只允许出现在这个信封内，
/// 不允许直接作为 [`AppEvent`] 变体传递（A3.2）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CustomEvent {
    /// 自定义事件名。
    pub name: String,
    /// 序列化后的事件正文。
    pub body: String,
}

impl CustomEvent {
    /// 用事件名与正文构造负载。
    pub fn new(name: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            body: body.into(),
        }
    }
}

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
    PluginActivated(PluginActivated),
    /// 某个插件请求显示预览。
    PluginPreviewRequested(PluginPreviewRequested),
    /// 某个插件的周期任务到点，定向触发其 `on_tick` 钩子。
    PluginTicked(PluginActivated),
    /// 自定义事件，供插件使用。
    Custom(CustomEvent),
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

/// 单个订阅者的有界队列。
struct SubscriberQueue {
    queue: Mutex<VecDeque<AppEvent>>,
    /// 因超上限被丢弃的事件总数。
    dropped: AtomicUsize,
}

impl SubscriberQueue {
    fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::with_capacity(EVENT_QUEUE_CAPACITY)),
            dropped: AtomicUsize::new(0),
        }
    }

    /// 追加一个事件；达到上限时先丢弃最旧事件。
    fn push(&self, event: AppEvent) {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if queue.len() >= EVENT_QUEUE_CAPACITY {
            queue.pop_front();
            self.dropped.fetch_add(1, Ordering::Release);
        }
        queue.push_back(event);
    }

    fn pop(&self) -> Option<AppEvent> {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
    }

    fn dropped(&self) -> usize {
        self.dropped.load(Ordering::Acquire)
    }
}

/// 基于有界队列的事件总线。
///
/// 多消费者：每次 [`EventBus::subscribe`] 都会得到一个独立队列。
///
/// ## 顺序保证（F5.1）
///
/// - **同一订阅者**：事件按 `publish` 调用顺序 FIFO 到达，不重排、不丢序；
/// - **跨订阅者**：各队列独立，互不阻塞、互不丢事件；**不保证**两个订阅者之间的相对先后；
/// - **多线程发布**：`Mutex` 串行化发送动作，但不保证跨线程事件的全局到达顺序。
///
/// ## 背压策略（F4.1 / F4.2）
///
/// 每个队列上限 [`EVENT_QUEUE_CAPACITY`]；超过上限时**丢弃最旧**事件并累计丢弃计数，
/// 慢消费者只会让自己的旧事件被淘汰，不会让宿主内存无限增长。
pub struct EventBus {
    subscribers: Mutex<Vec<Weak<SubscriberQueue>>>,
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
            subscribers: Mutex::new(Vec::new()),
        }
    }

    /// 创建一个新的订阅队列。
    ///
    /// 返回的订阅者是 [`EventSubscriber`] 的具体实现，外部按 trait 使用，
    /// 不需要引用具体类型。
    pub fn subscribe(&self) -> Box<dyn EventSubscriber> {
        let queue = Arc::new(SubscriberQueue::new());
        self.subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(Arc::downgrade(&queue));
        Box::new(BoundedSubscriber { queue })
    }

    /// 所有存活订阅者累计被丢弃的事件数（供日志记录，F4.1）。
    pub fn dropped_count(&self) -> usize {
        let guard = self
            .subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard
            .iter()
            .filter_map(|weak| weak.upgrade())
            .map(|queue| queue.dropped())
            .sum()
    }

    /// 当前存活订阅者数量（测试与诊断用）。
    pub fn subscriber_count(&self) -> usize {
        self.subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|weak| weak.upgrade().is_some())
            .count()
    }
}

impl EventPublisher for EventBus {
    fn publish(&self, event: AppEvent) {
        let mut guard = self
            .subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 订阅者已释放时回收失效弱引用；存活者逐个入队。
        guard.retain(|weak| match weak.upgrade() {
            Some(queue) => {
                queue.push(event.clone());
                true
            }
            None => false,
        });
    }
}

/// 有界队列实现的事件订阅者。
///
/// 仅作为 [`EventBus::subscribe`] 的返回类型存在，不对外公开名称。
struct BoundedSubscriber {
    queue: Arc<SubscriberQueue>,
}

impl EventSubscriber for BoundedSubscriber {
    fn try_recv(&mut self) -> Option<AppEvent> {
        self.queue.pop()
    }
}
