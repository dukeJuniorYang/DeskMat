//! 插件契约与宿主上下文。
//!
//! 这是插件生态的对外契约，改动需要遵守语义化版本。
//!
//! > **分层 ABI 见 ADR-0001**：本模块的 Rust trait 是**宿主侧内部适配器**，不是
//! > 第三方编译对接的稳定 ABI。跨边界契约按分层确定：L1 走 WASM WIT + WASI Preview 2，
//! > L2/L3 走命名管道 + JSON-RPC 2.0。本层不做动态库（`.dll`）加载。
//!
//! 约定：
//! - 插件只通过 [`PluginContext`] 与宿主交互，不直接持有任何平台句柄。
//! - 宿主通过 [`Plugin`] 适配器按层分发生命周期。

use crate::error::Result;
use std::any::Any;

/// 插件独立 API 版本（语义化 `MAJOR.MINOR.PATCH`），与宿主版本解耦。
///
/// 插件清单声明其所需 API 版本；宿主在不兼容时拒绝加载并给出可读提示（A1.4）。
/// 未来抽出独立 `deskmat-plugin-api` crate 时，本常量迁移到该 crate 并由其版本号承载。
pub const PLUGIN_API_VERSION: &str = "0.1.0";

/// 插件分层形态（对应 ADR-0001 方案 D：L0~L3 混合分层）。
///
/// 不同层使用不同 ABI；宿主按 [`PluginLayer`] 路由生命周期、权限与隔离策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PluginLayer {
    /// L0 声明式：仅清单数据、无代码，宿主直接渲染（快捷方式 / 开关 / 链接）。
    Declarative,
    /// L1 逻辑插件：WASM 模块，WIT + WASI Preview 2 接口，宿主 host function 交换数据。
    Wasm,
    /// L2 面板插件：WebView2 承载 HTML/JS，进程内 JSON-RPC 通信。
    Panel,
    /// L3 原生应用：独立可执行文件，命名管道 + JSON-RPC 2.0 通信，可拥有自有窗口。
    NativeProcess,
}

/// 插件清单中声明的图标预览方式。
///
/// 标记 `#[non_exhaustive]`：预览形态还会扩展（例如富媒体卡片）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PreviewKind {
    /// 无预览。
    None,
    /// 宿主渲染的按钮组。
    Buttons,
    /// 实时窗口缩略图。
    Live,
}

/// 插件清单。**图标存在与否完全由清单决定，插件代码未激活时图标也应可见。**
///
/// 标记 `#[non_exhaustive]`：后续会补 `manifestVersion`、`engines` 等字段。
/// 插件作者用 [`Manifest::new`] 加链式方法构造，不要写字面量。
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Manifest {
    /// 插件唯一标识。
    pub id: String,
    /// 显示名称。
    pub display_name: String,
    /// 版本号。
    pub version: String,
    /// 图标资源路径（相对于插件根目录）。
    pub icon: String,
    /// 悬停预览方式。
    pub preview: PreviewKind,
    /// 声明的能力（权限）。
    pub capabilities: Vec<String>,
    /// 插件分层形态（L0~L3），决定其 ABI 与隔离策略。
    pub kind: PluginLayer,
}

impl Manifest {
    /// 构造清单，分层默认 [`PluginLayer::Wasm`]（L1），预览方式默认
    /// [`PreviewKind::None`]、能力列表为空。
    pub fn new(
        id: impl Into<String>,
        display_name: impl Into<String>,
        version: impl Into<String>,
        icon: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            display_name: display_name.into(),
            version: version.into(),
            icon: icon.into(),
            preview: PreviewKind::None,
            capabilities: Vec::new(),
            kind: PluginLayer::Wasm,
        }
    }

    /// 设置悬停预览方式。
    pub fn with_preview(mut self, preview: PreviewKind) -> Self {
        self.preview = preview;
        self
    }

    /// 设置声明的能力列表。
    pub fn with_capabilities(mut self, capabilities: Vec<String>) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// 设置插件分层形态（L0~L3）。
    pub fn with_kind(mut self, kind: PluginLayer) -> Self {
        self.kind = kind;
        self
    }
}

/// 宿主提供给插件的上下文。
///
/// 插件想影响任务栏图标状态，只能通过这里的方法，不能自己画。
pub trait PluginContext: Send {
    /// 设置图标徽标数字；传 `None` 清除。
    fn set_badge(&mut self, count: Option<u32>);

    /// 设置图标进度；传 `None` 清除，传 `Some(-1.0)` 表示不确定态。
    fn set_progress(&mut self, progress: Option<f32>);

    /// 设置悬停预览的按钮组。
    fn set_preview_actions(&mut self, actions: Vec<String>);

    /// 发送一条系统通知。
    fn notify(&mut self, title: &str, body: &str);

    /// 请求一项能力，返回是否已授予。
    fn request_capability(&mut self, name: &str) -> bool;

    /// 读写插件私有数据。
    fn storage(&mut self) -> &mut dyn PluginStorage;
}

/// 插件私有存储。
pub trait PluginStorage: Send {
    /// 读取字符串。
    fn get(&self, key: &str) -> Option<String>;

    /// 写入字符串。
    fn set(&mut self, key: &str, value: &str);

    /// 删除。
    fn remove(&mut self, key: &str);
}

/// 宿主侧插件适配器（内部生命周期接口，非第三方稳定 ABI）。
///
/// 宿主按清单 [`Manifest::kind`] 把生命周期分发到对应层的运行时适配器：L1 转发到
/// WASM 实例，L2/L3 转发到 IPC 客户端。第三方不直接实现本 trait 对接宿主，跨层契约
/// 见 ADR-0001。
pub trait Plugin: Send {
    /// 返回清单。
    fn manifest(&self) -> &Manifest;

    /// 激活。宿主保证在调用前已授予清单中声明的能力。
    fn activate(&mut self, ctx: &mut dyn PluginContext) -> Result<()>;

    /// 停用。宿主保证之后不再调用 [`Plugin::activate`] 以外的任何方法。
    fn deactivate(&mut self) -> Result<()>;

    /// 处理来自其他插件或宿主的事件。
    fn on_event(&mut self, _event: &str, _payload: &str) -> Result<()> {
        Ok(())
    }

    /// 供宿主向下转型获取具体类型（可选能力）。
    fn as_any(&mut self) -> &mut dyn Any;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_defaults_to_wasm_layer() {
        let manifest = Manifest::new("clock", "时钟", "1.0.0", "icon.png");
        assert_eq!(manifest.kind, PluginLayer::Wasm);
    }

    #[test]
    fn with_kind_overrides_layer() {
        let manifest = Manifest::new("browser", "浏览器", "1.0.0", "icon.png")
            .with_kind(PluginLayer::NativeProcess);
        assert_eq!(manifest.kind, PluginLayer::NativeProcess);
    }

    #[test]
    fn plugin_api_version_is_semver() {
        let parts: Vec<&str> = PLUGIN_API_VERSION.split('.').collect();
        assert_eq!(parts.len(), 3, "API 版本应为 MAJOR.MINOR.PATCH");
        assert!(parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit())));
    }
}
