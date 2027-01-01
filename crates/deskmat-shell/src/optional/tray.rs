//! 系统托盘模块（feature `tray`）。
//!
//! 组装点：把「当前语言文案 + 运行态计数」变成托盘文案，交给平台层的
//! [`Win32TrayIcon`]（`Shell_NotifyIconW`）注册；图标本身由平台层按 DPI 运行时绘制。
//!
//! 本模块不含 Win32 调用，也不含业务逻辑：命令的语义处理（开面板 / 退出）在编排层。

use crate::i18n::Messages;
use deskmat_core::error::Result;
use deskmat_core::tray::{render_tooltip, TrayHost, TrayLabels};
use deskmat_platform_win32::Win32TrayIcon;

/// 悬停提示：按当前语言渲染，并替换运行态计数。
pub fn tooltip(messages: &Messages, running: usize, total: usize) -> String {
    render_tooltip(&messages.text("tray.tooltip"), running, total)
}

/// 托盘文案（悬停提示 + 右键菜单两项）。
pub fn labels(messages: &Messages, running: usize, total: usize) -> TrayLabels {
    TrayLabels {
        tooltip: tooltip(messages, running, total),
        open_settings: messages.text("tray.menu.settings"),
        quit: messages.text("tray.menu.quit"),
    }
}

/// 建托盘并注册图标；失败时由调用方告警并继续无托盘运行。
pub fn build(messages: &Messages, running: usize, total: usize) -> Result<Box<dyn TrayHost>> {
    let tray = Win32TrayIcon::new()?;
    tray.install(&labels(messages, running, total))?;
    Ok(Box::new(tray))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Locale;

    #[test]
    fn labels_render_counts_and_localized_menu() {
        let zh = Messages::for_locale(Locale::ZhCn);
        let zh_labels = labels(&zh, 3, 5);
        assert!(
            zh_labels.tooltip.contains("3/5"),
            "提示应含运行态计数: {}",
            zh_labels.tooltip
        );
        assert!(!zh_labels.open_settings.is_empty());
        assert!(!zh_labels.quit.is_empty());

        let en = Messages::for_locale(Locale::EnUs);
        let en_labels = labels(&en, 0, 2);
        assert!(
            en_labels.tooltip.contains('0') && en_labels.tooltip.contains('2'),
            "提示应含运行态计数: {}",
            en_labels.tooltip
        );
        assert!(!en_labels.open_settings.is_empty());
        assert!(!en_labels.quit.is_empty());
    }

    #[test]
    fn labels_never_leak_placeholders() {
        let zh = Messages::for_locale(Locale::ZhCn);
        let zh_labels = labels(&zh, 1, 4);
        assert!(!zh_labels.tooltip.contains("{running}"));
        assert!(!zh_labels.tooltip.contains("{total}"));
    }
}
