//! 插件契约与宿主上下文。
//!
//! 这是插件生态的对外契约，改动需要遵守语义化版本。
//!
//! 约定：
//! - 插件只通过 [`PluginContext`] 与宿主交互，不直接持有任何平台句柄。
//! - 宿主通过 [`Plugin`] 驱动插件生命周期。

use crate::error::Result;
use std::any::Any;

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
/// 标记 `#[non_exhaustive]`：后续会补 `kind`（L0~L3）、`manifestVersion`、
/// `engines` 等字段。插件作者用 [`Manifest::new`] 加链式方法构造，不要写字面量。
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
}

impl Manifest {
    /// 构造清单，预览方式默认 [`PreviewKind::None`]、能力列表为空。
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

/// 插件本体。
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
