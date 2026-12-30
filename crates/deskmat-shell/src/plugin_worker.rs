//! 插件钩子独占工作线程（ADR-0008 方案 B）。
//!
//! 每个已挂载适配器由一个独占工作线程持有：钩子命令经 mpsc channel 投递，工作线程
//! 独占 `&mut` 访问适配器执行，结果经 oneshot 通道回传。core [`Plugin`] trait 签名保持
//! `&mut self` 不变，适配器与上下文不要求实现 `Sync`——可变访问封闭在独占线程内。
//!
//! 线程归属（ADR-0003 / ADR-0008 §4.3）：worker 为非 UI 后台线程，钩子执行与 host 回调
//! 都在该线程内发生；落界面只能经 `UiDispatcher` 回投 UI 线程。关闭时投递 [`WorkerCommand::Shutdown`]
//! 并 join，析构兜底防止线程泄漏。

use std::any::Any;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use deskmat_core::bus::AppEvent;
use deskmat_core::config::ConfigChange;
use deskmat_core::error::Error;
use deskmat_core::plugin::{Plugin, HOOK_TIMEOUT};
use deskmat_core::Result;

use crate::plugin_context::NullPluginContext;

/// 单次钩子调用的回传结果。
type HookOutcome = Result<()>;

/// 探查闭包：在 worker 线程内访问适配器，回传装箱结果（测试 / 诊断观察用）。
type Probe = Box<dyn FnOnce(&mut dyn Plugin) -> Box<dyn Any + Send> + Send>;

/// 派发到工作线程的命令；每条可回传命令携带一个 oneshot 回传通道。
enum WorkerCommand {
    /// 激活适配器，回传激活结果。
    Activate { reply: Sender<HookOutcome> },
    /// 停用适配器，回传停用结果。
    Deactivate { reply: Sender<HookOutcome> },
    /// 类型化事件钩子。
    OnEvent {
        event: AppEvent,
        reply: Sender<HookOutcome>,
    },
    /// 挂起钩子。
    OnSuspend { reply: Sender<HookOutcome> },
    /// 恢复钩子。
    OnResume { reply: Sender<HookOutcome> },
    /// 配置变更钩子。
    OnConfigChanged {
        change: ConfigChange,
        reply: Sender<HookOutcome>,
    },
    /// 主题切换钩子。
    OnThemeChanged { reply: Sender<HookOutcome> },
    /// 周期任务钩子。
    OnTick { reply: Sender<HookOutcome> },
    /// 探查命令：闭包在 worker 线程内访问适配器，回传装箱快照。
    Inspect {
        probe: Probe,
        reply: Sender<Box<dyn Any + Send>>,
    },
    /// 停止工作线程并退出循环。
    Shutdown,
}

/// 单插件独占工作线程：持有适配器句柄与线程 join 句柄。
pub(crate) struct PluginWorker {
    tx: Sender<WorkerCommand>,
    handle: Option<JoinHandle<()>>,
}

impl PluginWorker {
    /// 派生独占线程持有适配器；返回的 worker 接管线程生命周期。
    ///
    /// 挂载装配（`attach_context`）由调用方在移交线程前完成；本构造只负责把适配器
    /// 移入独占线程。
    pub(crate) fn spawn(adapter: Box<dyn Plugin>) -> Result<Self> {
        let (tx, rx) = mpsc::channel::<WorkerCommand>();
        let handle = thread::Builder::new()
            .name("deskmat-plugin-worker".to_string())
            .spawn(move || worker_loop(adapter, rx))
            .map_err(|err| Error::Platform(format!("启动插件工作线程失败: {err}")))?;
        Ok(Self {
            tx,
            handle: Some(handle),
        })
    }

    /// 投递激活命令并等待回传。
    pub(crate) fn activate(&self) -> Result<()> {
        Self::wait(self.dispatch(|reply| WorkerCommand::Activate { reply })?)
    }

    /// 投递停用命令并等待回传。
    #[allow(dead_code)] // 测试与单目标编排接缝；批量派发走 dispatch_*
    pub(crate) fn deactivate(&self) -> Result<()> {
        Self::wait(self.dispatch(|reply| WorkerCommand::Deactivate { reply })?)
    }

