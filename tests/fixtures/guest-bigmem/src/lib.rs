#[allow(warnings)]
mod bindings;

use bindings::exports::deskmat::l1::plugin::{ConfigChange, Guest, PluginEvent};

/// 爆内存 DeskMat L1 插件样例：用于验证真实 Rust guest 循环分配在组件适配器边界内耗尽线性内存，
/// 被宿主限额器拒绝并收敛为插件故障，而非崩溃宿主进程。`activate` 按块持续分配；其余钩子空操作。
struct Component;

impl Guest for Component {
    fn activate() {
        let mut data: Vec<u8> = Vec::new();
        loop {
            // 每块 64 KiB 持续增长，直到线性内存 `memory.grow` 被宿主限额器拒绝。
            data.extend_from_slice(&[0x55; 65_536]);
            // 保留长度引用，避免分配被优化消除。
            std::hint::black_box(data.len());
        }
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
