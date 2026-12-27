//! WASM 适配器工厂：把复用的 [`WasmRuntime`] 接到注册表装配端口。
//!
//! 本模块是组装层选择具体运行时的接缝：注册表（`plugin_registry::PluginAdapterFactory`）
//! 只依赖字节 → 适配器端口，不直接接触 wasmtime；生产装配在此把模块字节交给复用运行时编译
//! 实例化。测试不经过本模块，改用端口替身返回录制适配器。

use deskmat_core::error::Error as CoreError;
use deskmat_core::plugin::{Manifest, Plugin};
use deskmat_plugin_wasm::WasmRuntime;

use crate::plugin_registry::PluginAdapterFactory;

/// 持有复用 WASM 引擎 / 链接器，把 L1 模块字节装配为 WASM 适配器。
#[allow(dead_code)] // 启动期资产加载管线接线后启用
pub struct WasmAdapterFactory {
    runtime: WasmRuntime,
}

impl WasmAdapterFactory {
    /// 创建工厂并初始化复用引擎与宿主函数链接器。
    #[allow(dead_code)] // 启动期资产加载管线接线后启用
    pub fn new() -> deskmat_core::Result<Self> {
        let runtime = WasmRuntime::new()
            .map_err(|err| CoreError::InvalidState(format!("初始化 WASM 运行时失败: {err}")))?;
        Ok(Self { runtime })
    }
}

impl PluginAdapterFactory for WasmAdapterFactory {
    fn build(&self, manifest: &Manifest, bytes: &[u8]) -> deskmat_core::Result<Box<dyn Plugin>> {
        let plugin = self
            .runtime
            .load(manifest.clone(), bytes)
            .map_err(|err| CoreError::Plugin(format!("加载 WASM 模块失败: {err}")))?;
        Ok(Box::new(plugin))
    }
}
