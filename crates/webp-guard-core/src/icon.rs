const ICON_SIZE: u32 = 32;

// 18x14 crisp "W" glyph bitmap centered inside the 32x32 badge.
#[rustfmt::skip]
const W_GLYPH: [&[u8; 18]; 14] = [
    b"###....####....###",
    b"###....####....###",
    b".###...####...###.",
    b".###..##..##..###.",
    b".###..##..##..###.",
    b"..###.##..##.###..",
    b"..######..######..",
    b"..######..######..",
    b"...#####..#####...",
    b"...#####..#####...",
    b"...####....####...",
    b"....###....###....",
    b"....###....###....",
    b".....#......#.....",
];

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    ((a as f32) + ((b as f32) - (a as f32)) * t.clamp(0.0, 1.0)).round() as u8
}

fn rounded_rect_sdf(px: f32, py: f32, half_extent: f32, radius: f32) -> f32 {
    let qx = px.abs() - (half_extent - radius);
    let qy = py.abs() - (half_extent - radius);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - radius
}

pub fn generate_tray_rgba(paused: bool) -> (Vec<u8>, u32, u32) {
    let size = ICON_SIZE as usize;
    let mut rgba = vec![0u8; size * size * 4];

    let (top_color, bot_color, border_color) = if paused {
        // Amber/muted badge when paused
        ([224u8, 138, 42], [166u8, 90, 18], [244u8, 174, 92])
    } else {
        // Emerald green badge when active
        ([32u8, 176, 98], [18u8, 122, 66], [66u8, 212, 132])
    };

    let center = (ICON_SIZE as f32) * 0.5;
    let half_extent = 14.0f32;
    let corner_radius = 6.0f32;

    let glyph_x0 = 7usize;
    let glyph_y0 = 9usize;

    for y in 0..size {
        for x in 0..size {
            let px = (x as f32 + 0.5) - center;
            let py = (y as f32 + 0.5) - center;
            let dist = rounded_rect_sdf(px, py, half_extent, corner_radius);

            // Anti-aliased coverage across 1px edge
            let alpha_f = (0.5 - dist).clamp(0.0, 1.0);
            if alpha_f <= 0.0 {
                continue;
            }

            let t = (y as f32) / ((ICON_SIZE - 1) as f32);
            let mut r = lerp_u8(top_color[0], bot_color[0], t);
            let mut g = lerp_u8(top_color[1], bot_color[1], t);
            let mut b = lerp_u8(top_color[2], bot_color[2], t);

            // Subtle inner 1px highlight border
            if dist > -1.35 {
                r = lerp_u8(r, border_color[0], 0.65);
                g = lerp_u8(g, border_color[1], 0.65);
                b = lerp_u8(b, border_color[2], 0.65);
            }

            // Subtle 1px drop shadow beneath the "W" glyph
            let is_shadow = x >= glyph_x0
                && x < glyph_x0 + 18
                && y > glyph_y0
                && y < glyph_y0 + 1 + 14
                && W_GLYPH[y - (glyph_y0 + 1)][x - glyph_x0] == b'#';
            if is_shadow {
                r /= 2;
                g /= 2;
                b /= 2;
            }

            let is_glyph = x >= glyph_x0
                && x < glyph_x0 + 18
                && y >= glyph_y0
                && y < glyph_y0 + 14
                && W_GLYPH[y - glyph_y0][x - glyph_x0] == b'#';
            if is_glyph {
                r = 255;
                g = 255;
                b = 255;
            }

            let idx = (y * size + x) * 4;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = (alpha_f * 255.0).round() as u8;
        }
    }

    (rgba, ICON_SIZE, ICON_SIZE)
}

