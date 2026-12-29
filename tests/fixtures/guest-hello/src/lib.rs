#[allow(warnings)]
mod bindings;

use bindings::exports::deskmat::l1::plugin::{ConfigChange, Guest, PluginEvent};

/// 最小 DeskMat L1 插件实现：生命周期 / 事件钩子均为空操作，作为真实 Rust guest
/// 工具链（cargo-component + wit-bindgen）的编译产物样例。
struct Component;

impl Guest for Component {
    fn activate() {
        // 主动回调宿主能力，验证 guest→host 跨边界往返（通知 / 徽标 / 私有存储读写）。
        use bindings::deskmat::l1::host;
        host::notify("guest-hello", "activated");
        host::set_badge(Some(3));
        host::storage_set("roundtrip", "ok");
        if let Some(value) = host::storage_get("roundtrip") {
            host::notify("guest-hello", &value);
        }
    }

    fn deactivate() {}

    fn on_event(_event: PluginEvent) {}

    fn on_suspend() {}

    fn on_resume() {}

    fn on_config_changed(_change: ConfigChange) {}

    fn on_theme_changed() {}
}

bindings::export!(Component with_types_in bindings);
