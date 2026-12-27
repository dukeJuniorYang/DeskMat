//! L1 WASM 插件运行时（对应 ADR-0001 分层 L1；引擎选型与 crate 归属见 ADR-0004）。
//!
//! 本 crate 承载 wasmtime 引擎、链接器与实例封装，并提供把 core 侧 [`Plugin`] 适配器
//! 转发到 WASM 实例的宿主侧实现。core 保持零第三方依赖，引擎与运行时只放在本 crate（ADR-0004）。
//!
//! > 当前为最小骨架：完成引擎 / 模块 / 实例加载、生命周期函数往返，以及首个宿主函数
//! > 经 Linker → Caller → Store 状态的注册通路。WIT 组件模型绑定、`PluginContext` 全集
//! > 转发（能力 / 通知 / 存储）、跨边界字符串与内存编解码、epoch 中断与配额计量
//! > 随后续迭代补齐，见 ADR-0001 §11、ADR-0004 §6。

use deskmat_core::error::Error as CoreError;
use deskmat_core::plugin::{Manifest, Plugin, PluginContext};
use std::any::Any;
use wasmtime::{Caller, Config, Engine, Instance, Linker, Store, Trap, TypedFunc};

/// 每次钩子调用允许消耗的燃料上限（A1.3 隔离）。
///
/// 燃料是 wasmtime 的执行预算： guest 代码耗尽预算会触发 [`Trap::OutOfFuel`]，
/// 由宿主归类为超时，避免死循环把宿主线程拖死。预算按每次调用重置，只约束单次钩子。
const FUEL_BUDGET: u64 = 100_000;

/// 单个插件实例的宿主侧状态，随 [`Store`] 隔离。
///
/// 后续在此挂载 `PluginContext`（能力查询 / 通知 / 私有存储转发）；当前先打通
/// Store 状态 → host 闭包的通路。跨边界字符串与 guest 内存编解码随 WIT 协议落地
/// （见 ADR-0001 §11、ADR-0004 §6），本结构不持有 guest 句柄。
#[derive(Default)]
struct HostState {
    /// guest 调用宿主函数的次数（机制验证用，真实上下文接入后替换）。
    host_calls: u32,
}

/// 把 wasmtime 调用错误归类为 core 统一错误。
///
/// - 燃料耗尽 / 被中断：归为 [`CoreError::Timeout`]（执行卡死，不视为插件逻辑错误）；
/// - 其余 wasm 陷阱（unreachable、越界、栈溢出等）：归为 [`CoreError::Plugin`]；
/// - 非陷阱类宿主错误：同样归为 [`CoreError::Plugin`]。
fn classify_call(err: wasmtime::Error) -> CoreError {
    match err.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) | Some(Trap::Interrupt) => {
            CoreError::Timeout(format!("wasm 执行超出燃料预算: {err}"))
        }
        Some(_) => CoreError::Plugin(format!("wasm 陷阱: {err}")),
        None => CoreError::Plugin(err.to_string()),
    }
}

/// WASM 实例导出的激活函数名。
const ACTIVATE_EXPORT: &str = "activate";
/// WASM 实例导出的停用函数名。
const DEACTIVATE_EXPORT: &str = "deactivate";

/// 持有 wasmtime 引擎与宿主函数链接器的运行时。
///
/// 引擎在多个插件间复用；每个插件实例在自己的 [`Store`] 中隔离。
pub struct WasmRuntime {
    engine: Engine,
    linker: Linker<HostState>,
}

impl WasmRuntime {
    /// 创建运行时，开启燃料计量、注册宿主函数并初始化默认引擎。
    pub fn new() -> wasmtime::Result<Self> {
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config)?;
        let mut linker: Linker<HostState> = Linker::new(&engine);

        // 首个宿主函数：guest 调用一次，宿主在本实例状态内计数并回传最新次数。
        // 用于打通 Linker → Caller → Store 状态的通路；真实能力/通知/存储转发在此扩展。
        linker.func_wrap(
            "env",
            "bump_host_call",
            |mut caller: Caller<'_, HostState>| -> i32 {
                caller.data_mut().host_calls += 1;
                caller.data().host_calls as i32
            },
        )?;

        Ok(Self { engine, linker })
    }

    /// 加载一段 WASM 模块字节，编译并实例化为一个可驱动的 [`WasmPlugin`]。
    ///
    /// 模块必须导出 `activate` / `deactivate` 两个无参函数；缺失或签名不符时返回错误。
    pub fn load(&self, manifest: Manifest, bytes: &[u8]) -> Result<WasmPlugin, wasmtime::Error> {
        let module = wasmtime::Module::new(&self.engine, bytes)?;
        let mut store = Store::new(&self.engine, HostState::default());
        let instance = self.linker.instantiate(&mut store, &module)?;
        let activate = instance.get_typed_func::<(), ()>(&mut store, ACTIVATE_EXPORT)?;
        let deactivate = instance.get_typed_func::<(), ()>(&mut store, DEACTIVATE_EXPORT)?;

        Ok(WasmPlugin {
            manifest,
            store,
            instance,
            activate,
            deactivate,
        })
    }
}

