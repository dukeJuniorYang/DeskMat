//! 栏体背景快照：抓一次栏体背后的屏幕像素，模糊 + 压色后当作栏体底色。
//!
//! Win11 任务栏的底色是「壁纸模糊 + 主题压色」。未公开的 Acrylic / backdrop 属性在
//! 本机实测不出效果，因此这里改用确定性做法：
//!
//! 1. 窗口还**没显示**时用 `BitBlt` 抓下它将要覆盖的那块屏幕（此时那块屏是壁纸）；
//! 2. 用 [`deskmat_core::backdrop::box_blur`] 近似高斯模糊；
//! 3. 用 [`deskmat_core::backdrop::tint`] 按皮肤压一层主题色，写回 DIB 位图；
//! 4. 绘制时直接 `BitBlt` 贴回窗口，与任务栏同源（同一张壁纸、同量级压色）。
//!
//! 主题切换不重抓屏幕（此时窗口已盖住目标区域），只按缓存的模糊原图重新压色。

use deskmat_core::backdrop::{box_blur, tint};
use deskmat_core::skin::BarSkin;
use deskmat_core::types::Rect;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
    SRCCOPY,
};

/// 模糊半径（物理像素）：接近 Win11 任务栏的模糊量级，抹平壁纸细节又保留明暗分布。
const BLUR_RADIUS: i32 = 18;

/// 一张栏体背景快照。
pub(crate) struct Backdrop {
    width: i32,
    height: i32,
    /// 已模糊、未压色的原始像素（RGBA8），换主题时据此重新压色，不必重抓屏幕。
    blurred: Vec<u8>,
    bitmap: HBITMAP,
    /// DIB 像素起始地址（随 `bitmap` 一起释放）。
    bits: *mut u8,
    /// 已选入 `bitmap` 的兼容 DC。
    dc: HDC,
}

#[allow(unsafe_code)]
impl Backdrop {
    /// 抓取屏幕上 `rect` 区域的像素并做好模糊。
    ///
    /// 返回 `None` 表示抓取失败（屏幕 DC 不可用、区域为空、拷贝失败等），
    /// 调用方应退回纯色填充。
    pub fn capture(rect: Rect) -> Option<Self> {
        if rect.w <= 0 || rect.h <= 0 {
            return None;
        }
        let width = rect.w;
        let height = rect.h;

        // SAFETY: 屏幕 DC 由系统提供；CreateCompatibleDC 返回本进程持有的内存 DC。
        // 失败时返回无效句柄，下面统一判空；所有 GDI 对象在 Drop 中释放。
        unsafe {
            let screen = GetDC(HWND::default());
            if screen.is_invalid() {
                return None;
            }
            let dc = CreateCompatibleDC(screen);
            if dc.is_invalid() {
                ReleaseDC(HWND::default(), screen);
                return None;
            }

            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // 负高度 = 自上而下的行序，与 `box_blur` 的逐行口径一致。
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut raw, None, 0) {
                Ok(handle) => handle,
                Err(_) => {
                    let _ = DeleteDC(dc);
                    ReleaseDC(HWND::default(), screen);
                    return None;
                }
            };
            if bitmap.is_invalid() || raw.is_null() {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                let _ = DeleteDC(dc);
                ReleaseDC(HWND::default(), screen);
                return None;
            }
            // 位图必须先选入 DC，`BitBlt` 才会写进这块 DIB 像素内存。
            SelectObject(dc, HGDIOBJ(bitmap.0));

            // 把屏幕上的目标区域拷进 DIB；失败说明该区域当前不可读，直接放弃。
            let copied = BitBlt(dc, 0, 0, width, height, screen, rect.x, rect.y, SRCCOPY).is_ok();
            ReleaseDC(HWND::default(), screen);
            if !copied {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                let _ = DeleteDC(dc);
                return None;
            }

            let bits = raw as *mut u8;
            let len = (width as usize) * (height as usize) * 4;
            let mut pixels = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
            box_blur(
                &mut pixels,
                width as usize,
                height as usize,
                BLUR_RADIUS as usize,
            );
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits, len);

            Some(Self {
                width,
                height,
                blurred: pixels,
                bitmap,
                bits,
                dc,
            })
        }
    }

    /// 按新皮肤重新压色（不重抓屏幕）。高对比度下压色不透明，等于纯色。
    pub fn retint(&mut self, skin: &BarSkin) {
        let mut pixels = self.blurred.clone();
        tint(
            &mut pixels,
            self.width as usize,
            self.height as usize,
            skin.surface,
            skin.surface_alpha,
        );
        // SAFETY: 像素缓冲长度与位图尺寸一致（均取自本对象），写入量相同。
        unsafe {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), self.bits, pixels.len());
        }
    }

    /// 把快照贴到目标 DC 的原点。
    ///
    /// 返回 `false` 表示尺寸不匹配（例如窗口刚变过厚度），调用方应退回纯色填充并重建快照。
    pub fn blit(&self, target: HDC, rect: Rect) -> bool {
        if rect.w != self.width || rect.h != self.height {
            return false;
        }
        // SAFETY: 两个 DC 均有效，像素区域与位图尺寸一致。
        unsafe {
            BitBlt(
                target,
                0,
                0,
                self.width,
                self.height,
                self.dc,
                0,
                0,
                SRCCOPY,
            )
            .is_ok()
        }
    }
}

#[allow(unsafe_code)]
impl Drop for Backdrop {
    fn drop(&mut self) {
        // SAFETY: 位图选在本对象的 DC 里，必须先删 DC 再删位图，否则删除会被系统拒绝。
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
        }
    }
}
