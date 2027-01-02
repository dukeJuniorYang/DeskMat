//! 命令菜单：把 [`deskmat_core::tray::menu_items`] 产出的菜单项翻成 Win32 弹出菜单。
//!
//! 主栏右键与托盘右键共用这一份实现——两者语义必须一致（与任务栏右键弹菜单一致），
//! 差异只在「谁在哪个窗口弹出」和「选中后把命令交给谁」。
//!
//! 菜单 id 一律 `MENU_FIRST_ID + 序号`，选中后按 id 反查 `MenuItem::command`；
//! 调用方因此只需准备菜单状态（文案 + 勾选态），不必维护 id 常量。

use deskmat_core::error::{Error, Result};
use deskmat_core::tray::{MenuItem, TrayCommand};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW, SetForegroundWindow,
    TrackPopupMenu, MF_CHECKED, MF_SEPARATOR, MF_STRING, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WM_NULL,
};

/// 菜单项 id 起点：`id = MENU_FIRST_ID + 菜单项序号`。
pub const MENU_FIRST_ID: usize = 1;

/// 把字符串转成以 NUL 结尾的宽字符串（`AppendMenuW` 会自行拷贝，无需长期存活）。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 在 `hwnd` 的当前鼠标位置弹出命令菜单，返回用户选中的命令。
///
/// 取消点击（点菜单外部 / Esc）返回 `Ok(None)`，与「选中某项」区分开；
/// 取不到光标位置或建不出菜单返回错误，由调用方决定是否记录。
///
/// **不要在测试里触发**：`TrackPopupMenu` 是模态循环，会一直阻塞到用户操作。
#[allow(unsafe_code)]
pub fn show_command_menu(hwnd: HWND, items: &[MenuItem]) -> Result<Option<TrayCommand>> {
    let mut point = POINT::default();
    // SAFETY: hwnd 由调用方保证有效；GetCursorPos 只读取全局光标位置。
    if unsafe { GetCursorPos(&mut point) }.is_err() {
        return Err(Error::InvalidState("取不到鼠标位置，菜单无法弹出".into()));
    }
    // SAFETY: 新建空弹出菜单，所有权在本函数内，结尾销毁。
    let menu = unsafe { CreatePopupMenu() }
        .map_err(|err| Error::InvalidState(format!("创建弹出菜单失败: {err}")))?;

    for (index, item) in items.iter().enumerate() {
        // SAFETY: menu 有效；分隔线不关心 id 与文案，checked 由 MF_CHECKED 表达。
        unsafe {
            if item.separator_before {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR(std::ptr::null()));
            }
            let mut flags = MF_STRING;
            if item.checked {
                flags |= MF_CHECKED;
            }
            let label = wide(&item.label);
            let _ = AppendMenuW(menu, flags, MENU_FIRST_ID + index, PCWSTR(label.as_ptr()));
        }
    }

    // 菜单必须先置前台窗口，否则点菜单外部不会收起（Win32 托盘的既有脾气）。
    // SAFETY: hwnd 有效；只改前台窗口归属，不阻塞。
    unsafe {
        let _ = SetForegroundWindow(hwnd);
    }
    // SAFETY: 模态循环在本线程内运行；返回值为被选中的 id（TPM_RETURNCMD）。
    let picked = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            None,
        )
    };
    // SAFETY: menu 由本函数创建，销毁后再补一条空消息，避免菜单残影。
    unsafe {
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    }

    let picked = picked.0 as usize;
    if picked < MENU_FIRST_ID {
        return Ok(None);
    }
    Ok(items.get(picked - MENU_FIRST_ID).map(|item| item.command))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_start_at_one_and_are_dense() {
        // id 映射是契约的一半：序号即 id，中途不能跳号，否则选中后回查会错位。
        let items: Vec<MenuItem> = (0..5)
            .map(|index| MenuItem {
                command: TrayCommand::OpenSettings,
                label: format!("项 {index}"),
                checked: false,
                separator_before: false,
            })
            .collect();
        let ids: Vec<usize> = (0..items.len())
            .map(|index| MENU_FIRST_ID + index)
            .collect();
        assert_eq!(ids, vec![1, 2, 3, 4, 5]);
    }
}
