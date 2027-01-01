//! DPI 感知声明、尺寸缩放与工作区查询。
//!
//! 进程必须在创建任何顶层窗口**之前**声明 DPI 感知；否则在高缩放（如 150%）
//! 下系统会对进程做位图虚拟化：[`SHAppBarMessage`](windows::Win32::UI::Shell::SHAppBarMessage)
//! 提交给 shell 的矩形被按物理坐标解释，而窗口矩形经虚拟化路径落地，两者口径
//! 不一致，系统保留区会远宽于真实窗口，桌面右侧出现既不能放窗口、又没有界面的死区。

use crate::error::map_result;
use deskmat_core::types::Rect;
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SystemParametersInfoW, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

/// 在创建窗口前声明 Per-Monitor V2 DPI 感知。
///
/// 不支持该等级的老版本 Windows 上调用失败属 best-effort，不阻断启动。
#[allow(unsafe_code)]
pub fn declare_per_monitor_v2() {
    // SAFETY: 传入的是常量上下文句柄，不持有资源、无需释放。
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 当前系统 DPI（96 表示 100% 缩放）。
#[allow(unsafe_code)]
pub fn system_dpi() -> u32 {
    // SAFETY: 纯查询函数，无副作用。
    let dpi = unsafe { GetDpiForSystem() };
    if dpi > 0 {
        dpi
    } else {
        96
    }
}

/// 以 96 DPI 为基准，把基准尺寸按给定 DPI 缩放到物理像素（四舍五入）。
pub fn scale(base: i32, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    ((base as i64 * dpi as i64 + 48) / 96) as i32
}

/// 当前主显示器矩形（未扣除任务栏与其他 AppBar 占位）。
///
/// 与 [`work_area`] 配合使用：贴边的栏体（含自动隐藏的边条）必须按**屏幕边缘**定位，
/// 否则会以「已扣掉自己占位的工作区」为基准，把栏体往内侧挪自己的厚度那么多。
#[allow(unsafe_code)]
pub fn screen_area() -> deskmat_core::error::Result<Rect> {
    // SAFETY: 两个查询只读系统度量，不持有资源。
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    if w <= 0 || h <= 0 {
        return Err(deskmat_core::error::Error::Platform(
            "读取屏幕尺寸失败".into(),
        ));
    }
    // 主显示器原点恒为 (0, 0)。
    Ok(Rect::new(0, 0, w, h))
}

/// 当前主显示器工作区矩形（已扣除任务栏及其他已注册 AppBar 的占用）。
#[allow(unsafe_code)]
pub fn work_area() -> deskmat_core::error::Result<Rect> {
    let mut rc = RECT::default();
    // SAFETY: rc 是本地有效 RECT，指针在调用期间合法；SPI_GETWORKAREA 仅写该结构。
    unsafe {
        map_result(SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rc as *mut RECT as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        ))?;
    }
    Ok(Rect::new(
        rc.left,
        rc.top,
        rc.right - rc.left,
        rc.bottom - rc.top,
    ))
}

#[cfg(test)]
mod tests {
    use super::scale;

    #[test]
    fn scale_keeps_base_at_96_dpi() {
        assert_eq!(scale(48, 96), 48);
    }

    #[test]
    fn scale_follows_150_percent_dpi() {
        // 144 DPI 即 150% 缩放，48 基准放大到 72 物理像素。
        assert_eq!(scale(48, 144), 72);
    }

    #[test]
    fn scale_rounds_half_up() {
        assert_eq!(scale(1, 144), 2);
    }
}
