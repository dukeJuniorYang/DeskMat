//! 原生消息框：面向用户的轻量反馈（对应 D6.1 / B5.2）。
//!
//! 仅封装阻塞式系统对话框，不含自绘 UI；必须在 UI 线程调用（与启动流程一致）。
//! 配置损坏、进入安全模式等场景由 shell 组装层调用本模块给出提示。

use deskmat_core::error::{Error, Result};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_TOPMOST,
    MB_YESNO,
};

/// 消息框图标类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DialogIcon {
    /// 普通信息提示。
    Information,
    /// 警告 / 错误提示。
    Warning,
}

impl DialogIcon {
    fn style(self) -> windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE {
        let icon = match self {
            Self::Information => MB_ICONINFORMATION,
            Self::Warning => MB_ICONWARNING,
        };
        MB_OK | MB_TOPMOST | icon
    }
}

/// 弹出阻塞式原生消息框。
///
/// 标题与文案按 UTF-16 宽串传给系统；返回用户点击的按钮编号（`IDOK` 等）。
/// 对话框归属桌面窗口（无父窗口），置顶显示。
#[allow(unsafe_code)]
pub fn message_box(title: &str, text: &str, icon: DialogIcon) -> Result<i32> {
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let text_w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: 两个宽串 Vec 在本函数内有效，指针在 MessageBoxW 返回前不失效；
    // HWND 为空表示桌面，消息框为系统模态，符合启动流程调用约定。
    unsafe {
        let button = MessageBoxW(
            HWND::default(),
            PCWSTR(text_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            icon.style(),
        );
        if button.0 == 0 {
            return Err(Error::Platform("消息框显示失败".into()));
        }
        Ok(button.0)
    }
}

/// 授权弹窗的用户选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptChoice {
    /// 用户点击“允许”。
    Accepted,
    /// 用户点击“拒绝”。
    Rejected,
}

/// 弹出阻塞式“允许 / 拒绝”授权消息框（C2.2 首次询问）。
///
/// 标题与文案按 UTF-16 宽串传给系统；对话框归属桌面窗口、置顶系统模态。
/// 仅在 UI 线程调用；非“允许”按钮一律按拒绝处理。
#[allow(unsafe_code)]
pub fn prompt_choice(title: &str, text: &str) -> Result<PromptChoice> {
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let text_w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: 两个宽串 Vec 在本函数内有效，指针在 MessageBoxW 返回前不失效；
    // HWND 为空表示桌面，消息框为系统模态，符合授权弹窗在 UI 线程同步调用的约定。
    unsafe {
        let button = MessageBoxW(
            HWND::default(),
            PCWSTR(text_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_YESNO | MB_ICONQUESTION | MB_TOPMOST,
        );
        if button.0 == 0 {
            return Err(Error::Platform("授权消息框显示失败".into()));
        }
        Ok(if button.0 == IDYES.0 {
            PromptChoice::Accepted
        } else {
            PromptChoice::Rejected
        })
    }
}