/// 单个 L1 WASM 插件：拥有自己的 [`Store`] 与实例，对外是 core 侧 [`Plugin`] 适配器。
pub struct WasmPlugin {
    manifest: Manifest,
    store: Store<HostState>,
    instance: Instance,
    activate: TypedFunc<(), ()>,
    deactivate: TypedFunc<(), ()>,
}

impl WasmPlugin {
    /// 底层实例（后续读取导出状态 / 宿主句柄用）。
    pub fn instance(&self) -> &Instance {
        &self.instance
    }

    /// 本实例已收到的宿主调用次数（机制验证用，仅测试断言）。
    #[cfg(test)]
    fn host_calls(&self) -> u32 {
        self.store.data().host_calls
    }

    /// 重置单次调用燃料预算并执行 guest 导出函数，错误按 [`classify_call`] 归类。
    fn call_with_fuel(
        store: &mut Store<HostState>,
        func: &TypedFunc<(), ()>,
    ) -> deskmat_core::Result<()> {
        store
            .set_fuel(FUEL_BUDGET)
            .map_err(|e| CoreError::InvalidState(format!("燃料预算设置失败: {e}")))?;
        func.call(store, ()).map_err(classify_call)
    }
}

impl Plugin for WasmPlugin {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn activate(&mut self, _ctx: &mut dyn PluginContext) -> deskmat_core::Result<()> {
        Self::call_with_fuel(&mut self.store, &self.activate)
    }

    fn deactivate(&mut self) -> deskmat_core::Result<()> {
        Self::call_with_fuel(&mut self.store, &self.deactivate)
    }

    fn on_event(&mut self, _event: &str, _payload: &str) -> deskmat_core::Result<()> {
        // L1 事件桥接待 host function 集落地；骨架先保留接口。
        Ok(())
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmat_core::testing::FakePluginContext;

    /// 最小 WASM 模块：仅导出空的激活 / 停用函数。
    const MINIMAL_WAT: &str = r#"
        (module
            (func $activate (export "activate"))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn loads_module_and_runs_lifecycle() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(MINIMAL_WAT)?;
        let manifest = Manifest::new("clock", "时钟", "1.0.0", "icon.png");

        let mut plugin = runtime.load(manifest, &bytes)?;
        let mut ctx = FakePluginContext::new();
        plugin.activate(&mut ctx)?;
        plugin.deactivate()?;
        Ok(())
    }

    /// 无限循环模块：激活函数进入死循环，必须在燃料耗尽后被归类为超时，而不是卡死宿主线程。
    #[test]
    fn infinite_loop_is_classified_as_timeout() -> wasmtime::Result<()> {
        let wat = r#"
            (module
                (func $activate (export "activate")
                    (loop $l
                        (i32.const 0)
                        (drop)
                        (br $l))
                )
                (func $deactivate (export "deactivate"))
            )"#;
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(wat)?;
        let manifest = Manifest::new("loop", "死循环", "1.0.0", "icon.png");

        let mut plugin = runtime.load(manifest, &bytes)?;
        let mut ctx = FakePluginContext::new();
        let result = plugin.activate(&mut ctx);

        assert!(
            matches!(result, Err(CoreError::Timeout(_))),
            "无限循环必须因燃料耗尽归类为超时: {result:?}"
        );
        Ok(())
    }

    /// `unreachable` 陷阱模块：guest 主动触发陷阱，归类为插件故障而非超时。
    #[test]
    fn unreachable_trap_is_classified_as_plugin_error() -> wasmtime::Result<()> {
        let wat = r#"
            (module
                (func $activate (export "activate") unreachable)
                (func $deactivate (export "deactivate"))
            )"#;
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(wat)?;
        let manifest = Manifest::new("panic", "陷阱", "1.0.0", "icon.png");

        let mut plugin = runtime.load(manifest, &bytes)?;
        let mut ctx = FakePluginContext::new();
        let result = plugin.activate(&mut ctx);

        assert!(
            matches!(result, Err(CoreError::Plugin(_))),
            "unreachable 陷阱必须归类为插件故障: {result:?}"
        );
        Ok(())
    }

    /// 导入宿主函数：guest 激活时调用 `env.bump_host_call`，宿主在本实例状态计数并回传；
    /// 验证 Linker → Caller → Store 状态通路，且各实例状态互不串扰。
    #[test]
    fn guest_call_reaches_host_state_isolated_per_instance() -> wasmtime::Result<()> {
        let wat = r#"
            (module
                (import "env" "bump_host_call" (func $bump (result i32)))
                (func $activate (export "activate")
                    (call $bump)
                    drop)
                (func $deactivate (export "deactivate"))
            )"#;
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(wat)?;

        let mut first = runtime.load(
            Manifest::new("imp-a", "导入 A", "1.0.0", "icon.png"),
            &bytes,
        )?;
        let second = runtime.load(
            Manifest::new("imp-b", "导入 B", "1.0.0", "icon.png"),
            &bytes,
        )?;
        let mut ctx = FakePluginContext::new();

        assert_eq!(first.host_calls(), 0);
        assert_eq!(second.host_calls(), 0);

        first.activate(&mut ctx)?;
        assert_eq!(first.host_calls(), 1, "首个实例应记一次宿主调用");
        assert_eq!(second.host_calls(), 0, "另一实例状态不得串扰");
        Ok(())
    }
}
