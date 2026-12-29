#[allow(warnings)]
mod bindings;

use bindings::exports::deskmat::l1::plugin::{ConfigChange, Guest, PluginEvent};

/// 最小 DeskMat L1 插件实现：生命周期 / 事件钩子均为空操作，作为真实 Rust guest
/// 工具链（cargo-component + wit-bindgen）的编译产物样例。
struct Component;

impl Guest for Component {
    fn activate() {}

    fn deactivate() {}

    fn on_event(_event: PluginEvent) {}

    fn on_suspend() {}

    fn on_resume() {}

    fn on_config_changed(_change: ConfigChange) {}

    fn on_theme_changed() {}
}

bindings::export!(Component with_types_in bindings);
