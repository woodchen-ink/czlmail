//! 托盘未读数: 在托盘图标右上角画红色数字角标。对应 Go 版 `tray_badge.go` 的绘制部分
//! (统计未读数与合并刷新依赖 App, 不在这里)。
//!
//! Windows 托盘图标是 16~32px 的小图, 系统字体不可用, 数字用内置的 3x5 点阵画,
//! 放大两倍后在高分屏上也能看清。

use std::sync::OnceLock;

/// 托盘底图: 32px 的小尺寸符号 (docs/design/brand/build-icons.js 生成)。
const TRAY_GLYPH_PNG: &[u8] = include_bytes!("../../build/tray/tray-32.png");

const TRAY_ICON_SIZE: usize = 32;

/// 0-9 的 3x5 点阵, 每行 3 位。
const DIGIT_GLYPHS: [[u8; 5]; 10] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 1, 1, 1],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
];

/// 角标底色: 与界面的 destructive 语义一致的红色; 托盘图标在系统任务栏上, 用不到 CSS token。
const RED: [u8; 4] = [0xD1, 0x3B, 0x3B, 0xFF];
const WHITE: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];

/// 32x32 的 RGBA 像素 (不预乘 alpha)。
type Pixels = Vec<u8>;

/// 解出托盘底图。只做一次; 解不出时是全透明的图。
fn tray_base() -> &'static Pixels {
    static BASE: OnceLock<Pixels> = OnceLock::new();
    BASE.get_or_init(|| {
        decode_rgba(TRAY_GLYPH_PNG).unwrap_or_else(|| vec![0; TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4])
    })
}

/// 把 32x32 的 PNG 解成 RGBA。尺寸不对或解码失败时为 None。
fn decode_rgba(data: &[u8]) -> Option<Pixels> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.width as usize != TRAY_ICON_SIZE || info.height as usize != TRAY_ICON_SIZE {
        return None;
    }
    let src = buf.get(..info.buffer_size())?;
    let rgba: Pixels = match info.color_type {
        png::ColorType::Rgba => src.to_vec(),
        png::ColorType::Rgb => src
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 0xFF])
            .collect(),
        png::ColorType::GrayscaleAlpha => src
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|&[g, a]| [g, g, g, a])
            .collect(),
        png::ColorType::Grayscale => src.iter().flat_map(|&g| [g, g, g, 0xFF]).collect(),
        png::ColorType::Indexed => return None,
    };
    (rgba.len() == TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4).then_some(rgba)
}

fn set(img: &mut Pixels, x: usize, y: usize, color: [u8; 4]) {
    if x < TRAY_ICON_SIZE && y < TRAY_ICON_SIZE {
        let i = (y * TRAY_ICON_SIZE + x) * 4;
        if let Some(px) = img.get_mut(i..i + 4) {
            px.copy_from_slice(&color);
        }
    }
}

/// 带未读数的托盘图标 (ICO, 内嵌 PNG)。`count` 为 0 时不带角标, 超过 99 显示 99。
pub fn badge_icon(count: u64) -> Vec<u8> {
    let mut img = tray_base().clone();
    if count > 0 {
        draw_badge(&mut img, count.min(99));
    }
    png_ico(&encode_png(&img), TRAY_ICON_SIZE)
}

fn draw_badge(img: &mut Pixels, count: u64) {
    let text = count.to_string();
    const SCALE: usize = 2;
    let (glyph_w, glyph_h, gap) = (3 * SCALE, 5 * SCALE, SCALE);
    let text_w = text.len() * glyph_w + (text.len() - 1) * gap;
    let (pad_x, pad_y) = (3, 3);
    let (w, h) = (text_w + pad_x * 2, glyph_h + pad_y * 2);
    let (x0, y0) = (TRAY_ICON_SIZE - w, 0);

    // 圆角胶囊形
    let radius = h / 2;
    for y in 0..h {
        for x in 0..w {
            let dx = if x < radius {
                radius - x
            } else if x >= w - radius {
                x - (w - radius - 1)
            } else {
                0
            };
            let dy = y.abs_diff(h / 2);
            if dx * dx + dy * dy <= radius * radius || (x >= radius && x < w - radius) {
                set(img, x0 + x, y0 + y, RED);
            }
        }
    }
    let mut cx = x0 + pad_x;
    for digit in text.bytes() {
        let Some(glyph) = DIGIT_GLYPHS.get(usize::from(digit - b'0')) else {
            continue;
        };
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..3 {
                if bits & (1 << (2 - col)) == 0 {
                    continue;
                }
                for sy in 0..SCALE {
                    for sx in 0..SCALE {
                        set(
                            img,
                            cx + col * SCALE + sx,
                            y0 + pad_y + row * SCALE + sy,
                            WHITE,
                        );
                    }
                }
            }
        }
        cx += glyph_w + gap;
    }
}

