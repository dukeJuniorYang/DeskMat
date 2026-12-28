//! 配置变更后台订阅泵（对应 D4.1 / F3.2 的线程归属规则）。
//!
//! [`deskmat_core::config::ConfigChangeSubscriber`] 只提供非阻塞 `try_recv`，因此这里
//! 用独立后台线程按 [`CONFIG_PUMP_POLL_INTERVAL`] 轮询订阅队列，把变更写入共享
//! [`ConfigInbox`]，再经 [`UiDispatcher::post`] 唤醒消息循环。实际插件钩子派发仍在 UI
//! 线程完成：后台线程不触碰窗口对象与插件适配器（ADR-0003）。

use deskmat_core::config::{ConfigChange, ConfigChangeSubscriber};
use deskmat_core::dispatch::UiDispatcher;
use deskmat_core::error::{Error, Result};
use std::collections::VecDeque;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// 后台轮询订阅队列的间隔；决定变更从写入到进入 UI 收件箱的轮询粒度。
pub const CONFIG_PUMP_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// UI 线程与后台订阅泵线程共享的配置变更收件箱。
#[derive(Debug, Default)]
pub struct ConfigInbox {
    queue: Mutex<VecDeque<ConfigChange>>,
}

impl ConfigInbox {
    /// 创建空收件箱。
    pub fn new() -> Self {
        Self::default()
    }

    /// 追加一条配置变更；后台泵线程按订阅顺序写入，测试可直接注入。
    pub fn push(&self, change: ConfigChange) {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(change);
    }

    /// UI 线程一次性取走当前全部待派发变更（FIFO）。
    pub fn drain(&self) -> Vec<ConfigChange> {
        let mut guard = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.drain(..).collect()
    }

    /// 当前待派发变更数量。
    #[allow(dead_code)] // 测试断言收件箱排空；运行时按 drain 排空
    pub fn len(&self) -> usize {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

/// 持有后台订阅线程与停止信号的配置泵。
///
/// `shutdown` / `Drop` 会发送停止信号并 join 线程；线程在阻塞等待中使用超时轮询，
/// 所以停止延迟最多为 [`CONFIG_PUMP_POLL_INTERVAL`]，不会无上限拖住 UI 关闭路径。
pub struct ConfigPump {
    stop: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl ConfigPump {
    /// 启动后台订阅泵线程。
    ///
    /// `subscriber` 被移入后台线程；变更写入 `inbox` 后通过 `dispatcher.post` 投递一个
    /// 空唤醒任务，让阻塞在 `GetMessageW` 的 UI 线程尽快醒来并排空收件箱。
    pub fn start(
        mut subscriber: Box<dyn ConfigChangeSubscriber>,
        dispatcher: Arc<dyn UiDispatcher>,
        inbox: Arc<ConfigInbox>,
    ) -> Result<Self> {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let handle = thread::Builder::new()
            .name("deskmat-config-pump".into())
            .spawn(move || loop {
                let mut drained = false;
                while let Some(change) = subscriber.try_recv() {
                    inbox.push(change);
                    drained = true;
                }
                if drained && dispatcher.post(Box::new(|_| {})).is_err() {
                    // 窗口已销毁或投递器已 detach：停止泵线程，剩余变更随退出丢弃。
                    break;
                }
                match stop_rx.recv_timeout(CONFIG_PUMP_POLL_INTERVAL) {
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            })
            .map_err(|err| Error::Platform(format!("启动配置订阅泵线程失败: {err}")))?;
        Ok(Self {
            stop: Some(stop_tx),
            handle: Some(handle),
        })
    }

    /// 停止后台线程并等待其退出；重复调用幂等。
    pub fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(handle) = self.handle.take() {
            if handle.join().is_err() {
                tracing::warn!("配置订阅泵线程异常退出");
            }
        }
    }
}

impl Drop for ConfigPump {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let Ok(mut pump) = ConfigPump::start(
            store.subscribe(),
            Arc::clone(&dispatcher),
            Arc::clone(&inbox),
        ) else {
            return;
        };

        let mut host = FakeUiHost::new();
        let mut changes = Vec::new();
        assert!(store.set("theme_mode", "dark".to_string()).is_ok());
        assert!(store.set("language", "zh".to_string()).is_ok());
        let ready = wait_until(Duration::from_secs(1), || {
            let _ = dispatcher.drain(&mut host);
            changes.extend(inbox.drain());
            changes.len() == 2
        });
        pump.shutdown();

        assert!(ready, "配置变更应在 1 秒内进入收件箱: {changes:?}");
        let keys: Vec<&str> = changes.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["theme_mode", "language"]);
        assert_eq!(changes[0].new_value.as_deref(), Some("dark"));
        assert_eq!(changes[1].new_value.as_deref(), Some("zh"));
        assert_eq!(inbox.len(), 0, "UI 排空后收件箱应为空");
    }

    #[test]
    fn shutdown_stops_pump_and_promptly_joins() {
        let store = FakeConfigStore::new();
        let dispatcher: Arc<dyn UiDispatcher> = Arc::new(FakeUiDispatcher::new());
        let inbox = Arc::new(ConfigInbox::new());
        let Ok(mut pump) = ConfigPump::start(
            store.subscribe(),
            Arc::clone(&dispatcher),
            Arc::clone(&inbox),
        ) else {
            return;
        };

        let start = Instant::now();
        pump.shutdown();
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "停止并 join 配置泵不应阻塞超过 1 秒: {:?}",
            start.elapsed()
        );
        pump.shutdown();
    }
}
