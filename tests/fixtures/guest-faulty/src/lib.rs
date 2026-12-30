#[allow(warnings)]
mod bindings;

use bindings::exports::deskmat::l1::plugin::{ConfigChange, Guest, PluginEvent};

/// 故障 DeskMat L1 插件样例：用于验证真实 Rust guest 组件在宿主隔离边界内的
/// 故障归类与多实例互不影响。`activate` 主动 panic，其余钩子空操作。
struct Component;

impl Guest for Component {
    fn activate() {
        panic!("intentional panic in faulty guest");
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
