//! 指标门禁阈值常量（对应清单 G2.1 / G6.1 / G6.2 / H6.1，口径见 roadmap §5-三）。
//!
//! 这些常量先固化为本地基线，供后续覆盖率 / 性能 / 体积检查复用；采集与判定本体
//! 依赖 CI 工具链（llvm-cov）或真实桌面进程采样，当前 R3 阶段前不接入阻断门禁。

/// G2.1：`deskmat-core` 行覆盖率门禁线（百分比）。
///
/// platform / plugin-wasm / shell 先只出覆盖率报告、不设门禁线。
pub(crate) const CORE_COVERAGE_MIN_PERCENT: u8 = 80;

/// G6.1：冷启动 P90 上限（毫秒），口径为进程启动到主栏可见（含日志 / 配置 / 插件扫描）。
pub(crate) const COLD_START_P90_LIMIT_MS: u64 = 500;

/// G6.2：空闲常驻内存上限（MiB），不含外部插件；按进程私有工作集采样。
pub(crate) const IDLE_RESIDENT_LIMIT_MIB: u64 = 80;

/// H6.1：release 产物体积相对基线的告警比例（+10%）。
///
/// 基线取当前 release 构建实测值并固化；超过基线该比例即告警，是否阻断在发布阶段再定。
pub(crate) const SIZE_REGRESSION_RATIO: f64 = 0.10;