    /// 投递类型化事件命令并等待回传。
    pub(crate) fn on_app_event(&self, event: AppEvent) -> Result<()> {
        Self::wait(self.dispatch(|reply| WorkerCommand::OnEvent { event, reply })?)
    }

    /// 投递挂起命令并等待回传。
    #[allow(dead_code)] // 测试与单目标编排接缝；批量派发走 dispatch_*
    pub(crate) fn on_suspend(&self) -> Result<()> {
        Self::wait(self.dispatch(|reply| WorkerCommand::OnSuspend { reply })?)
    }

    /// 投递恢复命令并等待回传。
    #[allow(dead_code)] // 测试与单目标编排接缝；批量派发走 dispatch_*
    pub(crate) fn on_resume(&self) -> Result<()> {
        Self::wait(self.dispatch(|reply| WorkerCommand::OnResume { reply })?)
    }

    /// 投递配置变更命令并等待回传。
    #[allow(dead_code)] // 测试与单目标编排接缝；批量派发走 dispatch_*
    pub(crate) fn on_config_changed(&self, change: ConfigChange) -> Result<()> {
        Self::wait(self.dispatch(|reply| WorkerCommand::OnConfigChanged { change, reply })?)
    }

    /// 投递主题切换命令并等待回传。
    #[allow(dead_code)] // 测试与单目标编排接缝；批量派发走 dispatch_*
    pub(crate) fn on_theme_changed(&self) -> Result<()> {
        Self::wait(self.dispatch(|reply| WorkerCommand::OnThemeChanged { reply })?)
    }

    /// 投递周期任务命令并等待回传。
    pub(crate) fn on_tick(&self) -> Result<()> {
        Self::wait(self.dispatch(|reply| WorkerCommand::OnTick { reply })?)
    }

    /// 投递激活命令，取回回传通道（不阻塞等待）。
    ///
    /// 批量派发先把命令全量投出、收集各 worker 回传通道，再统一等待回传（ADR-0008 B2.2）。
    pub(crate) fn dispatch_activate(&self) -> Result<Receiver<HookOutcome>> {
        self.dispatch(|reply| WorkerCommand::Activate { reply })
    }

    /// 投递停用命令，取回回传通道（不阻塞等待）。
    pub(crate) fn dispatch_deactivate(&self) -> Result<Receiver<HookOutcome>> {
        self.dispatch(|reply| WorkerCommand::Deactivate { reply })
    }

    /// 投递类型化事件命令，取回回传通道（不阻塞等待）。
    pub(crate) fn dispatch_on_event(&self, event: AppEvent) -> Result<Receiver<HookOutcome>> {
        self.dispatch(|reply| WorkerCommand::OnEvent { event, reply })
    }

    /// 投递挂起命令，取回回传通道（不阻塞等待）。
    pub(crate) fn dispatch_on_suspend(&self) -> Result<Receiver<HookOutcome>> {
        self.dispatch(|reply| WorkerCommand::OnSuspend { reply })
    }

    /// 投递恢复命令，取回回传通道（不阻塞等待）。
    pub(crate) fn dispatch_on_resume(&self) -> Result<Receiver<HookOutcome>> {
        self.dispatch(|reply| WorkerCommand::OnResume { reply })
    }

    /// 投递配置变更命令，取回回传通道（不阻塞等待）。
    pub(crate) fn dispatch_on_config_changed(
        &self,
        change: ConfigChange,
    ) -> Result<Receiver<HookOutcome>> {
        self.dispatch(|reply| WorkerCommand::OnConfigChanged { change, reply })
    }

    /// 投递主题切换命令，取回回传通道（不阻塞等待）。
    pub(crate) fn dispatch_on_theme_changed(&self) -> Result<Receiver<HookOutcome>> {
        self.dispatch(|reply| WorkerCommand::OnThemeChanged { reply })
    }

