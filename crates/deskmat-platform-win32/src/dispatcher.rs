//! UI 线程投递的 Win32 实现。
//!
//! 对应 [`deskmat_core::dispatch::UiDispatcher`]。
//!
//! 做法：任务进本地队列，再用 `PostMessageW` 发一条私有消息唤醒消息循环；
//! 消息循环每次取消息前调用 [`Win32UiDispatcher::drain`]，在 UI 线程上执行任务。
//! 这样任务永远不会在投递方的线程上跑。

use deskmat_core::dispatch::{UiDispatcher, UiHost, UiJob};
use deskmat_core::error::{Error, Result};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::thread::ThreadId;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// 唤醒消息循环的自定义消息。
///
/// 与 `WM_APPBAR_NOTIFY`（`WM_APP + 1`）错开，避免撞号。
pub const WM_DESKMAT_JOB: u32 = WM_APP + 2;

/// 单次 drain 最多执行的任务数。
///
/// 任务内部再次投递时，靠这个上限保证消息循环不会长期不处理窗口消息。
const MAX_JOBS_PER_DRAIN: usize = 1024;

/// 基于窗口消息循环的 UI 线程投递器。
pub struct Win32UiDispatcher {
    /// 用于唤醒消息循环的窗口；窗口销毁后置空。
    hwnd: AtomicPtr<c_void>,
    /// 创建本投递器的线程，即 UI 线程。
    ui_thread: ThreadId,
    /// 待执行任务队列。锁只保护队列本身，任务在锁外执行。
    queue: Mutex<VecDeque<UiJob>>,
}

impl Win32UiDispatcher {
    /// 为指定窗口创建投递器。**必须在 UI 线程上调用。**
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd: AtomicPtr::new(hwnd.0),
            ui_thread: std::thread::current().id(),
            queue: Mutex::new(VecDeque::new()),
        }
    }

    /// 队列加锁；锁中毒时恢复内部数据，避免单次 panic 让投递永久失效。
    fn queue(&self) -> MutexGuard<'_, VecDeque<UiJob>> {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 停止接收新任务（窗口即将销毁时调用）。
    pub fn detach(&self) {
        self.hwnd.store(std::ptr::null_mut(), Ordering::Release);
    }

    /// 在 UI 线程上执行队列中的任务，返回本次执行的数量。
    ///
    /// 只在 UI 线程调用；在其他线程调用会返回错误而不是悄悄串线执行。
    pub fn drain(&self, host: &mut dyn UiHost) -> Result<usize> {
        if !self.is_ui_thread() {
            return Err(Error::InvalidState(
                "drain 只能在 UI 线程调用".into(),
            ));
        }

        let mut done = 0;
        while done < MAX_JOBS_PER_DRAIN {
            // 锁只在取任务时持有，任务本身在锁外执行，避免任务内再投递时死锁。
            let Some(job) = self.queue().pop_front() else {
                break;
            };
            job(host);
            done += 1;
        }
        Ok(done)
    }

    /// 队列中待执行的任务数，供诊断与测试使用。
    pub fn pending(&self) -> usize {
        self.queue().len()
    }
}

#[allow(unsafe_code)]
impl UiDispatcher for Win32UiDispatcher {
    fn post(&self, job: UiJob) -> Result<()> {
        let raw = self.hwnd.load(Ordering::Acquire);
        if raw.is_null() {
            return Err(Error::InvalidState("窗口已销毁，无法投递任务".into()));
        }

        self.queue().push_back(job);

        // SAFETY: 句柄来自创建成功的窗口，且仅在 detach 之前使用；
        // PostMessageW 只投递消息，不访问任务数据。
        let posted = unsafe { PostMessageW(HWND(raw), WM_DESKMAT_JOB, WPARAM(0), LPARAM(0)) };
        if let Err(err) = posted {
            // 唤醒失败时把任务取回，避免留下永远不会被执行的任务。
            self.queue().pop_back();
            return Err(Error::Platform(format!("PostMessageW 失败: {err}")));
        }
        Ok(())
    }

    fn is_ui_thread(&self) -> bool {
        std::thread::current().id() == self.ui_thread
    }
}
