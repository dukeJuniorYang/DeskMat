//! 配置变更后台订阅泵（对应 D4.1 / F3.2 的线程归属规则）。
//!
//! [`deskmat_core::config::ConfigChangeSubscriber`] 只提供非阻塞 `try_recv`，因此这里
//! 通过 [`BackgroundRegistry`] 登记一个独立后台任务，按 [`CONFIG_PUMP_POLL_INTERVAL`]
//! 轮询订阅队列，把变更写入共享 [`ConfigInbox`]，再经 [`UiDispatcher::post`] 唤醒消息
//! 循环。实际插件钩子派发仍在 UI 线程完成：后台线程不触碰窗口对象与插件适配器
//! （ADR-0003）。关闭时由注册表的 `cancel_all` / `collect(budget)` 统一取消与超时回收。

use deskmat_core::background::{BackgroundId, BackgroundRegistry, CancellationToken};
use deskmat_core::config::{ConfigChange, ConfigChangeSubscriber};
use deskmat_core::dispatch::UiDispatcher;
use deskmat_core::error::Result;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// 后台轮询订阅队列的间隔；决定变更从写入到进入 UI 收件箱的轮询粒度。
pub const CONFIG_PUMP_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// 配置订阅泵在后台任务注册表中的任务名。
pub const CONFIG_PUMP_TASK_NAME: &str = "config-pump";

/// 收件箱条目：变更记录 + 后台泵观察时刻，用于日志记录排队到派发的延迟。
#[derive(Debug)]
struct InboxEntry {
    change: ConfigChange,
    observed_at: Instant,
}

/// UI 线程与后台订阅泵任务共享的配置变更收件箱。
#[derive(Debug, Default)]
pub struct ConfigInbox {
    queue: Mutex<VecDeque<InboxEntry>>,
}

impl ConfigInbox {
    /// 创建空收件箱。
    pub fn new() -> Self {
        Self::default()
    }

    /// 追加一条配置变更；后台泵任务按订阅顺序写入，测试可直接注入。
    pub fn push(&self, change: ConfigChange) {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(InboxEntry {
                change,
                observed_at: Instant::now(),
            });
    }

    /// UI 线程一次性取走当前全部待派发变更（FIFO）。
    #[cfg(test)]
    pub fn drain(&self) -> Vec<ConfigChange> {
        self.drain_timed()
            .into_iter()
            .map(|(change, _)| change)
            .collect()
    }

    /// UI 线程取走当前全部待派发变更，附带自入箱起等待的时长，供观测日志记录。
    pub(crate) fn drain_timed(&self) -> Vec<(ConfigChange, Duration)> {
        let mut guard = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard
            .drain(..)
            .map(|entry| (entry.change, entry.observed_at.elapsed()))
            .collect()
    }

