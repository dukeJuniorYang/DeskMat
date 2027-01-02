//! 系统托盘模块（feature `tray`）。
//!
//! 组装点：把「当前语言文案 + 运行态计数 + 控制台可见性」变成托盘文案与右键菜单状态，
//! 交给平台层的 [`Win32TrayIcon`]（`Shell_NotifyIconW`）注册；图标本身由平台层按 DPI 运行时绘制。
//!
//! 本模块不含 Win32 调用，也不含业务逻辑：命令的语义处理（开面板 / 开关命令行 /
//! 导出诊断 / 关于 / 退出）在编排层。

use crate::i18n::Messages;
use deskmat_core::error::Result;
use deskmat_core::tray::{render_tooltip, TrayHost, TrayLabels, TrayMenu};
use deskmat_platform_win32::Win32TrayIcon;

/// 悬停提示：按当前语言渲染，并替换运行态计数。
pub fn tooltip(messages: &Messages, running: usize, total: usize) -> String {
    render_tooltip(&messages.text("tray.tooltip"), running, total)
}

/// 托盘文案（悬停提示 + 右键菜单五项）。
pub fn labels(messages: &Messages, running: usize, total: usize) -> TrayLabels {
    TrayLabels {
        tooltip: tooltip(messages, running, total),
        open_settings: messages.text("tray.menu.settings"),
        toggle_console_show: messages.text("tray.menu.console_show"),
        toggle_console_hide: messages.text("tray.menu.console_hide"),
        export_snapshot: messages.text("tray.menu.export_snapshot"),
        about: messages.text("tray.menu.about"),
        quit: messages.text("tray.menu.quit"),
    }
}

/// 右键菜单完整状态：文案 + 控制台当前是否可见（决定「命令行」项的勾选态与语文案）。
pub fn menu(messages: &Messages, running: usize, total: usize, console_visible: bool) -> TrayMenu {
    TrayMenu {
        labels: labels(messages, running, total),
        console_visible,
    }
}

/// 建托盘并注册图标、装好菜单状态；失败时由调用方告警并继续无托盘运行。
pub fn build(
    messages: &Messages,
    running: usize,
    total: usize,
    console_visible: bool,
) -> Result<Box<dyn TrayHost>> {
    let tray = Win32TrayIcon::new()?;
    tray.install(&labels(messages, running, total))?;
    // 菜单状态在注册后立刻装一次，「命令行」项的勾选态从第一帧就与真实可见性一致。
    tray.set_menu(&menu(messages, running, total, console_visible))?;
    Ok(Box::new(tray))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Locale;
    use deskmat_core::tray::{menu_items, TrayCommand};

    #[test]
    fn labels_render_counts_and_localized_menu() {
        let zh = Messages::for_locale(Locale::ZhCn);
        let zh_labels = labels(&zh, 3, 5);
        assert!(
            zh_labels.tooltip.contains("3/5"),
            "提示应含运行态计数: {}",
            zh_labels.tooltip
        );
        for text in [
            &zh_labels.open_settings,
            &zh_labels.toggle_console_show,
            &zh_labels.toggle_console_hide,
            &zh_labels.export_snapshot,
            &zh_labels.about,
            &zh_labels.quit,
        ] {
            assert!(!text.is_empty(), "菜单文案不应为空: {zh_labels:?}");
        }

        let en = Messages::for_locale(Locale::EnUs);
        let en_labels = labels(&en, 0, 2);
        assert!(
            en_labels.tooltip.contains('0') && en_labels.tooltip.contains('2'),
            "提示应含运行态计数: {}",
            en_labels.tooltip
        );
        assert!(!en_labels.about.is_empty());
        assert!(!en_labels.export_snapshot.is_empty());
    }

    #[test]
    fn labels_never_leak_placeholders() {
        let zh = Messages::for_locale(Locale::ZhCn);
        let zh_labels = labels(&zh, 1, 4);
        assert!(!zh_labels.tooltip.contains("{running}"));
        assert!(!zh_labels.tooltip.contains("{total}"));
    }

    #[test]
    fn menu_tracks_console_visibility() {
        let zh = Messages::for_locale(Locale::ZhCn);
        let hidden = menu(&zh, 1, 3, false);
        let shown = menu(&zh, 1, 3, true);

        let hidden_items = menu_items(&hidden);
        let shown_items = menu_items(&shown);
        assert_eq!(hidden_items.len(), 5);
        assert_eq!(shown_items.len(), 5);

        assert!(!hidden_items[1].checked);
        assert!(hidden_items[1].label.contains("命令行"));
        assert!(shown_items[1].checked);
        assert_ne!(hidden_items[1].label, shown_items[1].label);

        assert_eq!(shown_items[0].command, TrayCommand::OpenSettings);
        assert_eq!(shown_items[4].command, TrayCommand::Quit);
    }

    #[test]
    fn menu_items_are_fully_localized_in_both_locales() {
        for locale in [Locale::ZhCn, Locale::EnUs] {
            let messages = Messages::for_locale(locale);
            for item in menu_items(&menu(&messages, 0, 0, false)) {
                assert!(
                    !item.label.trim().is_empty(),
                    "{locale:?} 的菜单项文案为空: {item:?}"
                );
            }
        }
    }
}
