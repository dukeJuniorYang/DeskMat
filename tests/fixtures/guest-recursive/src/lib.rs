#[allow(warnings)]
mod bindings;

use bindings::exports::deskmat::l1::plugin::{ConfigChange, Guest, PluginEvent};

/// 栈溢出 DeskMat L1 插件样例：用于验证真实 Rust guest 无界递归在组件适配器边界内耗尽调用栈，
/// 被宿主 trap 收敛而非崩溃宿主进程。`activate` 进入逐层压帧的无界递归；其余钩子空操作。
struct Component;

/// 每层保留 512 字节局部帧并回写其地址，避免尾调用优化把栈帧消掉。
#[allow(unconditional_recursion)]
fn recurse(acc: u64) -> u64 {
    let mut frame = [0u8; 512];
    frame[0] = (acc & 0xFF) as u8;
    let next = acc.wrapping_add(1);
    recurse(next) ^ frame[0] as u64
}

impl Guest for Component {
    fn activate() {
        let _ = recurse(0);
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
