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

    fn on_event(event: PluginEvent) {
        // 把 record 字段经私有存储回显，供宿主侧断言 PluginEvent 跨边界无损往返。
        use bindings::deskmat::l1::host;
        host::storage_set("event-name", &event.name);
        host::storage_set("event-body", &event.body);
    }

    fn on_suspend() {}

    fn on_resume() {}

    fn on_config_changed(change: ConfigChange) {
        // 把 record 字段经私有存储回显；`option<string>` 为 `none` 时写入哨兵 `__none__`，
        // 供宿主侧区分"未命中"与空字符串，断言 option 往返无损。
        use bindings::deskmat::l1::host;
        host::storage_set("cfg-key", &change.key);
        host::storage_set("cfg-old", change.old.as_deref().unwrap_or("__none__"));
        host::storage_set("cfg-new", change.new.as_deref().unwrap_or("__none__"));
    }

    fn on_theme_changed() {}

    fn on_tick() {}
}

bindings::export!(Component with_types_in bindings);
