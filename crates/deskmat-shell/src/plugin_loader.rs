//! 插件目录扫描与清单归集（ADR-0005、C6.1 / C6.2）。
//!
//! 逐目录读取 `manifest.json`，经 shell DTO 映射为 core [`Manifest`] 并校验；
//! 单个目录失败只记入 [`LoadReport::failed`]，不中断其余条目。清单解析 / 校验的
//! 纯决策在 core，本模块只做文件读取、JSON 映射与批次归集。

use std::fs;
use std::path::Path;

use deskmat_core::plugin::{
    EngineRequirement, LoadFailure, LoadOutcome, LoadReport, Manifest, PluginLayer, PreviewKind,
    SemVer, PLUGIN_API_VERSION,
};
use serde_json::Value;

use crate::plugin_dirs::{is_valid_id, wasm_asset_path, MANIFEST_FILE};

/// 当前宿主 API 版本（解析失败时回退 0.1.0）。
pub fn current_host_version() -> SemVer {
    SemVer::parse(PLUGIN_API_VERSION).unwrap_or(SemVer {
        major: 0,
        minor: 1,
        patch: 0,
    })
}

/// 扫描插件根目录，把每个子目录归集为成功 / 失败结果；目录不存在时返回空报告。
pub fn scan_plugins(plugins_root: &Path, host: &SemVer) -> LoadReport {
    let mut report = LoadReport::new();
    let Ok(entries) = fs::read_dir(plugins_root) else {
        return report;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let label = entry.file_name().to_string_lossy().into_owned();
        scan_one(&path, &label, host, &mut report);
    }
    report
}

/// 读取 L1（WASM）插件模块字节；缺失 / 不可读时返回可读问题明细。
///
/// 只读文件并回传字节，不做编译 / 实例化；模块合法性由运行时适配器判定。
/// 非 WASM 分层（L0 / L2 / L3）不调用本函数。
pub fn read_wasm_module(dir: &Path) -> Result<Vec<u8>, String> {
    let path = wasm_asset_path(dir);
    fs::read(&path).map_err(|err| format!("读取 WASM 模块失败 ({}): {err}", path.display()))
}

/// 处理单个插件目录：读清单 → 映射 → 校验，结果计入报告。
fn scan_one(dir: &Path, label: &str, host: &SemVer, report: &mut LoadReport) {
    let manifest_path = dir.join(MANIFEST_FILE);
    let text = match fs::read_to_string(&manifest_path) {
        Ok(text) => text,
        Err(err) => {
            report.push(LoadOutcome::Failed(LoadFailure::new(
                label,
                None,
                vec![format!("读取清单失败: {err}")],
            )));
            return;
        }
    };

    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(err) => {
            report.push(LoadOutcome::Failed(LoadFailure::new(
                label,
                None,
                vec![format!("清单 JSON 非法: {err}")],
            )));
            return;
        }
    };

    let (manifest, plugin_id, mut issues) = manifest_from_value(&value);

    if !is_valid_id(label) {
        issues.push(format!("目录名非法: {label}"));
    }
    if let Some(ref pid) = plugin_id {
        if *pid != label {
            issues.push(format!("目录名与清单 id 不一致: {label} != {pid}"));
        }
    }

    let check = manifest.validate(host);
    if !check.accepted {
        issues.extend(check.issues);
    }

    if issues.is_empty() {
        report.push(LoadOutcome::Loaded(manifest));
    } else {
        report.push(LoadOutcome::Failed(LoadFailure::new(
            label, plugin_id, issues,
        )));
    }
}

/// 把清单 JSON 映射为 core [`Manifest`]；返回清单、可解析出的 id 与问题明细。
fn manifest_from_value(value: &Value) -> (Manifest, Option<String>, Vec<String>) {
    let mut issues = Vec::new();

    let id = str_field(value, "id");
    let display_name = str_field(value, "displayName");
    let version = str_field(value, "version");
    let icon = str_field(value, "icon").unwrap_or_default();

    if id.is_none() {
        issues.push("缺少必填字段: id".to_string());
    }
    if display_name.is_none() {
        issues.push("缺少必填字段: displayName".to_string());
    }
    if version.is_none() {
        issues.push("缺少必填字段: version".to_string());
    }

    let mut manifest = Manifest::new(
        id.clone().unwrap_or_default(),
        display_name.unwrap_or_default(),
        version.unwrap_or_default(),
        icon,
    );

    if let Some(capabilities) = value.get("capabilities").and_then(|c| c.as_array()) {
        let caps = capabilities
            .iter()
            .filter_map(|c| c.as_str().map(str::to_string))
            .collect();
        manifest = manifest.with_capabilities(caps);
    }

    if let Some(kind) = value.get("kind").and_then(|k| k.as_str()) {
        match layer_from_str(kind) {
            Some(layer) => manifest = manifest.with_kind(layer),
            None => issues.push(format!("未知插件分层: {kind}")),
        }
    }

    if let Some(preview) = value.get("preview").and_then(|p| p.as_str()) {
        if let Some(kind) = preview_from_str(preview) {
            manifest = manifest.with_preview(kind);
        } else {
            issues.push(format!("未知预览方式: {preview}"));
        }
    }

    if let Some(interval_ms) = value.get("pollInterval").and_then(|p| p.as_u64()) {
        if interval_ms == 0 {
            issues.push("pollInterval 不得为 0".to_string());
        } else {
            manifest =
                manifest.with_poll_interval(Some(std::time::Duration::from_millis(interval_ms)));
        }
    }

    if let Some(engines) = value.get("engines").and_then(|e| e.as_object()) {
        let deskmat = engines
            .get("deskmat")
            .and_then(|d| d.as_str())
            .unwrap_or(PLUGIN_API_VERSION);
        manifest = manifest.with_engines(EngineRequirement::new(deskmat));
    }

    if let Some(schema_version) = str_field(value, "manifestVersion") {
        manifest = manifest.with_manifest_version(schema_version);
    }

    (manifest, id, issues)
}

