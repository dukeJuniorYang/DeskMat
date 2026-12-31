//! 主栏图标资源加载与多尺寸缓存。
//!
//! 图标按「路径 + 边长」缓存：DPI 变化时边长变化，同一路径会按新尺寸重新加载，
//! 从而在 100% / 150% / 200% 缩放下取得该尺寸下最清晰的一档。
//!
//! 支持两种容器：
//!
//! - `.ico`：Windows 图标容器，天然内嵌多尺寸，交给 `LoadImageW` 按请求边长挑选最接近的一档；
//! - `.png`：单尺寸位图，经 WIC 解码并缩放到请求边长，再合成为 `HICON`（透明度由 PNG 的
//!   alpha 通道带出，缩小用 Fant 过滤保边缘）。
//!
//! 其余格式（含 `.svg` 等矢量）返回 `None`，由主栏绘制侧降级为首字母占位块。

use std::collections::HashMap;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{GENERIC_READ, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    HBITMAP,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, LoadImageW, HICON, ICONINFO, IMAGE_ICON, LR_LOADFROMFILE,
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
                // SAFETY: 句柄由本缓存的加载路径取得且未转交他人；每个只销毁一次。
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
    matches!(extension(path), Some(ext) if ext == "ico" || ext == "png")
}

/// 取小写扩展名，非 UTF-8 或缺失时为 `None`。
fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
}

/// 从磁盘加载单个图标，按扩展名分派到 `.ico` / `.png` 两条路径。
#[allow(unsafe_code)]
fn load_icon(path: &Path, size: i32) -> Option<HICON> {
    // 扩展名白名单先行：`.svg` 等矢量格式不走任何解码路径，直接交给占位块。
    if !is_supported(path) || !path.is_file() {
        return None;
    }
    match extension(path)?.as_str() {
        // SAFETY: 路径为 NUL 结尾宽字符串，指针在调用期间有效；LR_LOADFROMFILE 表示从文件读取。
        "ico" => unsafe { load_ico(path, size) },
        "png" => load_png(path, size),
        _ => None,
    }
}

/// 按请求边长由 `LoadImageW` 从 `.ico` 中挑选最接近的一档。
#[allow(unsafe_code)]
unsafe fn load_ico(path: &Path, size: i32) -> Option<HICON> {
    let wide = wide_path(path);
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

/// 把路径转成 NUL 结尾宽字符串（`LoadImageW` / WIC 都吃 PCWSTR）。
#[allow(unsafe_code)]
fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// WIC 解码 PNG → 32bpp 预乘 BGRA → 与 DIB 位图合成 `HICON`。
///
/// 缩放交给 WIC 画刷（`WICBitmapInterpolationModeFant`）：单尺寸 PNG 在 150% / 200% 下
/// 仍按目标边长重采样，避免 `DrawIconEx` 把原图直接拉伸。
#[allow(unsafe_code)]
fn load_png(path: &Path, size: i32) -> Option<HICON> {
    let _com = ComGuard::acquire()?;
    // SAFETY: 以下全部为 Win32 调用，入参取自本函数内有效对象，句柄在返回前配对释放。
    unsafe { decode_png(path, size) }
}

#[allow(unsafe_code)]
unsafe fn decode_png(path: &Path, size: i32) -> Option<HICON> {
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let wide = wide_path(path);
    let decoder = unsafe {
        factory.CreateDecoderFromFilename(
            PCWSTR(wide.as_ptr()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
    }
    .ok()?;
    let frame = unsafe { decoder.GetFrame(0) }.ok()?;
    let scaler = unsafe { factory.CreateBitmapScaler() }.ok()?;
    let edge = size as u32;
    unsafe { scaler.Initialize(&frame, edge, edge, WICBitmapInterpolationModeFant) }.ok()?;
    let converter = unsafe { factory.CreateFormatConverter() }.ok()?;
    unsafe {
        converter.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
    }
    .ok()?;

    // 颜色位图：32bpp 自顶向下 DIB，解出的像素直接落进它的内存。
    let mut header = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: size,
        biHeight: -size,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: 0,
        ..Default::default()
    };
    header.biSizeImage = (size * size * 4) as u32;
    let bmi = BITMAPINFO {
        bmiHeader: header,
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let color = unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) };
    let Ok(color) = color else {
        return None;
    };
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(color);
        }
        return None;
    }
    let stride = edge * 4;
    let buffer = unsafe {
        std::slice::from_raw_parts_mut(bits as *mut u8, (stride as usize) * (edge as usize))
    };
    if unsafe { converter.CopyPixels(std::ptr::null(), stride, buffer) }.is_err() {
        unsafe {
            let _ = DeleteObject(color);
        }
        return None;
    }

    // 掩码位图：1bpp 全 0（全不透明），可见度交给 32bpp 的 alpha 通道。
    let mask = unsafe { CreateBitmap(size, size, 1, 1, None) };
    if mask.is_invalid() {
        unsafe {
            let _ = DeleteObject(color);
        }
        return None;
    }
    let info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = unsafe { CreateIconIndirect(&info) };
    // 图标已由 CreateIconIndirect 复制，两张位图此后不再需要。
    unsafe {
        delete_bitmap(mask);
        delete_bitmap(color);
    }
    icon.ok()
}

