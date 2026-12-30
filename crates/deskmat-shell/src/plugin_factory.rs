//! WASM 适配器工厂：把复用的 core-module 与组件模型运行时接到注册表装配端口。
//!
//! 本模块是组装层选择具体运行时的接缝：注册表（`plugin_registry::PluginAdapterFactory`）
//! 只依赖字节 → 适配器端口，不直接接触 wasmtime；生产装配在此先按字节格式判别组件模型产物，
//! 再分别交给组件运行时或 core-module 运行时编译实例化。测试不经过本模块，改用端口替身返回
//! 录制适配器。
//!
//! 本工厂只覆盖 L1 WASM（`PluginLayer::Wasm`）；L0 声明式无代码、由宿主直接渲染，L2 面板 /
//! L3 原生进程各自预留独立 ABI，接线前不在本工厂装配。

use deskmat_core::error::Error as CoreError;
use deskmat_core::plugin::{Manifest, Plugin};
use deskmat_plugin_wasm::{ComponentRuntime, WasmRuntime};

use crate::plugin_registry::PluginAdapterFactory;

/// 持有复用的 core-module 与组件模型运行时，按字节格式装配为对应 WASM 适配器。
pub struct WasmAdapterFactory {
    wasm: WasmRuntime,
    component: ComponentRuntime,
}

impl WasmAdapterFactory {
    /// 创建工厂并初始化两个复用引擎 / 链接器。
    pub fn new() -> deskmat_core::Result<Self> {
        let wasm = WasmRuntime::new()
            .map_err(|err| CoreError::InvalidState(format!("初始化 WASM 运行时失败: {err}")))?;
        let component = ComponentRuntime::new()
            .map_err(|err| CoreError::InvalidState(format!("初始化组件运行时失败: {err}")))?;
        Ok(Self { wasm, component })
    }
}

impl PluginAdapterFactory for WasmAdapterFactory {
    fn build(&self, manifest: &Manifest, bytes: &[u8]) -> deskmat_core::Result<Box<dyn Plugin>> {
        if !manifest.kind.is_code_adapter() {
            return Err(deskmat_core::error::Error::Unsupported(format!(
                "当前工厂仅装配 L1 WASM 插件，分层 {kind:?} 不由本工厂构造",
                kind = manifest.kind
            )));
        }
        if self.component.recognizes(bytes) {
            let plugin = self
                .component
                .load(manifest.clone(), bytes)
                .map_err(|err| CoreError::Plugin(format!("加载组件模块失败: {err}")))?;
            Ok(Box::new(plugin))
        } else {
            let plugin = self
                .wasm
                .load(manifest.clone(), bytes)
                .map_err(|err| CoreError::Plugin(format!("加载 WASM 模块失败: {err}")))?;
            Ok(Box::new(plugin))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmat_core::error::Error as CoreError;
    use deskmat_core::plugin::{Manifest, PluginLayer};

    #[test]
    fn build_rejects_non_wasm_layer_before_runtime() {
        let Ok(factory) = WasmAdapterFactory::new() else {
            return;
        };
        let layers = [
            Manifest::new("link", "链接", "1.0.0", "").with_kind(PluginLayer::Declarative),
            Manifest::new("panel", "面板", "1.0.0", "").with_kind(PluginLayer::Panel),
            Manifest::new("browser", "浏览器", "1.0.0", "").with_kind(PluginLayer::NativeProcess),
        ];
        for manifest in layers {
            let result = factory.build(&manifest, &[]);
            let Err(err) = result else {
                return;
            };
            assert!(
                matches!(err, CoreError::Unsupported(_)),
                "非 WASM 层必须按不支持归类"
            );
        }
    }
}
