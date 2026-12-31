//! Win32 单实例守卫与启动意图信号（清单 B4.1 / B4.2 / B4.3）。
//!
//! 进程级互斥量使用会话内命名空间 `Local\`（A1.3：不同 Windows 账户互不干扰）；
//! 进程退出或崩溃时内核自动关闭句柄并释放互斥量（A1.4）。
//!
//! 主实例创建：命名互斥量 + 唤醒事件 + 意图负载共享内存段。第二实例打开事件与内存段，
//! 写入启动目标后置位事件通知主实例；主实例在事件循环中读取负载并派发意图，属运行时
//! 接线（B4.2 / B4.3）。本模块不引入跨进程 RPC / 命名管道，负载承载启动目标或
//! `--set-config key=value` 配置写入命令（由 core 的负载编解码统一处理）；
//! 握手与超时判定由 core 决策（`decide` / `FORWARD_TIMEOUT`）。

use deskmat_core::error::Result;
use deskmat_core::single_instance::{
    AppIntent, ForwardResult, InstanceLock, IntentForwarder, SingleInstanceGuard,
};
use std::ffi::c_void;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ,
    FILE_MAP_WRITE, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_NULL};

/// 主窗口窗口类名（与 `window` 模块注册的类名保持一致），用于意图转发后唤醒消息循环。
const WINDOW_CLASS_NAME: PCWSTR = w!("DeskMatBarWindow");

/// 会话内互斥量名（`Local\` 命名空间，按用户会话隔离）。
const MUTEX_NAME: &str = "Local\\DeskMat-SingleInstance-v1";
/// 主实例唤醒事件名。
const EVENT_NAME: &str = "Local\\DeskMat-IntentEvent-v1";
/// 意图负载共享内存段名。
const MAPPING_NAME: &str = "Local\\DeskMat-IntentPayload-v1";
/// 负载段大小：4 字节小端长度 + UTF-8 目标串。
const PAYLOAD_SIZE: usize = 64 * 1024;

/// 关闭句柄的辅助：忽略关闭失败（句柄已失效等），仅用于释放本地资源。
#[allow(unsafe_code)]
fn close_opt(handle: &mut Option<HANDLE>) {
    if let Some(h) = handle.take() {
        // SAFETY: 句柄来自成功的 Create* / Open* 调用；关闭后不再使用。
        unsafe {
            let _ = CloseHandle(h);
        }
    }
}

/// 把 UTF-8 字符串转成以 NUL 结尾的宽字符串，供 Win32 命名对象 API 取 PCWSTR。
fn to_wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Win32 单实例守卫：持有主实例侧的互斥量、事件与负载段句柄。
pub struct Win32SingleInstanceGuard {
    mutex: Option<HANDLE>,
    event: Option<HANDLE>,
    mapping: Option<HANDLE>,
    /// 互斥量是否在 `new` 时已被其他实例占用。
    already: bool,
}

impl Win32SingleInstanceGuard {
    /// 用模块默认生产名创建互斥量 / 事件 / 负载段句柄；是否已被占用由
    /// [`acquire`](Self::acquire) 判定。
    pub fn new() -> Result<Self> {
        Self::new_named(MUTEX_NAME, EVENT_NAME, MAPPING_NAME)
    }

    /// 用显式命名创建，仅用于隔离测试，避免与生产单实例内核对象撞名争用。
    #[allow(unsafe_code)]
    pub fn new_named(mutex: &str, event: &str, mapping: &str) -> Result<Self> {
        let mutex_w = to_wide(mutex);
        let event_w = to_wide(event);
        let mapping_w = to_wide(mapping);
        // SAFETY: 三个宽串局部存活到 Create* 调用结束；句柄由本结构持有，Drop 时关闭。
        unsafe {
            let mutex =
                crate::error::map_result(CreateMutexW(None, false, PCWSTR(mutex_w.as_ptr())))?;
            // 必须在创建互斥量后、其他系统调用前读取最后错误，否则会被覆盖。
            let already = GetLastError() == ERROR_ALREADY_EXISTS;
            let event = crate::error::map_result(CreateEventW(
                None,
                false,
                false,
                PCWSTR(event_w.as_ptr()),
            ))?;
            let mapping = crate::error::map_result(CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                PAYLOAD_SIZE as u32,
                PCWSTR(mapping_w.as_ptr()),
            ))?;
            Ok(Self {
                mutex: Some(mutex),
                event: Some(event),
                mapping: Some(mapping),
                already,
            })
        }
    }

    /// 释放本结构持有的全部句柄。
    fn close_all(&mut self) {
        close_opt(&mut self.mutex);
        close_opt(&mut self.event);
        close_opt(&mut self.mapping);
    }
}

