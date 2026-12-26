//! 可选模块的特性开关装配点（A5）。
//!
//! 各可选模块由 shell crate 的 cargo feature 门控；未启用时对应模块不编译进二进制。
//! 模块的端口 trait 与测试替身随各自实现落地到 core / testing，本文件只做 feature 接线，
//! 不持有业务逻辑。

#[cfg(feature = "tray")]
pub mod tray;

#[cfg(feature = "auto-update")]
pub mod auto_update;

#[cfg(feature = "telemetry")]
pub mod telemetry;
