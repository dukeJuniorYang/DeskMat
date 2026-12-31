//! 主栏图标资源加载与多尺寸缓存。
//!
//! 图标按「路径 + 边长」缓存：DPI 变化时边长变化，同一路径会按新尺寸重新加载，
//! 从而在 100% / 150% / 200% 缩放下取得该尺寸下最清晰的一档（.ico 内嵌多尺寸时
//! 由 `LoadImageW` 按请求边长挑选）。
//!
//! 当前支持 `.ico`（Windows 图标容器，天然多尺寸）；其余格式（含 `.png`）返回
//! `None`，由主栏绘制侧降级为首字母占位块。PNG 解码经 WIC 的路径待图标格式定型后补。

use std::collections::HashMap;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, LoadImageW, HICON, IMAGE_ICON, LR_LOADFROMFILE,
};

/// 按「绝对路径 + 边长」缓存图标句柄。
///
/// 句柄所有权在本缓存：取出的是借用语义的副本，缓存析构时统一 `DestroyIcon`。
#[derive(Default)]
pub(crate) struct IconCache {
    entries: HashMap<(String, i32), Option<HICON>>,
}

impl IconCache {
    /// 建立空缓存。
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 取指定路径在指定边长下的图标；不支持或加载失败返回 `None`。
    ///
    /// 结果（含失败）一并缓存，避免每次重绘都重试磁盘 IO。
    pub(crate) fn load(&mut self, path: &Path, size: i32) -> Option<HICON> {
        let size = size.clamp(8, 256);
        let key = (path.to_string_lossy().into_owned(), size);
        if let Some(cached) = self.entries.get(&key) {
            return *cached;
        }
        let loaded = load_icon(path, size);
        self.entries.insert(key, loaded);
        loaded
    }

    /// 清空缓存并释放全部图标句柄。
    #[allow(unsafe_code)]
    pub(crate) fn clear(&mut self) {
        for (_, icon) in self.entries.drain() {
            if let Some(icon) = icon {
                // SAFETY: 句柄由本缓存的 LoadImageW 取得且未转交他人；每个只销毁一次。
                unsafe {
                    let _ = DestroyIcon(icon);
                }
            }
        }
    }
}

impl Drop for IconCache {
    fn drop(&mut self) {
        self.clear();
    }
}

/// 该路径是否为本模块支持的图标容器（按扩展名判定，大小写不敏感）。
fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ico"))
}

/// 从磁盘加载单个图标：按请求边长由 `LoadImageW` 挑选最接近的一档。
#[allow(unsafe_code)]
fn load_icon(path: &Path, size: i32) -> Option<HICON> {
    if !is_supported(path) || !path.is_file() {
        return None;
    }
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: 路径为 NUL 结尾宽字符串，指针在调用期间有效；LR_LOADFROMFILE 表示从文件读取。
    let handle = unsafe {
        LoadImageW(
            None,
            PCWSTR(wide.as_ptr()),
            IMAGE_ICON,
            size,
            size,
            LR_LOADFROMFILE,
        )
    };
    handle.ok().map(|handle| HICON(handle.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsupported_extension() {
        assert!(!is_supported(Path::new("icon.png")));
        assert!(!is_supported(Path::new("icon.svg")));
        assert!(is_supported(Path::new("icon.ICO")));
    }

    #[test]
    fn missing_file_loads_none() {
        let mut cache = IconCache::new();
        assert!(cache
            .load(Path::new("C:/definitely/not/here/icon.ico"), 28)
            .is_none());
        // 失败结果同样命中缓存：再次查询不重复访问磁盘。
        assert!(cache
            .load(Path::new("C:/definitely/not/here/icon.ico"), 28)
            .is_none());
    }

    #[test]
    fn png_path_is_not_loaded() {
        let mut cache = IconCache::new();
        assert!(cache
            .load(Path::new("C:/definitely/not/here/icon.png"), 28)
            .is_none());
    }
}