#[allow(unsafe_code)]
impl SingleInstanceGuard for Win32SingleInstanceGuard {
    fn acquire(&mut self) -> Result<InstanceLock> {
        if self.already {
            // 第二实例：释放自己打开的重复句柄，不持有主实例资源。
            self.close_all();
            return Ok(InstanceLock::AlreadyRunning);
        }
        Ok(InstanceLock::Acquired)
    }

    fn poll_intent(&self) -> Option<AppIntent> {
        let event = self.event?;
        let mapping = self.mapping?;
        // SAFETY: event / mapping 为 new 成功创建的有效句柄；映射视图在函数返回前解除。
        unsafe {
            let wait = WaitForSingleObject(event, 0);
            if wait != WAIT_OBJECT_0 {
                return None;
            }
            let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
            if view.Value.is_null() {
                return None;
            }
            let intent = read_payload(view.Value);
            let _ = UnmapViewOfFile(view);
            Some(intent)
        }
    }
}

impl Drop for Win32SingleInstanceGuard {
    fn drop(&mut self) {
        self.close_all();
    }
}

/// Win32 意图转发器：向主实例的唤醒事件信号，并写入负载段。
#[derive(Debug)]
pub struct Win32IntentForwarder {
    event: String,
    mapping: String,
}

impl Default for Win32IntentForwarder {
    fn default() -> Self {
        Self::new()
    }
}

impl Win32IntentForwarder {
    /// 构造一个绑定默认生产事件 / 段名的转发器。
    pub fn new() -> Self {
        Self::new_named(EVENT_NAME, MAPPING_NAME)
    }

    /// 用显式事件 / 段名构造，仅用于隔离测试，避免与生产单实例对象撞名争用。
    pub fn new_named(event: &str, mapping: &str) -> Self {
        Self {
            event: event.into(),
            mapping: mapping.into(),
        }
    }
}

#[allow(unsafe_code)]
impl IntentForwarder for Win32IntentForwarder {
    fn forward(&self, intent: &AppIntent) -> Result<ForwardResult> {
        // SAFETY: 宽串局部存活到 Open* 调用结束；打开的句柄与映射视图在函数返回前关闭。
        unsafe {
            let event_w = to_wide(&self.event);
            let event = match OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(event_w.as_ptr())) {
                Ok(handle) => handle,
                Err(_) => return Ok(ForwardResult::TimedOut),
            };

            let mapping_w = to_wide(&self.mapping);
            let mapping =
                match OpenFileMappingW(FILE_MAP_WRITE.0, false, PCWSTR(mapping_w.as_ptr())) {
                    Ok(handle) => handle,
                    Err(_) => {
                        let _ = CloseHandle(event);
                        return Ok(ForwardResult::TimedOut);
                    }
                };

            let view = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, 0);
            if view.Value.is_null() {
                let _ = CloseHandle(mapping);
                let _ = CloseHandle(event);
                return Ok(ForwardResult::TimedOut);
            }

            write_payload(view.Value, intent);

            let _ = UnmapViewOfFile(view);
            let _ = CloseHandle(mapping);
            let result = match SetEvent(event) {
                Ok(()) => ForwardResult::Delivered,
                Err(_) => ForwardResult::TimedOut,
            };
            let _ = CloseHandle(event);
            if result == ForwardResult::Delivered {
                // 主实例阻塞在 GetMessageW：共享事件不会被消息循环直接等待，必须向主窗口
                // 投递一条消息唤醒它，下一轮 poll_intent 才能读取负载并派发意图。
                wake_primary_window();
            }
            Ok(result)
        }
    }
}

/// 向主实例窗口投递空消息唤醒消息循环；窗口尚未创建时忽略（事件已置位，下一轮可读到）。
#[allow(unsafe_code)]
fn wake_primary_window() {
    // SAFETY: 窗口类名是静态宽串；FindWindowW 返回的句柄仅用于 PostMessageW，不持有。
    unsafe {
        if let Ok(hwnd) = FindWindowW(WINDOW_CLASS_NAME, PCWSTR::null()) {
            let _ = PostMessageW(
                hwnd,
                WM_NULL,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            );
        }
    }
}

