//! 栏体背景快照：模糊与压色。
//!
//! 平台层的做法是**取一次窗口背后那块屏幕像素**（`BitBlt`），在内存里做与任务栏同量级的
//! 模糊 + 压色，再把它当作栏体背景贴回窗口。这样不需要任何未公开的 Acrylic API，
//! 结果也与系统任务栏在同一壁纸下的观感一致（任务栏本身也是「模糊壁纸 + 主题压色」）。
//!
//! 本模块只放纯计算，方便单测：输入是 RGBA8 行优先缓冲，尺寸与实际像素一一对应。

/// 对 RGBA8 缓冲做可分离盒式模糊（两遍近似高斯），跳过 alpha 通道。
///
/// `radius` 为 0 或缓冲尺寸不匹配时直接返回，不做任何写入。
/// 边缘按夹取（clamp）处理，不做环绕，保证栏体边缘颜色不发黑。
pub fn box_blur(pixels: &mut [u8], width: usize, height: usize, radius: usize) {
    if radius == 0 || width == 0 || height == 0 || pixels.len() < width * height * 4 {
        return;
    }
    let mut scratch = pixels.to_vec();
    for _ in 0..2 {
        blur_axis(pixels, &mut scratch, width, height, radius, true);
        blur_axis(&scratch, pixels, width, height, radius, false);
    }
}

/// 单向盒式模糊：`src` → `dst`。`horizontal` 为真时沿 x 轴，否则沿 y 轴。
fn blur_axis(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    radius: usize,
    horizontal: bool,
) {
    let span = radius * 2 + 1;
    let mut line = vec![0u8; 4 * width.max(height)];
    if horizontal {
        for y in 0..height {
            let row = &src[y * width * 4..(y + 1) * width * 4];
            for x in 0..width {
                for (channel, slot) in line.iter_mut().enumerate().take(4) {
                    let mut sum = 0u32;
                    for offset in -(radius as isize)..=radius as isize {
                        let sx = (x as isize + offset).clamp(0, width as isize - 1) as usize;
                        sum += row[sx * 4 + channel] as u32;
                    }
                    *slot = (sum / span as u32) as u8;
                }
                let index = (y * width + x) * 4;
                dst[index..index + 4].copy_from_slice(&line[..4]);
            }
        }
    } else {
        for x in 0..width {
            for y in 0..height {
                for (channel, slot) in line.iter_mut().enumerate().take(4) {
                    let mut sum = 0u32;
                    for offset in -(radius as isize)..=radius as isize {
                        let sy = (y as isize + offset).clamp(0, height as isize - 1) as usize;
                        sum += src[(sy * width + x) * 4 + channel] as u32;
                    }
                    *slot = (sum / span as u32) as u8;
                }
                let index = (y * width + x) * 4;
                dst[index..index + 4].copy_from_slice(&line[..4]);
            }
        }
    }
}

/// 用主题压色混合整块背景：`out = round(color * a + src * (1 - a))`。
///
/// `color` 为 `0xRRGGBB`；`alpha` 为 0 时原样保留（完全透出壁纸），255 时整块变纯色。
/// alpha 通道统一置 255，因为快照要当不透明位图贴回窗口。
pub fn tint(pixels: &mut [u8], width: usize, height: usize, color: u32, alpha: u8) {
    if width == 0 || height == 0 || pixels.len() < width * height * 4 {
        return;
    }
    let weight = alpha as u32;
    let inverse = 255 - weight;
    let target = [(color >> 16) & 0xFF, (color >> 8) & 0xFF, color & 0xFF];
    for index in (0..width * height * 4).step_by(4) {
        for (channel, want) in target.iter().enumerate() {
            let mixed = (want * weight + pixels[index + channel] as u32 * inverse + 127) / 255;
            pixels[index + channel] = mixed as u8;
        }
        pixels[index + 3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: usize, height: usize, value: [u8; 3]) -> Vec<u8> {
        let mut pixels = vec![0u8; width * height * 4];
        for index in (0..pixels.len()).step_by(4) {
            pixels[index] = value[0];
            pixels[index + 1] = value[1];
            pixels[index + 2] = value[2];
            pixels[index + 3] = 255;
        }
        pixels
    }

    #[test]
    fn blur_keeps_uniform_area_unchanged() {
        let mut pixels = solid(8, 4, [128, 64, 32]);
        box_blur(&mut pixels, 8, 4, 1);
        for index in (0..pixels.len()).step_by(4) {
            assert_eq!(&pixels[index..index + 3], &[128, 64, 32]);
        }
    }

    #[test]
    fn zero_radius_is_noop() {
        let mut pixels = solid(2, 2, [10, 20, 30]);
        let before = pixels.clone();
        box_blur(&mut pixels, 2, 2, 0);
        assert_eq!(pixels, before);
    }

    #[test]
    fn blur_spreads_a_bright_pixel_to_neighbours() {
        let mut pixels = solid(9, 9, [0, 0, 0]);
        let center = (4 * 9 + 4) * 4;
        pixels[center..center + 3].copy_from_slice(&[255, 255, 255]);
        box_blur(&mut pixels, 9, 9, 2);
        let neighbour = (4 * 9 + 6) * 4;
        assert!(
            pixels[neighbour] > 0,
            "模糊应把亮像素扩散到水平邻居: {}",
            pixels[neighbour]
        );
        let below = (6 * 9 + 4) * 4;
        assert!(pixels[below] > 0, "模糊应同样沿纵向扩散");
        assert!(pixels[center] < 255, "中心像素应被平均而降低到 255 以下");
    }

    #[test]
    fn blur_does_not_wrap_at_edges() {
        // 只给最左列上白色：夹取边缘，不应把白色"绕"到最右列。
        let mut pixels = solid(6, 1, [0, 0, 0]);
        pixels[0..3].copy_from_slice(&[255, 255, 255]);
        box_blur(&mut pixels, 6, 1, 1);
        let last = 5 * 4;
        assert_eq!(pixels[last], 0, "右边缘不应因环绕而变亮");
        assert!(pixels[0] > 0, "左边缘保持亮");
    }

    #[test]
    fn tint_alpha_zero_keeps_source() {
        let mut pixels = solid(2, 2, [12, 34, 56]);
        let before = pixels.clone();
        tint(&mut pixels, 2, 2, 0xFF_FFFF, 0);
        assert_eq!(pixels, before);
    }

    #[test]
    fn tint_alpha_full_replaces_with_color() {
        let mut pixels = solid(2, 2, [12, 34, 56]);
        tint(&mut pixels, 2, 2, 0xF3_F3F3, 255);
        for index in (0..pixels.len()).step_by(4) {
            assert_eq!(&pixels[index..index + 3], &[0xF3, 0xF3, 0xF3]);
            assert_eq!(pixels[index + 3], 255, "快照要当不透明位图贴回");
        }
    }

    #[test]
    fn tint_midpoint_is_linear_mix() {
        let mut pixels = solid(1, 1, [255, 255, 255]);
        tint(&mut pixels, 1, 1, 0x00_0000, 128);
        // 白底压 50% 黑 ≈ 127 或 128（四舍五入）。
        assert!((127..=128).contains(&pixels[0]), "半透压色应落在 127/128");
        assert_eq!(pixels[3], 255);
    }

    #[test]
    fn mismatched_buffer_is_ignored() {
        let mut pixels = vec![0u8; 4];
        box_blur(&mut pixels, 4, 4, 1);
        tint(&mut pixels, 4, 4, 0xFF_FFFF, 255);
        assert_eq!(pixels, vec![0u8; 4], "尺寸不匹配时不做写入");
    }
}