    /// 在 worker 线程内对适配器执行探查闭包并回传 owned 结果。
    ///
    /// 适配器移入 worker 后外部不可达；测试与诊断观察经此命令把闭包投递到独占线程内，
    /// 在那里完成下转型与状态收集，再把 owned 快照回传主线程。闭包与结果都要求 `Send`。
    ///
    /// 测试观察接缝：仅注册表测试辅助在 `cfg(test)` 路径调用，生产构建不可达，故豁免死代码。
    #[allow(dead_code)]
    pub(crate) fn inspect<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut dyn Plugin) -> T + Send + 'static,
        T: Send + 'static,
    {
        let probe: Probe = Box::new(move |adapter| Box::new(f(adapter)));
        let (reply_tx, reply_rx) = mpsc::channel::<Box<dyn Any + Send>>();
        self.tx
            .send(WorkerCommand::Inspect {
                probe,
                reply: reply_tx,
            })
            .map_err(|err| Error::InvalidState(format!("插件工作线程已退出: {err}")))?;
        let boxed = reply_rx
            .recv_timeout(HOOK_TIMEOUT)
            .map_err(|err| Error::Timeout(format!("等待插件探查结果超时: {err}")))?;
        let boxed = boxed
            .downcast::<T>()
            .map_err(|_| Error::InvalidState("插件探查结果类型不匹配".into()))?;
        Ok(*boxed)
    }

    /// 停止工作线程：投递关闭命令并 join；重复调用幂等。
    ///
    /// 线程已退出或 join 异常时仅记录告警，不向上抛出；未被消费的待处理命令随进程丢弃，
    /// 与 ADR-0003 关闭回收口径一致。
    pub(crate) fn shutdown(&mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        let _ = self.tx.send(WorkerCommand::Shutdown);
        let joined = handle.join();
        if joined.is_err() {
            tracing::warn!("插件工作线程异常退出");
        }
    }

    /// 投递命令，取回回传通道；投递失败归为无效状态。
    fn dispatch<F>(&self, build: F) -> Result<Receiver<HookOutcome>>
    where
        F: FnOnce(Sender<HookOutcome>) -> WorkerCommand,
    {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(build(reply_tx))
            .map_err(|err| Error::InvalidState(format!("插件工作线程已退出: {err}")))?;
        Ok(reply_rx)
    }

    /// 等待回传通道结果；等待超时归为超时错误。
    pub(crate) fn wait(receiver: Receiver<HookOutcome>) -> Result<()> {
        receiver
            .recv_timeout(HOOK_TIMEOUT)
            .map_err(|err| Error::Timeout(format!("等待插件钩子结果超时: {err}")))?
    }
}