/// 从字符串解析插件分层；未知值返回 `None`。
fn layer_from_str(raw: &str) -> Option<PluginLayer> {
    match raw {
        "declarative" => Some(PluginLayer::Declarative),
        "wasm" => Some(PluginLayer::Wasm),
        "panel" => Some(PluginLayer::Panel),
        "native-process" => Some(PluginLayer::NativeProcess),
        _ => None,
    }
}

/// 从字符串解析预览方式；未知值返回 `None`。
fn preview_from_str(raw: &str) -> Option<PreviewKind> {
    match raw {
        "none" => Some(PreviewKind::None),
        "buttons" => Some(PreviewKind::Buttons),
        "live" => Some(PreviewKind::Live),
        _ => None,
    }
}

/// 读取对象中的字符串字段。
fn str_field(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(|v| v.as_str()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::SystemTime;

    fn test_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("deskmat-plugins-{tag}-{stamp}"))
    }

    fn write_manifest(dir: &Path, json: &str) -> std::io::Result<()> {
        fs::create_dir_all(dir)?;
        fs::write(dir.join(MANIFEST_FILE), json)?;
        Ok(())
    }

    #[test]
    fn scan_separates_valid_and_invalid_without_abort() -> std::io::Result<()> {
        let root = test_dir("scan");
        let host = current_host_version();

        let ok = root.join("clock");
        write_manifest(
            &ok,
            r#"{ "id": "clock", "displayName": "时钟", "version": "1.0.0", "icon": "icon.png" }"#,
        )?;

        let bad_json = root.join("weather");
        write_manifest(&bad_json, "{ not json")?;

        let missing = root.join("notes");
        write_manifest(&missing, r#"{ "id": "notes" }"#)?;

        let report = scan_plugins(&root, &host);

        assert_eq!(report.loaded_count(), 1);
        assert_eq!(report.failed_count(), 2);
        assert!(report.has_failures());
        assert_eq!(report.loaded[0].id, "clock");

        let weather = report.failed.iter().find(|f| f.source == "weather");
        assert!(weather.is_some(), "非法 JSON 必须计入失败");
        let notes = report.failed.iter().find(|f| f.source == "notes");
        if let Some(notes) = notes {
            assert!(notes.issues.iter().any(|i| i.contains("displayName")));
            assert!(notes.issues.iter().any(|i| i.contains("version")));
        } else {
            return Err(std::io::Error::other("缺字段插件必须计入失败"));
        }

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn rejects_directory_name_mismatch() -> std::io::Result<()> {
        let root = test_dir("mismatch");
        let host = current_host_version();
        let dir = root.join("clock");
        write_manifest(
            &dir,
            r#"{ "id": "weather", "displayName": "天气", "version": "1.0.0", "icon": "icon.png" }"#,
        )?;

        let report = scan_plugins(&root, &host);
        assert_eq!(report.loaded_count(), 0);
        assert_eq!(report.failed_count(), 1);
        assert!(report.failed[0].issues.iter().any(|i| i.contains("不一致")));

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn rejects_engines_version_mismatch() -> std::io::Result<()> {
        let root = test_dir("compat");
        let host = current_host_version();
        let dir = root.join("clock");
        write_manifest(
            &dir,
            r#"{ "id": "clock", "displayName": "时钟", "version": "1.0.0", "icon": "icon.png", "engines": { "deskmat": "99.0.0" } }"#,
        )?;

        let report = scan_plugins(&root, &host);
        assert_eq!(report.loaded_count(), 0);
        assert_eq!(report.failed_count(), 1);
        let issue = report.failed[0].issues.join(";");
        assert!(issue.contains("engines.deskmat"));
        assert!(issue.contains("99.0.0"));
        assert!(issue.contains(&host.to_string()));

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn missing_root_yields_empty_report() {
        let root = test_dir("missing");
        let host = current_host_version();
        let report = scan_plugins(&root, &host);
        assert_eq!(report.loaded_count(), 0);
        assert_eq!(report.failed_count(), 0);
    }

    #[test]
    fn rejects_unknown_manifest_schema_version() -> std::io::Result<()> {
        let root = test_dir("schemaver");
        let host = current_host_version();
        let dir = root.join("clock");
        write_manifest(
            &dir,
            r#"{ "id": "clock", "displayName": "时钟", "version": "1.0.0", "manifestVersion": "99", "icon": "icon.png" }"#,
        )?;

        let report = scan_plugins(&root, &host);
        assert_eq!(report.loaded_count(), 0);
        assert_eq!(report.failed_count(), 1);
        let issue = report.failed[0].issues.join(";");
        assert!(issue.contains("schema 版本"), "issues: {issue}");

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn read_wasm_module_returns_bytes_and_reports_missing() -> std::io::Result<()> {
        let root = test_dir("asset");
        let dir = root.join("clock");
        fs::create_dir_all(&dir)?;
        let bytes: Vec<u8> = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
        fs::write(wasm_asset_path(&dir), &bytes)?;

        let loaded = match read_wasm_module(&dir) {
            Ok(bytes) => bytes,
            Err(err) => return Err(std::io::Error::other(err)),
        };
        assert_eq!(loaded, bytes);

        let missing = root.join("nope");
        let absent = read_wasm_module(&missing);
        assert!(absent.is_err());
        if let Err(msg) = absent {
            assert!(msg.contains("读取 WASM 模块失败"));
        }

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }
}
