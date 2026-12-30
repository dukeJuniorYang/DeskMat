#[allow(warnings)]
mod bindings;

use bindings::exports::deskmat::l1::plugin::{ConfigChange, Guest, PluginEvent};

/// 越界访问 DeskMat L1 插件样例：用于验证真实 Rust guest 在组件适配器边界内的原生内存越界
/// 访问被宿主 trap 收敛，而非崩溃宿主进程。`activate` 内 volatile 读取线性内存范围外地址；
/// 其余钩子空操作。
struct Component;

impl Guest for Component {
    fn activate() {
        // 地址落在线性内存页范围之外；volatile 读取避免被优化掉，运行期触发宿主边界 trap。
        unsafe {
            let _ = std::ptr::read_volatile(0x4000_0000 as *const u8);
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
