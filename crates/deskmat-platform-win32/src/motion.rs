//! 动效的 Win32 侧公共件：系统动画开关与帧间隔计量。
//!
//! 缓动曲线、进度与交叉淡入状态机在 `deskmat-core::animation`；本模块只解决两件
//! 平台相关的事：**系统关没关动画**、以及**这一帧实际过了多少毫秒**。

use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Foundation::BOOL;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

/// 系统「在 Windows 中显示动画」开关（设置 → 辅助功能 → 视觉效果）。
///
/// 关闭时调用方把过渡时长传 0，动画立即到位。读取失败按**开启**处理：
/// 动画是增强项，读不到参数时保留默认观感比静默去掉更安全。
#[allow(unsafe_code)]
pub fn animations_enabled() -> bool {
    // SAFETY: flag 是本地有效变量，指针在调用期间合法；该 SPI 只写这一个 BOOL。
    unsafe {
        let mut flag = BOOL(0);
        let ok = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut flag as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok();
        if !ok {
            return true;
        }
        flag.as_bool()
    }
}

/// 读「距上一帧过了多少毫秒」，并把这一刻记为新的基准。
///
/// `last` 为 0 表示还没起过帧：此时返回一帧的标称时长，避免首帧拿到一个巨大间隔
/// 直接把过渡跳完。用真实间隔而非固定 16ms，丢帧（定时器被合并）时动画总时长不变。
#[allow(unsafe_code)]
pub fn frame_elapsed_ms(last: &AtomicU64) -> u32 {
    // SAFETY: GetTickCount64 无参数、无副作用。
    let now = unsafe { GetTickCount64() };
    let previous = last.swap(now, Ordering::AcqRel);
    if previous == 0 {
        return deskmat_core::animation::FRAME_MS;
    }
    u32::try_from(now.saturating_sub(previous)).unwrap_or(u32::MAX)
}
