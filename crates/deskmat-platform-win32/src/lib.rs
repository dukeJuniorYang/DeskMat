//! # deskmat-platform-win32
//!
//! Windows 平台适配器。**只实现 `deskmat-core` 定义的接口，不含任何业务逻辑。**
//!
//! 模块划分（一个能力一个文件）：
//!
//! | 模块 | 实现的接口 |
//! |---|---|
//! | [`appbar`] | [`deskmat_core::appbar::AppBarHost`] |
//! | [`window`] | [`deskmat_core::surface::Surface`] |
//! | [`theme`] | [`deskmat_core::theme::ThemeSource`] |
//! | [`error`] | Win32 错误 → 统一错误 |
//!
//! ## 约定
//!
//! - 所有 `unsafe` 集中在本 crate，且每个 `unsafe` 块都要写明安全前提。
//! - 本 crate 不出现任何 UI 绘制逻辑。

#![allow(unsafe_code)]

pub mod appbar;
pub mod error;
pub mod theme;
pub mod window;

pub use appbar::Win32AppBar;
pub use theme::RegistryThemeSource;
pub use window::Win32Window;