fn encode_png(img: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, TRAY_ICON_SIZE as u32, TRAY_ICON_SIZE as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    // 尺寸与缓冲区长度由本模块保证一致, 编码进内存不会失败; 万一失败返回空 PNG, 托盘只是不显示图标。
    let written = encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(img));
    if let Err(err) = written {
        tracing::warn!(%err, "encode tray icon");
        out.clear();
    }
    out
}

/// 把 PNG 包成单图 ICO (Windows Vista 起支持 ICO 内嵌 PNG)。
fn png_ico(png_data: &[u8], size: usize) -> Vec<u8> {
    let mut buf = Vec::with_capacity(6 + 16 + png_data.len());
    for v in [0u16, 1, 1] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    let dim = u8::try_from(size).ok().filter(|_| size < 256).unwrap_or(0);
    buf.extend_from_slice(&[dim, dim, 0, 0]);
    buf.extend_from_slice(&1u16.to_le_bytes()); // planes
    buf.extend_from_slice(&32u16.to_le_bytes()); // bpp
    buf.extend_from_slice(
        &u32::try_from(png_data.len())
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    buf.extend_from_slice(&(6u32 + 16).to_le_bytes());
    buf.extend_from_slice(png_data);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 解出 ICO 里内嵌的 PNG。
    fn icon_pixels(ico: &[u8]) -> Pixels {
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(&ico[6..10], &[32, 32, 0, 0]);
        let len = u32::from_le_bytes(ico[14..18].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(ico[18..22].try_into().unwrap()) as usize;
        assert_eq!(offset, 22);
        assert_eq!(ico.len(), offset + len);
        decode_rgba(&ico[offset..]).unwrap()
    }

    fn pixel(img: &Pixels, x: usize, y: usize) -> [u8; 4] {
        let i = (y * TRAY_ICON_SIZE + x) * 4;
        img[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn base_icon_decodes() {
        let base = tray_base();
        assert_eq!(base.len(), 32 * 32 * 4);
        assert!(
            base.as_chunks::<4>().0.iter().any(|p| p[3] != 0),
            "tray glyph is blank"
        );
    }

    #[test]
    fn zero_count_has_no_badge() {
        assert_eq!(&icon_pixels(&badge_icon(0)), tray_base());
    }

    #[test]
    fn single_digit_badge() {
        let img = icon_pixels(&badge_icon(7));
        // 一位数: 宽 6+6=12, 高 16, 贴右上角。
        assert_eq!(pixel(&img, 31, 8), RED);
        assert_eq!(pixel(&img, 26, 8), RED);
        // 「7」顶行三格白色, 从 x=20+3=23 起, y=3。
        for x in 23..29 {
            assert_eq!(pixel(&img, x, 3), WHITE, "x={x}");
        }
        // 角标左边的底图不变。
        let base = tray_base();
        assert_eq!(pixel(&img, 0, 20), pixel(base, 0, 20));
        assert_eq!(pixel(&img, 19, 5), pixel(base, 19, 5));
    }

    #[test]
    fn large_counts_show_99() {
        assert_eq!(badge_icon(150), badge_icon(99));
        let img = icon_pixels(&badge_icon(99));
        // 两位数: 宽 6+6+2+6=20, 从 x=12 起。
        assert_eq!(pixel(&img, 31, 8), RED);
        assert_eq!(pixel(&img, 15, 3), WHITE);
        assert_ne!(badge_icon(98), badge_icon(99));
    }
}
