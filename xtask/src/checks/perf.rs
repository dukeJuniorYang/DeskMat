//! 性能基线门禁（对应 G6.1 / G6.2，口径见 roadmap §5-三）。
//!
//! 阈值见 [`super::limits`]：冷启动 P90 与空闲常驻内存。采样需启动真实桌面进程并在
//! 界面可见 / 空闲稳定后取私有工作集，当前为预留骨架：未接入进程采样前打印口径并退出成功。

use super::limits::{COLD_START_P90_LIMIT_MS, IDLE_RESIDENT_LIMIT_MIB};

/// 性能基线检查占位：打印冷启动与空闲内存阈值；R3 接入后在此启动进程采样并取 P90 判定。
pub(crate) fn check() -> bool {
    eprintln!(
        "性能基线（预留）：冷启动 P90 ≤ {COLD_START_P90_LIMIT_MS}ms，空闲常驻 ≤ {IDLE_RESIDENT_LIMIT_MIB} MiB；\
         待真实进程采样接入后按阈值判定。"
    );
    true
}
