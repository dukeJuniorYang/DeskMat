//! 覆盖率门禁（对应 G2.1，口径见 roadmap §5-三）。
//!
//! 采集工具为 `cargo llvm-cov`（Rust 官方 LLVM 覆盖）；`deskmat-core` 行覆盖率门禁线
//! 见 [`super::limits::CORE_COVERAGE_MIN_PERCENT`]，platform / plugin-wasm / shell 先只出
//! 报告、不设线。采集与判定依赖 CI 工具链，当前为预留骨架：未接入时打印口径并退出成功。

use super::limits::CORE_COVERAGE_MIN_PERCENT;

/// 覆盖率检查占位：打印门禁线与工具口径；R3 接入 CI 后在此跑 `llvm-cov` 并按线判定。
pub(crate) fn check() -> bool {
    eprintln!(
        "覆盖率门禁（预留）：core 行覆盖 ≥ {CORE_COVERAGE_MIN_PERCENT}% 设线，其余 crate 仅出报告；\
         工具 `cargo llvm-cov`，待 R3 接入 CI 后采集并判定。"
    );
    true
}
