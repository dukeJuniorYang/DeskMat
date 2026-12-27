//! L1 WASM 插件运行时（对应 ADR-0001 分层 L1；引擎选型与 crate 归属见 ADR-0004）。
//!
//! 本 crate 承载 wasmtime 引擎、链接器与实例封装，并提供把 core 侧 [`Plugin`] 适配器
//! 转发到 WASM 实例的宿主侧实现。core 保持零第三方依赖，引擎与运行时只放在本 crate（ADR-0004）。
//!
//! > 当前为最小骨架：完成引擎 / 模块 / 实例加载与生命周期函数调用往返。WIT 组件模型
//! > 绑定、`PluginContext` 跨边界 host function 全集、fuel/epoch 故障隔离与配额计量
//! > 随后续迭代补齐，见 ADR-0001 §11。

use deskmat_core::error::Error as CoreError;
use deskmat_core::plugin::{Manifest, Plugin, PluginContext};
use std::any::Any;
use wasmtime::{Engine, Instance, Linker, Store, TypedFunc};

/// WASM 实例导出的激活函数名。
const ACTIVATE_EXPORT: &str = "activate";
/// WASM 实例导出的停用函数名。
const DEACTIVATE_EXPORT: &str = "deactivate";

/// 持有 wasmtime 引擎与宿主函数链接器的运行时。
///
/// 引擎在多个插件间复用；每个插件实例在自己的 [`Store`] 中隔离。
pub struct WasmRuntime {
    engine: Engine,
    linker: Linker<()>,
}

impl WasmRuntime {
    /// 创建运行时，初始化默认引擎与空链接器。
    pub fn new() -> wasmtime::Result<Self> {
        let engine = Engine::default();
        let linker = Linker::new(&engine);
        Ok(Self { engine, linker })
    }

    /// 加载一段 WASM 模块字节，编译并实例化为一个可驱动的 [`WasmPlugin`]。
    ///
    /// 模块必须导出 `activate` / `deactivate` 两个无参函数；缺失或签名不符时返回错误。
    pub fn load(&self, manifest: Manifest, bytes: &[u8]) -> Result<WasmPlugin, wasmtime::Error> {
        let module = wasmtime::Module::new(&self.engine, bytes)?;
        let mut store = Store::new(&self.engine, ());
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
    store: Store<()>,
    instance: Instance,
    activate: TypedFunc<(), ()>,
    deactivate: TypedFunc<(), ()>,
}

impl WasmPlugin {
    /// 底层实例（后续读取导出状态 / 宿主句柄用）。
    pub fn instance(&self) -> &Instance {
        &self.instance
    }
}

impl Plugin for WasmPlugin {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn activate(&mut self, _ctx: &mut dyn PluginContext) -> deskmat_core::Result<()> {
        self.activate
            .call(&mut self.store, ())
            .map_err(|e| CoreError::Plugin(e.to_string()))
    }

    fn deactivate(&mut self) -> deskmat_core::Result<()> {
        self.deactivate
            .call(&mut self.store, ())
            .map_err(|e| CoreError::Plugin(e.to_string()))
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
}
