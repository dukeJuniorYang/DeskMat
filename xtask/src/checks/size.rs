//! 产物体积门禁（对应 H6.1，口径见 roadmap §5-三）。
//!
//! 告警线见 [`super::limits::SIZE_REGRESSION_RATIO`]：release 二进制相对基线实测值
//! 上浮该比例即告警。基线快照待发布构建固化；当前为预留骨架：只读统计现有 release 产物
//! 大小并打印口径，不做阻断判定。

use std::fs;
use std::path::Path;

use super::limits::SIZE_REGRESSION_RATIO;

/// 体积基线检查占位：统计 release 二进制大小；R3/发布阶段固化基线后在此按比例判定。
pub(crate) fn check(root: &Path) -> bool {
    let binary = root.join("target").join("release").join("deskmat.exe");
    let ratio_pct = (SIZE_REGRESSION_RATIO * 100.0).round() as u8;

    match fs::metadata(&binary) {
        Ok(meta) => {
            let mib = meta.len() as f64 / 1024.0 / 1024.0;
            eprintln!(
                "产物体积（预留）：当前 release 二进制 {:.2} MiB；基线固化后上浮 {ratio_pct}% 告警。",
                mib
            );
        }
        Err(_) => eprintln!(
            "产物体积（预留）：未找到 {}，先执行 release 构建；基线固化后上浮 {ratio_pct}% 告警。",
            binary.display()
        ),
    }
    true
}
