//! # deskmat-shell
//!
//! 组装层（composition root）。
//!
//! ## 这个 crate 的职责边界
//!
//! - **只做拼装**：创建具体实现，注入到需要接口的地方。
//! - **不含业务逻辑**：所有能逻辑都应下沉到 `deskmat-core` 或各模块。
//! - **是唯一允许同时依赖 `deskmat-core` 与 `deskmat-platform-win32` 的地方。**
//!
//! 这样换平台实现时，只需改本文件，其余模块零改动。

#![allow(unsafe_code)]

use deskmat_core::appbar::AppBarHost;
use deskmat_core::bus::{EventBus, EventPublisher};
use deskmat_core::surface::Surface;
use deskmat_core::theme::ThemeSource;
use deskmat_core::types::{Edge, Rect};
use deskmat_platform_win32::{Win32AppBar, Win32Window};
use std::sync::Arc;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG,
};

/// appbar 厚度（物理像素，接近 Win11 任务栏的 48px）。
const BAR_THICKNESS: i32 = 48;

/// 应用本体。
pub struct App {
    /// 桌面边缘占位。
    appbar: Win32AppBar,
    /// 可绘制表面。
    surface: Win32Window,
    /// 主题来源。
    theme_source: deskmat_platform_win32::RegistryThemeSource,
    /// 事件总线。
    bus: Arc<EventBus>,
}

impl App {
    /// 组装所有模块。
    pub fn build() -> deskmat_core::error::Result<Self> {
        // 1. 先建表面（appbar 注册需要窗口句柄）
        let initial = Rect::new(0, 0, BAR_THICKNESS, 100);
        let surface = Win32Window::create("DeskMat", initial)?;

        // 2. 用表面句柄注册边缘占位
        let mut appbar = Win32AppBar::new(surface.hwnd());
        appbar.register(Edge::Right, BAR_THICKNESS)?;

        // 3. 把窗口放到占位区域
        let mut bounds = surface.bounds();
        bounds.w = BAR_THICKNESS;
        bounds.x = screen_width() - BAR_THICKNESS;
        bounds.y = 0;
        bounds.h = screen_height();
        surface.set_bounds(bounds)?;
        appbar.set_bounds(bounds)?;

        Ok(Self {
            appbar,
            surface,
            theme_source: deskmat_platform_win32::RegistryThemeSource::new(),
            bus: Arc::new(EventBus::new()),
        })
    }

    /// 显示 appbar。
    pub fn show(&self) -> deskmat_core::error::Result<()> {
        self.surface.show()
    }

    /// 运行消息循环，直到收到退出消息。
    pub fn run(&mut self) -> deskmat_core::error::Result<()> {
        self.show()?;
        self.bus
            .publish(deskmat_core::bus::AppEvent::ThemeChanged);

        let theme = self.theme_source.current();
        eprintln!(
            "DeskMat 已启动：{} / accent=#{:06X}",
            match theme.mode {
                deskmat_core::types::ThemeMode::Light => "浅色",
                deskmat_core::types::ThemeMode::Dark => "深色",
            },
            theme.accent
        );

        let mut msg = MSG::default();
        // SAFETY: 参数合法，msg 指向有效本地变量。
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }

    /// 当前主题快照，供 UI 层使用。
    #[allow(dead_code)] // UI 层接入后启用
    pub fn theme(&self) -> deskmat_core::theme::Theme {
        self.theme_source.current()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // 保证退出时释放屏幕边缘，避免残留占位。
        let _ = self.appbar.unregister();
    }
}

fn screen_width() -> i32 {
    // SAFETY: 纯查询函数。
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN) }
}

fn screen_height() -> i32 {
    // SAFETY: 纯查询函数。
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CYSCREEN) }
}
