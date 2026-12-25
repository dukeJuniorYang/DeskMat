//! # deskmat-core
//!
//! 领域层（端口层）。**这个 crate 不依赖 Windows、不依赖 UI 框架、不依赖任何渲染器。**
//!
//! 它只回答一个问题：DeskMat 需要哪些能力，以及这些能力的调用契约是什么。
//!
//! ## 设计约定
//!
//! 1. 每个能力一个文件，每个能力一个 trait。
//! 2. 具体"怎么做到"由 `deskmat-platform-win32` 等适配器 crate 实现。
//! 3. 上层模块只能依赖本 crate 的 trait，不能依赖具体实现。
//! 4. 新增平台支持时，只需新增一个实现 crate，本文件不动。
//!
//! ## 模块一览
//!
//! | 模块 | 职责 |
//! |---|---|
//! | [`error`] | 统一错误类型 |
//! | [`types`] | 跨模块共享的值对象 |
//! | [`appbar`] | 桌面边缘占位（AppBar） |
//! | [`surface`] | 可绘制表面（窗口） |
//! | [`theme`] | 系统主题来源 |
//! | [`plugin`] | 插件契约与宿主上下文 |
//! | [`bus`] | 模块间事件总线 |

pub mod appbar;
pub mod bus;
pub mod error;
pub mod plugin;
pub mod surface;
pub mod theme;
pub mod types;

pub use error::{Error, Result};
pub use types::{Edge, Rect, ThemeMode};