impl Drop for PluginWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 工作线程主循环：独占持有适配器，逐条执行命令并回传结果。
fn worker_loop(mut adapter: Box<dyn Plugin>, rx: mpsc::Receiver<WorkerCommand>) {
    let mut activation_ctx = NullPluginContext::new();
    while let Ok(command) = rx.recv() {
        match command {
            WorkerCommand::Activate { reply } => {
                let _ = reply.send(adapter.activate(&mut activation_ctx));
            }
            WorkerCommand::Deactivate { reply } => {
                let _ = reply.send(adapter.deactivate());
            }
            WorkerCommand::OnEvent { event, reply } => {
                let _ = reply.send(adapter.on_app_event(&event));
            }
            WorkerCommand::OnSuspend { reply } => {
                let _ = reply.send(adapter.on_suspend());
            }
            WorkerCommand::OnResume { reply } => {
                let _ = reply.send(adapter.on_resume());
            }
            WorkerCommand::OnConfigChanged { change, reply } => {
                let _ = reply.send(adapter.on_config_changed(&change));
            }
            WorkerCommand::OnThemeChanged { reply } => {
                let _ = reply.send(adapter.on_theme_changed());
            }
            WorkerCommand::OnTick { reply } => {
                let _ = reply.send(adapter.on_tick());
            }
            WorkerCommand::Inspect { probe, reply } => {
                let outcome = probe(&mut *adapter);
                let _ = reply.send(outcome);
            }
            WorkerCommand::Shutdown => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmat_core::bus::AppEvent;
    use deskmat_core::config::ConfigChange;
    use deskmat_core::plugin::{Manifest, PluginContext};
    use std::any::Any;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// 各钩子计数共享句柄；原子计数可在 worker 线程与主线程之间共享。
    #[derive(Default)]
    struct Counters {
        activates: AtomicUsize,
        deactivates: AtomicUsize,
        suspends: AtomicUsize,
        resumes: AtomicUsize,
        config_changes: AtomicUsize,
        theme_changes: AtomicUsize,
        ticks: AtomicUsize,
        events: AtomicUsize,
    }

    /// 计数替身：各钩子计数经共享 [`Counters`] 暴露给主线程断言。
    struct CountingPlugin {
        manifest: Manifest,
        counters: Arc<Counters>,
    }

    impl CountingPlugin {
        fn new(counters: Arc<Counters>) -> Self {
            Self {
                manifest: Manifest::new("clock", "时钟", "1.0.0", "icon.png"),
                counters,
            }
        }
    }

    impl Plugin for CountingPlugin {
        fn manifest(&self) -> &Manifest {
            &self.manifest
        }

        fn activate(&mut self, _ctx: &mut dyn PluginContext) -> Result<()> {
            self.counters.activates.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn deactivate(&mut self) -> Result<()> {
            self.counters.deactivates.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn on_app_event(&mut self, _event: &AppEvent) -> Result<()> {
            self.counters.events.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn on_suspend(&mut self) -> Result<()> {
            self.counters.suspends.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn on_resume(&mut self) -> Result<()> {
            self.counters.resumes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn on_config_changed(&mut self, _change: &ConfigChange) -> Result<()> {
            self.counters.config_changes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn on_theme_changed(&mut self) -> Result<()> {
            self.counters.theme_changes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn on_tick(&mut self) -> Result<()> {
            self.counters.ticks.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn as_any(&mut self) -> &mut dyn Any {
            self
        }
    }

    /// 构造全零计数的替身与其共享句柄。
    fn counting() -> (CountingPlugin, Arc<Counters>) {
        let counters = Arc::new(Counters::default());
        let plugin = CountingPlugin::new(Arc::clone(&counters));
        (plugin, counters)
    }

    #[test]
    fn activate_and_deactivate_run_on_worker_thread() {
        let (plugin, counters) = counting();
        let Ok(mut worker) = PluginWorker::spawn(Box::new(plugin)) else {
            return;
        };

        let activate_result = worker.activate();
        let deactivate_result = worker.deactivate();
        worker.shutdown();

        assert!(activate_result.is_ok());
        assert!(deactivate_result.is_ok());
        assert_eq!(counters.activates.load(Ordering::SeqCst), 1);
        assert_eq!(counters.deactivates.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn lifecycle_and_event_hooks_routed_to_worker() {
        let (plugin, counters) = counting();
        let Ok(mut worker) = PluginWorker::spawn(Box::new(plugin)) else {
            return;
        };

        let change =
            ConfigChange::new("theme", Some("dark".to_string()), Some("light".to_string()));
        let results = [
            worker.on_suspend(),
            worker.on_resume(),
            worker.on_config_changed(change),
            worker.on_theme_changed(),
            worker.on_tick(),
            worker.on_app_event(AppEvent::ThemeChanged),
        ];
        worker.shutdown();

        assert!(results.iter().all(Result::is_ok));
        assert_eq!(counters.suspends.load(Ordering::SeqCst), 1);
        assert_eq!(counters.resumes.load(Ordering::SeqCst), 1);
        assert_eq!(counters.config_changes.load(Ordering::SeqCst), 1);
        assert_eq!(counters.theme_changes.load(Ordering::SeqCst), 1);
        assert_eq!(counters.ticks.load(Ordering::SeqCst), 1);
        assert_eq!(counters.events.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn guest_error_is_relayed_back_to_caller() {
        struct FailingPlugin {
            manifest: Manifest,
        }
        impl Plugin for FailingPlugin {
            fn manifest(&self) -> &Manifest {
                &self.manifest
            }
            fn activate(&mut self, _ctx: &mut dyn PluginContext) -> Result<()> {
                Err(Error::InvalidArgument("模拟激活失败".into()))
            }
            fn deactivate(&mut self) -> Result<()> {
                Ok(())
            }
            fn as_any(&mut self) -> &mut dyn Any {
                self
            }
        }

        let Ok(mut worker) = PluginWorker::spawn(Box::new(FailingPlugin {
            manifest: Manifest::new("fail", "失败", "1.0.0", "icon.png"),
        })) else {
            return;
        };
        let result = worker.activate();
        worker.shutdown();

        assert!(result.is_err());
    }

    #[test]
    fn invoke_after_shutdown_reports_invalid_state() {
        let (plugin, ..) = counting();
        let Ok(mut worker) = PluginWorker::spawn(Box::new(plugin)) else {
            return;
        };
        worker.shutdown();

        let result = worker.activate();
        assert!(matches!(result, Err(Error::InvalidState(_))));
    }
}
