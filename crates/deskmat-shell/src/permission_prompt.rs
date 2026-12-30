//! 原生授权询问器：把 core 的 [`PermissionPrompter`] 接到 Win32“允许 / 拒绝”消息框。
//!
//! 弹窗为系统模态阻塞式，仅在 UI 线程调用；询问失败（框体未显示）一律按拒绝兜底，
//! 不把弹窗错误抛回插件侧。授权状态机本身仍由 shell 上下文 / 注册表持有，本模块只负责
//! 采集用户当场决策。

use deskmat_core::permission::{PermissionPrompter, PromptDecision};
use deskmat_platform_win32::dialog::prompt_choice;

/// 按能力名给出对用户可读的用途说明（对齐 `docs/plugin-spec.md` 能力名表）。
fn capability_purpose(capability: &str) -> &'static str {
    match capability {
        "notify" => "发送系统通知提醒用户",
        "badge" => "在任务栏图标上显示徽标数字",
        "progress" => "在图标上展示运行进度状态",
        "preview.actions" => "在悬停预览区提供快捷操作按钮",
        _ => "访问对应宿主能力",
    }
}

/// 调原生消息框采集用户授权决策的生产询问器。
pub struct NativePermissionPrompter;

impl PermissionPrompter for NativePermissionPrompter {
    fn prompt(&self, _plugin_id: &str, plugin_name: &str, capability: &str) -> PromptDecision {
        let title = "插件权限请求";
        let text = format!(
            "“{plugin_name}” 请求使用权限：{capability}\n用途：{purpose}",
            plugin_name = plugin_name,
            capability = capability,
            purpose = capability_purpose(capability),
        );

        match prompt_choice(title, &text) {
            Ok(choice) => match choice {
                deskmat_platform_win32::dialog::PromptChoice::Accepted => PromptDecision::Allowed,
                deskmat_platform_win32::dialog::PromptChoice::Rejected => PromptDecision::Denied,
            },
            // 框体未显示 / 系统错误：按拒绝兜底，避免静默放行。
            Err(_) => PromptDecision::Denied,
        }
    }
}