pub fn generate_app_ico_bytes() -> Vec<u8> {
    let (rgba, width, height) = generate_tray_rgba(false);
    let w = width as usize;
    let h = height as usize;

    let xor_bytes = w * h * 4;
    let and_row_bytes = ((w + 31) / 32) * 4;
    let and_bytes = and_row_bytes * h;
    let dib_header_bytes = 40u32;
    let image_size = dib_header_bytes + xor_bytes as u32 + and_bytes as u32;
    let image_offset = 6u32 + 16u32;

    let mut ico = Vec::with_capacity((image_offset + image_size) as usize);

    // ICONDIR (6 bytes)
    ico.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // Type = 1 (ICO)
    ico.extend_from_slice(&1u16.to_le_bytes()); // Count = 1

    // ICONDIRENTRY (16 bytes)
    ico.push(width as u8);
    ico.push(height as u8);
    ico.push(0); // ColorCount (0 for >= 8bpp)
    ico.push(0); // Reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // Planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // BitCount
    ico.extend_from_slice(&image_size.to_le_bytes()); // BytesInRes
    ico.extend_from_slice(&image_offset.to_le_bytes()); // ImageOffset

    // BITMAPINFOHEADER (40 bytes)
    ico.extend_from_slice(&dib_header_bytes.to_le_bytes()); // biSize
    ico.extend_from_slice(&(width as i32).to_le_bytes()); // biWidth
    ico.extend_from_slice(&((height * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    ico.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    ico.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    ico.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    ico.extend_from_slice(&(xor_bytes as u32).to_le_bytes()); // biSizeImage
    ico.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    ico.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    ico.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    ico.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // XOR mask: bottom-up BGRA
    for y in (0..h).rev() {
        for x in 0..w {
            let idx = (y * w + x) * 4;
            ico.push(rgba[idx + 2]); // B
            ico.push(rgba[idx + 1]); // G
            ico.push(rgba[idx]); // R
            ico.push(rgba[idx + 3]); // A
        }
    }

    // AND mask: bottom-up 1bpp transparency mask
    for y in (0..h).rev() {
        let mut row = vec![0u8; and_row_bytes];
        for x in 0..w {
            let alpha = rgba[(y * w + x) * 4 + 3];
            if alpha < 128 {
                row[x / 8] |= 1 << (7 - (x % 8));
            }
        }
        ico.extend_from_slice(&row);
    }

    ico
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_icon_generation_valid_rgba_and_ico() {
        let (active_rgba, aw, ah) = generate_tray_rgba(false);
        let (paused_rgba, pw, ph) = generate_tray_rgba(true);

        assert_eq!((aw, ah), (32, 32));
        assert_eq!((pw, ph), (32, 32));
        assert_eq!(active_rgba.len(), 32 * 32 * 4);
        assert_eq!(paused_rgba.len(), 32 * 32 * 4);
        assert_ne!(active_rgba, paused_rgba);

        let ico = generate_app_ico_bytes();
        let expected_res_size = 40 + (32 * 32 * 4) + (32 * 4);
        assert_eq!(ico.len(), 22 + expected_res_size);
        assert_eq!(&ico[0..4], &[0, 0, 1, 0]);
        let count = u16::from_le_bytes([ico[4], ico[5]]);
        assert_eq!(count, 1);

        // Directory entry: 32x32, 32bpp, offset 22
        assert_eq!(ico[6], 32);
        assert_eq!(ico[7], 32);
        assert_eq!(u16::from_le_bytes([ico[12], ico[13]]), 32);
        assert_eq!(
            u32::from_le_bytes([ico[14], ico[15], ico[16], ico[17]]),
            expected_res_size as u32
        );
        assert_eq!(u32::from_le_bytes([ico[18], ico[19], ico[20], ico[21]]), 22);

        // BITMAPINFOHEADER checks
        assert_eq!(u32::from_le_bytes([ico[22], ico[23], ico[24], ico[25]]), 40);
        assert_eq!(i32::from_le_bytes([ico[26], ico[27], ico[28], ico[29]]), 32);
        assert_eq!(i32::from_le_bytes([ico[30], ico[31], ico[32], ico[33]]), 64);
    }
}