    /// 当前待派发变更数量（仅测试断言使用）。
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

/// 把配置订阅泵登记进通用后台任务注册表，返回任务标识。
///
/// 任务体轮询 `subscriber` 写入 `inbox`，有新变更时经 `dispatcher.post` 投递一个空
/// 唤醒任务，让阻塞在 `GetMessageW` 的 UI 线程醒来并排空收件箱。取消由注册表的
/// `CancellationToken` 驱动；线程在轮询间隔内按 1ms 分片检查取消信号，使关闭路径能
/// 在预算内快速 join。
pub fn spawn_config_pump(
    registry: &mut dyn BackgroundRegistry,
    subscriber: Box<dyn ConfigChangeSubscriber>,
    dispatcher: Arc<dyn UiDispatcher>,
    inbox: Arc<ConfigInbox>,
) -> Result<BackgroundId> {
    registry.spawn(
        CONFIG_PUMP_TASK_NAME.to_string(),
        Box::new(move |token| config_pump_loop(subscriber, dispatcher, inbox, token)),
    )
}

fn config_pump_loop(
    mut subscriber: Box<dyn ConfigChangeSubscriber>,
    dispatcher: Arc<dyn UiDispatcher>,
    inbox: Arc<ConfigInbox>,
    token: &CancellationToken,
) {
    while !token.is_cancelled() {
        let mut drained = false;
        while let Some(change) = subscriber.try_recv() {
            tracing::info!(
                key = %change.key,
                old_value = ?change.old_value,
                new_value = ?change.new_value,
                "后台配置订阅泵收到变更并投递 UI 收件箱"
            );
            inbox.push(change);
            drained = true;
        }
        if drained && dispatcher.post(Box::new(|_| {})).is_err() {
            // 窗口已销毁或投递器已 detach：停止泵任务，剩余变更随退出丢弃。
            break;
        }
        wait_or_cancel(CONFIG_PUMP_POLL_INTERVAL, token);
    }
}

/// 等待一个轮询周期或取消信号；以 1ms 分片检查令牌，避免关闭时等满整个周期。
fn wait_or_cancel(duration: Duration, token: &CancellationToken) {
    let deadline = Instant::now() + duration;
    while !token.is_cancelled() {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(1)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::background_registry::ThreadBackgroundRegistry;
    use deskmat_core::background::BackgroundOutcome;
    use deskmat_core::config::ConfigStore;
    use deskmat_core::testing::{FakeConfigStore, FakeUiDispatcher, FakeUiHost};
    use std::time::Instant;

    fn wait_until(deadline: Duration, mut ready: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < deadline {
            if ready() {
                return true;
            }
            thread::sleep(Duration::from_millis(2));
        }
        ready()
    }

    #[test]
    fn pump_moves_subscription_changes_to_inbox_and_wakes_ui() {
        let mut store = FakeConfigStore::new();
        let dispatcher: Arc<dyn UiDispatcher> = Arc::new(FakeUiDispatcher::new());
        let inbox = Arc::new(ConfigInbox::new());
        let mut registry = ThreadBackgroundRegistry::new();
        let Ok(id) = spawn_config_pump(
            &mut registry,
            store.subscribe(),
            Arc::clone(&dispatcher),
            Arc::clone(&inbox),
        ) else {
            return;
        };
        assert_eq!(registry.active_count(), 1, "配置泵必须登记为后台任务");

        let mut host = FakeUiHost::new();
        let mut changes = Vec::new();
        assert!(store.set("theme_mode", "dark".to_string()).is_ok());
        assert!(store.set("language", "zh".to_string()).is_ok());
        let ready = wait_until(Duration::from_secs(1), || {
            let _ = dispatcher.drain(&mut host);
            changes.extend(inbox.drain());
            changes.len() == 2
        });
        let report = registry.shutdown(Duration::from_secs(1));

        assert!(ready, "配置变更应在 1 秒内进入收件箱: {changes:?}");
        let keys: Vec<&str> = changes.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["theme_mode", "language"]);
        assert_eq!(changes[0].new_value.as_deref(), Some("dark"));
        assert_eq!(changes[1].new_value.as_deref(), Some("zh"));
        assert_eq!(inbox.len(), 0, "UI 排空后收件箱应为空");
        assert!(report.succeeded, "配置泵应响应取消并在预算内退出");
        assert_eq!(report.records.len(), 1);
        assert_eq!(report.records[0].id, id);
        assert_eq!(
            report.records[0].outcome,
            Some(BackgroundOutcome::Cancelled)
        );
        assert_eq!(registry.active_count(), 0);
    }

    #[test]
    fn registry_reclaims_pump_promptly() {
        let store = FakeConfigStore::new();
        let dispatcher: Arc<dyn UiDispatcher> = Arc::new(FakeUiDispatcher::new());
        let inbox = Arc::new(ConfigInbox::new());
        let mut registry = ThreadBackgroundRegistry::new();
        let Ok(_id) = spawn_config_pump(
            &mut registry,
            store.subscribe(),
            Arc::clone(&dispatcher),
            Arc::clone(&inbox),
        ) else {
            return;
        };

        let start = Instant::now();
        let report = registry.shutdown(Duration::from_secs(1));
        let elapsed = start.elapsed();
        assert!(report.succeeded);
        assert_eq!(report.records.len(), 1);
        assert_eq!(
            report.records[0].outcome,
            Some(BackgroundOutcome::Cancelled)
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "停止并 join 配置泵不应阻塞超过 1 秒: {elapsed:?}"
        );

        let repeated = registry.collect(Duration::from_secs(1));
        assert!(repeated.records.is_empty(), "重复回收必须幂等");
    }
}
