#[allow(warnings)]
mod bindings;

use bindings::exports::deskmat::l1::plugin::{ConfigChange, Guest, PluginEvent};

/// 死循环 DeskMat L1 插件样例：用于验证真实 Rust guest 在组件适配器边界内被燃料预算 / epoch
/// 中断收敛为超时，而不是卡死宿主线程。`activate` 进入无限循环，其余钩子空操作。
struct Component;

impl Guest for Component {
    fn activate() {
        loop {}
    }

    fn deactivate() {}

    fn on_event(_event: PluginEvent) {}

    fn on_suspend() {}

    fn on_resume() {}

    fn on_config_changed(_change: ConfigChange) {}

    fn on_theme_changed() {}

    fn on_tick() {}
}

bindings::export!(Component with_types_in bindings);