/// 把意图按「4 字节小端长度 + UTF-8 负载字节」写入映射视图，尾部清零。
///
/// # Safety
///
/// `ptr` 必须是大小不少于 [`PAYLOAD_SIZE`] 的已映射可读可写视图。
#[allow(unsafe_code)]
unsafe fn write_payload(ptr: *mut c_void, intent: &AppIntent) {
    let encoded = intent.encode_payload();
    let raw = encoded.as_bytes();
    let capacity = PAYLOAD_SIZE - 4;
    let len = raw.len().min(capacity);
    let base = ptr as *mut u8;

    let length = (len as u32).to_le_bytes();
    std::ptr::copy_nonoverlapping(length.as_ptr(), base, 4);
    std::ptr::copy_nonoverlapping(raw.as_ptr(), base.add(4), len);
    std::ptr::write_bytes(base.add(4 + len), 0, capacity - len);
}

/// 从映射视图按「4 字节小端长度 + UTF-8 字节」读出意图；长度越界按上限截断。
///
/// # Safety
///
/// `ptr` 必须是大小不少于 [`PAYLOAD_SIZE`] 的已映射可读视图。
#[allow(unsafe_code)]
unsafe fn read_payload(ptr: *mut c_void) -> AppIntent {
    let base = ptr as *const u8;
    let mut length_bytes = [0u8; 4];
    std::ptr::copy_nonoverlapping(base, length_bytes.as_mut_ptr(), 4);
    let capacity = PAYLOAD_SIZE - 4;
    let len = u32::from_le_bytes(length_bytes) as usize;
    let len = len.min(capacity);

    let mut raw = vec![0u8; len];
    std::ptr::copy_nonoverlapping(base.add(4), raw.as_mut_ptr(), len);

    let raw = String::from_utf8_lossy(&raw).into_owned();
    AppIntent::decode_payload(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static TEST_SEQ: AtomicU32 = AtomicU32::new(0);

    /// 生成一组会话内唯一名，避免单测与生产单实例内核对象撞名争用。
    fn unique_names(tag: &str) -> (String, String, String) {
        let pid = std::process::id();
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        (
            format!("Local\\DeskMat-test-{pid}-{seq}-{tag}-mutex"),
            format!("Local\\DeskMat-test-{pid}-{seq}-{tag}-event"),
            format!("Local\\DeskMat-test-{pid}-{seq}-{tag}-mapping"),
        )
    }

    #[test]
    fn second_guard_reports_already_running() -> Result<()> {
        let (mutex, event, mapping) = unique_names("secondary");
        let mut primary = Win32SingleInstanceGuard::new_named(&mutex, &event, &mapping)?;
        assert_eq!(primary.acquire()?, InstanceLock::Acquired);

        // 同名互斥量在同会话内再次创建，系统返回已存在。
        let mut secondary = Win32SingleInstanceGuard::new_named(&mutex, &event, &mapping)?;
        assert_eq!(secondary.acquire()?, InstanceLock::AlreadyRunning);

        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn payload_round_trip_preserves_target() {
        let storage = vec![0xFFu8; PAYLOAD_SIZE];
        let intent = AppIntent::new(Some("pomodoro".into()));
        // SAFETY: storage 满足 PAYLOAD_SIZE 且可读写。
        unsafe { write_payload(storage.as_ptr() as *mut c_void, &intent) };
        // SAFETY: 同一 storage 满足 PAYLOAD_SIZE 且可读。
        let decoded = unsafe { read_payload(storage.as_ptr() as *mut c_void) };
        assert_eq!(decoded, intent);
    }

    #[test]
    #[allow(unsafe_code)]
    fn payload_round_trip_preserves_config_assignment() {
        let storage = vec![0xFFu8; PAYLOAD_SIZE];
        let intent = AppIntent::set_config("theme", "light");
        // SAFETY: storage 满足 PAYLOAD_SIZE 且可读写。
        unsafe { write_payload(storage.as_ptr() as *mut c_void, &intent) };
        // SAFETY: 同一 storage 满足 PAYLOAD_SIZE 且可读。
        let decoded = unsafe { read_payload(storage.as_ptr() as *mut c_void) };
        assert_eq!(decoded, intent);
    }

    #[test]
    #[allow(unsafe_code)]
    fn empty_target_payload_length_is_zero() {
        let storage = vec![0xFFu8; PAYLOAD_SIZE];
        let intent = AppIntent::new(None);
        // SAFETY: storage 满足 PAYLOAD_SIZE 且可读写。
        unsafe { write_payload(storage.as_ptr() as *mut c_void, &intent) };
        assert_eq!(storage[..4], 0u32.to_le_bytes());
        assert!(storage[4..].iter().all(|&byte| byte == 0));
    }
}