/// 释放位图句柄（无效句柄静默跳过）。
#[allow(unsafe_code)]
unsafe fn delete_bitmap(bitmap: HBITMAP) {
    if !bitmap.is_invalid() {
        unsafe {
            let _ = DeleteObject(bitmap);
        }
    }
}

/// 本次解码期间的 COM 套间所有权。
///
/// WIC 工厂是套间内对象：本线程若还没初始化 COM，就临时初始化并在作用域结束时
/// 反初始化；若线程已在别的套间里（`RPC_E_CHANGED_MODE`），沿用现有套间继续用。
struct ComGuard {
    owned: bool,
}

impl ComGuard {
    /// 进入可用 COM 套间；返回 `None` 表示初始化失败且现有套间不可用。
    #[allow(unsafe_code)]
    fn acquire() -> Option<Self> {
        // SAFETY: 与 CoUninitialize 成对；只在本次调用是否需要配对清理由 owned 标记。
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Some(Self { owned: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Some(Self { owned: false })
        } else {
            None
        }
    }
}

impl Drop for ComGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: 与 acquire 中的 CoInitializeEx 一一配对。
            unsafe { CoUninitialize() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::{GetObjectW, BITMAP, HGDIOBJ};
    use windows::Win32::UI::WindowsAndMessaging::GetIconInfo;

    /// 16×16、透明底上画一个圆点的 PNG，用于验证解码、缩放与句柄合成。
    const PNG_FIXTURE: &[u8] = include_bytes!("../tests/fixtures/bar-icon.png");

    #[test]
    fn rejects_unsupported_extension() {
        assert!(!is_supported(Path::new("icon.svg")));
        assert!(!is_supported(Path::new("icon.bmp")));
        assert!(!is_supported(Path::new("icon")));
        assert!(is_supported(Path::new("icon.ICO")));
        assert!(is_supported(Path::new("icon.PnG")));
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
        assert!(cache
            .load(Path::new("C:/definitely/not/here/icon.png"), 28)
            .is_none());
    }

    /// 把内嵌 PNG 落成临时文件，返回路径与清理守卫。
    fn write_fixture(tag: &str) -> Option<std::path::PathBuf> {
        let path =
            std::env::temp_dir().join(format!("deskmat-icon-{tag}-{}.png", std::process::id()));
        std::fs::write(&path, PNG_FIXTURE).ok()?;
        Some(path)
    }

    #[test]
    fn png_decodes_into_icon_at_requested_size() {
        let Some(path) = write_fixture("decode") else {
            return;
        };
        let mut cache = IconCache::new();
        let icon = cache.load(&path, 24);
        assert!(icon.is_some(), "内嵌 PNG 应能解码为 HICON");
        let measured = icon.map(icon_color_size);
        // 颜色位图边长即缩放结果：PNG 原图 16×16，请求 24 时应由 WIC 放大到 24。
        assert_eq!(measured, Some((24, 24)), "PNG 应缩放到请求边长");
        cache.clear();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn png_handle_is_cached_per_size() {
        let Some(path) = write_fixture("cache") else {
            return;
        };
        let mut cache = IconCache::new();
        let first = cache.load(&path, 32);
        let again = cache.load(&path, 32);
        assert!(first.is_some(), "内嵌 PNG 应能解码为 HICON");
        assert_eq!(first.map(|icon| icon.0), again.map(|icon| icon.0));
        // 换边长会重新解码出另一档句柄。
        let other = cache.load(&path, 20);
        assert_eq!(other.map(icon_color_size), Some((20, 20)));
        cache.clear();
        let _ = std::fs::remove_file(&path);
    }

    /// 读取图标颜色位图的像素尺寸（查完立即释放 `GetIconInfo` 借出的两张位图）。
    #[allow(unsafe_code)]
    fn icon_color_size(icon: HICON) -> (i32, i32) {
        // SAFETY: icon 由本模块合成且仍由调用方持有；GetIconInfo 输出的位图由这里释放。
        unsafe {
            let mut info = ICONINFO::default();
            if GetIconInfo(icon, &mut info).is_err() {
                return (0, 0);
            }
            let mut probe = BITMAP::default();
            let copied = GetObjectW(
                HGDIOBJ(info.hbmColor.0),
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut probe as *mut BITMAP as *mut std::ffi::c_void),
            );
            delete_bitmap(info.hbmColor);
            delete_bitmap(info.hbmMask);
            if copied > 0 {
                (probe.bmWidth, probe.bmHeight)
            } else {
                (0, 0)
            }
        }
    }
}
