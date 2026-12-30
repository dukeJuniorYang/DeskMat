//! 单钩子墙钟看门狗（C3.2）。
//!
//! 每次 guest 钩子调用旁派生一个短期看门狗线程：按 [`RuntimeLimits::hook_timeout`]
//! 墙钟预算等待；预算到期仍未返回，就触发中断闭包（运行时为推进引擎 epoch，把卡死实例
//! 在下一个检查点中断为 [`Trap::Interrupt`]，由 `classify_call` 归类为超时）。钩子
//! 正常返回后，RAII guard 取消看门狗线程并 join。
//!
//! 与燃料 / epoch 的分工：燃料约束确定性执行步数，看门狗覆盖墙钟口径（guest 阻塞在
//! 宿主调用、等待等不耗燃料的停留）。当前派发在注册表串行单线程内，同一时刻同一引擎
//! 只有一个实例在跑，推进 epoch 不会误伤其他实例；未来并发派发（F3）需改为每实例
//! 独立引擎或按 Store 的中断通路。
//!
//! [`RuntimeLimits::hook_timeout`]: crate::RuntimeLimits::hook_timeout
//! [`Trap::Interrupt`]: wasmtime::Trap::Interrupt

use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// 墙钟到期触发的中断闭包：运行时注入推进 epoch 的动作，测试注入计数替身。
pub(crate) type Interrupt = Arc<dyn Fn() + Send + Sync>;

/// RAII 看门狗守卫：drop 时取消后台线程并等待其退出。
pub(crate) struct Watchdog {
    cancel: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl Watchdog {
    /// 派生看门狗线程，按 `timeout` 墙钟预算等待；到期调用 `interrupt`。
    ///
    /// 线程派生失败时返回空操作守卫（不影响钩子主路径）。
    pub(crate) fn arm(interrupt: Interrupt, timeout: Duration) -> Self {
        let (tx, rx) = mpsc::channel::<()>();
        let handle = std::thread::Builder::new()
            .name("deskmat-watchdog".to_string())
            .spawn(move || match rx.recv_timeout(timeout) {
                Ok(()) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => interrupt(),
                Err(mpsc::RecvTimeoutError::Disconnected) => {}
            })
            .ok();
        Self {
            cancel: Some(tx),
            handle,
        }
    }

    fn cancel_and_join(&mut self) {
        // 断开发送端，唤醒仍在等待的看门狗线程；无线程时为空操作。
        self.cancel.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.cancel_and_join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn cancel_before_timeout_does_not_fire() {
        let fired = Arc::new(AtomicUsize::new(0));
        let interrupt: Interrupt = {
            let fired = Arc::clone(&fired);
            Arc::new(move || {
                fired.fetch_add(1, Ordering::SeqCst);
            })
        };
        let guard = Watchdog::arm(interrupt, Duration::from_millis(150));
        drop(guard);
        // 跨过预算点后再断言：看门狗已取消，不应再触发中断。
        std::thread::sleep(Duration::from_millis(220));
        assert_eq!(
            fired.load(Ordering::SeqCst),
            0,
            "提前取消的看门狗不得触发中断"
        );
    }

    #[test]
    fn fires_after_timeout() {
        let fired = Arc::new(AtomicUsize::new(0));
        let interrupt: Interrupt = {
            let fired = Arc::clone(&fired);
            Arc::new(move || {
                fired.fetch_add(1, Ordering::SeqCst);
            })
        };
        let guard = Watchdog::arm(interrupt, Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(220));
        assert_eq!(
            fired.load(Ordering::SeqCst),
            1,
            "墙钟预算到期应触发一次中断"
        );
        drop(guard);
    }
}
