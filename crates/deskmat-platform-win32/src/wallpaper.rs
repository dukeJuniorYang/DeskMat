//! 桌面壁纸明暗采样（平台层）。
//!
//! 解码当前壁纸位图，按平均相对亮度判定应使用浅色还是深色界面令牌。
//! 路径缺失、文件不存在、解码失败或格式不支持时返回 [`None`]，由调用方
//! 回退到系统主题模式，本模块不panic、不抛未处理错误。

use std::path::{Path, PathBuf};

use deskmat_core::types::ThemeMode;
use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};

/// 注册表子键：桌面。
const DESKTOP_SUBKEY: PCWSTR = w!(r"Control Panel\Desktop");
/// 值名：壁纸文件路径（纯色背景时为空字符串）。
const WALLPAPER_VALUE: PCWSTR = w!("WallPaper");

/// 亮度阈值（0–255，BT.601 加权相对亮度）：不低于阈值判浅色，否则判深色。
const LUMINANCE_THRESHOLD: u32 = 128;

/// 降采样网格边长：采样点约为该尺寸见方，避免大图逐像素遍历。
const SAMPLE_GRID: u32 = 32;

/// 解码并采样当前壁纸，返回建议的深浅模式；任何失败均回退 `None`。
pub(crate) fn wallpaper_mode() -> Option<ThemeMode> {
    let path = resolve_wallpaper_path()?;
    sample_mode(&path)
}

/// 对指定图片文件解码采样，返回建议的深浅模式；解码失败返回 `None`。
fn sample_mode(path: &Path) -> Option<ThemeMode> {
    let reader = image::ImageReader::open(path).ok()?;
    let reader = reader.with_guessed_format().ok()?;
    let image = reader.decode().ok()?;
    let rgb = image.to_rgb8();

    let (width, height) = rgb.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let step = (width.max(height) / SAMPLE_GRID).max(1);

    let mut sum: u64 = 0;
    let mut count: u64 = 0;
    let mut y = 0;
    while y < height {
        let mut x = 0;
        while x < width {
            let pixel = rgb.get_pixel(x, y);
            let [r, g, b] = pixel.0;
            let luminance = (299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b)) / 1000;
            sum += u64::from(luminance);
            count += 1;
            x += step;
        }
        y += step;
    }

    if count == 0 {
        return None;
    }
    let average = (sum / count) as u32;
    Some(if average >= LUMINANCE_THRESHOLD {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    })
}

/// 解析当前壁纸文件路径：优先注册表登记的文件，缺失时回退系统转码缓存。
fn resolve_wallpaper_path() -> Option<PathBuf> {
    if let Some(registered) = read_sz(DESKTOP_SUBKEY, WALLPAPER_VALUE) {
        let trimmed = registered.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }

    let appdata = std::env::var_os("APPDATA")?;
    let cached = PathBuf::from(appdata).join("Microsoft\\Windows\\Themes\\TranscodedWallpaper");
    cached.exists().then_some(cached)
}

/// 读取一个 `REG_SZ` 值；不存在或失败时返回 `None`。
#[allow(unsafe_code)]
fn read_sz(subkey: PCWSTR, value: PCWSTR) -> Option<String> {
    // SAFETY: subkey/value 指向有效静态字符串；buffer 与 size 为有效本地变量。
    unsafe {
        let mut size: u32 = 0;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        );
        if status.0 != 0 {
            return None;
        }

        let mut buffer: Vec<u16> = Vec::with_capacity((size as usize) / 2 + 1);
        let mut actual = size;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut actual),
        );
        if status.0 != 0 {
            return None;
        }
        buffer.set_len((actual as usize) / 2);
        let ended = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        let value = String::from_utf16_lossy(&buffer[..ended])
            .trim_end_matches('\0')
            .to_string();
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmat_core::error::Error;
    use image::{ImageBuffer, Rgb};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn stamp() -> u128 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    }

    fn solid_png(dir: &Path, rgb: [u8; 3], name: &str) -> deskmat_core::error::Result<PathBuf> {
        let image: ImageBuffer<Rgb<u8>, _> = ImageBuffer::from_pixel(8, 8, Rgb(rgb));
        let path = dir.join(name);
        image
            .save(&path)
            .map_err(|e| Error::InvalidState(e.to_string()))?;
        Ok(path)
    }

    #[test]
    fn white_wallpaper_resolves_to_light() -> deskmat_core::error::Result<()> {
        let dir = std::env::temp_dir().join(format!("deskmat-wall-light-{}", stamp()));
        fs::create_dir_all(&dir)?;
        let path = solid_png(&dir, [255, 255, 255], "white.png")?;

        let mode = sample_mode(&path);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(mode, Some(ThemeMode::Light), "纯白壁纸应判浅色");
        Ok(())
    }

    #[test]
    fn black_wallpaper_resolves_to_dark() -> deskmat_core::error::Result<()> {
        let dir = std::env::temp_dir().join(format!("deskmat-wall-dark-{}", stamp()));
        fs::create_dir_all(&dir)?;
        let path = solid_png(&dir, [0, 0, 0], "black.png")?;

        let mode = sample_mode(&path);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(mode, Some(ThemeMode::Dark), "纯黑壁纸应判深色");
        Ok(())
    }

    #[test]
    fn deep_blue_wallpaper_resolves_to_dark() -> deskmat_core::error::Result<()> {
        let dir = std::env::temp_dir().join(format!("deskmat-wall-blue-{}", stamp()));
        fs::create_dir_all(&dir)?;
        // 深蓝 #1B3A6B：亮度加权后远低于阈值，应判深色。
        let path = solid_png(&dir, [27, 58, 107], "blue.png")?;

        let mode = sample_mode(&path);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(mode, Some(ThemeMode::Dark), "深蓝壁纸应判深色");
        Ok(())
    }

    #[test]
    fn missing_path_returns_none() -> deskmat_core::error::Result<()> {
        let dir = std::env::temp_dir().join(format!("deskmat-wall-miss-{}", stamp()));
        let path = dir.join("absent.png");
        assert_eq!(sample_mode(&path), None, "不存在的图片应回退 None");
        Ok(())
    }

    #[test]
    fn non_image_bytes_return_none() -> deskmat_core::error::Result<()> {
        let dir = std::env::temp_dir().join(format!("deskmat-wall-bad-{}", stamp()));
        fs::create_dir_all(&dir)?;
        let path = dir.join("fake.png");
        fs::write(&path, b"not an image")?;

        let mode = sample_mode(&path);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(mode, None, "非法图片字节应回退 None");
        Ok(())
    }
}
