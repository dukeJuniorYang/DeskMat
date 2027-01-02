//! 右键菜单装配（与托盘 feature 无关）。
//!
//! 主栏右键与托盘右键是**同一份菜单**（与任务栏右键弹菜单一致），所以菜单状态的组装
//! 不能藏在 `optional::tray` 里——那个模块在 `tray` feature 关闭时不编译，主栏就没有菜单了。
//!
//! 本模块只把当前语言文案填进 [`TrayLabels`] 并组装 [`TrayMenu`]；悬停提示（托盘专属）
//! 由 `optional::tray` 在此之上补。语义处理（打开设置 / 开关命令行 / 导出 / 退出）在编排层。

use crate::i18n::Messages;
use deskmat_core::tray::{TrayLabels, TrayMenu};

/// 菜单文案（不含悬停提示——提示属托盘专属，主栏不用）。
pub fn labels(messages: &Messages) -> TrayLabels {
    TrayLabels {
        tooltip: String::new(),
        open_settings: messages.text("tray.menu.settings"),
        toggle_console_show: messages.text("tray.menu.console_show"),
        toggle_console_hide: messages.text("tray.menu.console_hide"),
        export_snapshot: messages.text("tray.menu.export_snapshot"),
        about: messages.text("tray.menu.about"),
        quit: messages.text("tray.menu.quit"),
    }
}

/// 右键菜单完整状态：文案 + 控制台当前是否可见（决定「命令行」项的勾选态与语文案）。
pub fn state(messages: &Messages, console_visible: bool) -> TrayMenu {
    TrayMenu {
        labels: labels(messages),
        console_visible,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Locale;
    use deskmat_core::tray::{menu_items, TrayCommand};

    #[test]
    fn menu_state_carries_five_localized_items() {
        for locale in [Locale::ZhCn, Locale::EnUs] {
            let messages = Messages::for_locale(locale);
            let items = menu_items(&state(&messages, false));
            assert_eq!(items.len(), 5, "{locale:?} 菜单项数不对: {items:?}");
            for item in &items {
                assert!(
                    !item.label.trim().is_empty(),
                    "{locale:?} 文案为空: {item:?}"
                );
            }
            assert_eq!(items[0].command, TrayCommand::OpenSettings);
            assert_eq!(items[4].command, TrayCommand::Quit);
            // 主栏与托盘用同一份菜单：第一项就是「打开设置」。
            assert!(items[0].label.contains(if matches!(locale, Locale::ZhCn) {
                "设置"
            } else {
                "settings"
            }));
        }
    }

    #[test]
    fn menu_state_does_not_fill_tooltip() {
        // 悬停提示是托盘专属字段，主栏菜单装配不负责它（由 optional::tray 补）。
        let messages = Messages::for_locale(Locale::ZhCn);
        assert!(state(&messages, false).labels.tooltip.is_empty());
    }
}
