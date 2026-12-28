//! The OpenGear icon, drawn by code at every size (window, tray and `.ico`).

use std::path::PathBuf;

// Brand mark "Spectre" (docs/brand/BRAND.md): an open ring whose colour runs through the UI
// palette, with a hub in the centre, on a dark rounded tile. Geometry is in 64-unit glyph space,
// the same grid as docs/brand/*.svg.
const RING_RADIUS: f32 = 20.0;

const RING_HALF_WIDTH: f32 = 5.0;

const HUB_RADIUS: f32 = 6.0;

/// The arc starts at 80° (clockwise from 3 o'clock, y down) and sweeps 300°, leaving the opening
/// at the lower right.
const ARC_START_DEG: f32 = 80.0;

const ARC_SWEEP_DEG: f32 = 300.0;

/// Emerald, cyan, blue, violet, amber: start to end of the arc.
const SPECTRUM: [[f32; 3]; 5] = [
    rgb(0x2E, 0xE5, 0x9D),
    rgb(0x00, 0xD4, 0xFF),
    rgb(0x3B, 0x82, 0xF6),
    rgb(0xAD, 0x80, 0xFF),
    rgb(0xFF, 0xA5, 0x3D),
];

const HUB: [f32; 3] = rgb(0xEE, 0xF2, 0xFA);

const TILE_TOP: [f32; 3] = rgb(0x1C, 0x24, 0x36);

const TILE_BOTTOM: [f32; 3] = rgb(0x0B, 0x0E, 0x15);

/// Sizes written into `opengear.ico` (16/24 for lists and the tray, 256 for large desktop icons).
pub(crate) const ICO_SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

const fn rgb(r: u8, g: u8, b: u8) -> [f32; 3] {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// Colour of the ring at `t` in 0..=1 along the arc.
fn spectrum_at(t: f32) -> [f32; 3] {
    let x = t.clamp(0.0, 1.0) * (SPECTRUM.len() - 1) as f32;
    let i = (x.floor() as usize).min(SPECTRUM.len() - 2);
    lerp3(SPECTRUM[i], SPECTRUM[i + 1], x - i as f32)
}

/// Glyph colour at (x, y), relative to the centre in glyph units; `None` where the tile shows.
fn sample_glyph(x: f32, y: f32) -> Option<[f32; 3]> {
    let r = x.hypot(y);
    if r <= HUB_RADIUS {
        return Some(HUB);
    }
    let theta = (y.atan2(x).to_degrees() - ARC_START_DEG).rem_euclid(360.0);
    if theta <= ARC_SWEEP_DEG {
        return ((r - RING_RADIUS).abs() <= RING_HALF_WIDTH)
            .then(|| spectrum_at(theta / ARC_SWEEP_DEG));
    }
    // Round caps at both ends of the arc.
    [(ARC_START_DEG, 0.0), (ARC_START_DEG + ARC_SWEEP_DEG, 1.0)]
        .into_iter()
        .find(|(deg, _)| {
            let (s, c) = deg.to_radians().sin_cos();
            (x - RING_RADIUS * c).hypot(y - RING_RADIUS * s) <= RING_HALF_WIDTH
        })
        .map(|(_, t)| spectrum_at(t))
}

/// Pixel colour at (u, v) in 0..1 tile space, or `None` outside the rounded tile.
fn sample_icon(u: f32, v: f32, glyph_scale: f32) -> Option<[f32; 3]> {
    // Rounded-square SDF: half-size 0.5, corner radius 15/64 (the app-icon tile).
    let radius = 15.0 / 64.0;
    let dx = (u - 0.5).abs() - (0.5 - radius);
    let dy = (v - 0.5).abs() - (0.5 - radius);
    let sdf = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
    if sdf > 0.0 {
        return None;
    }
    let units = 64.0 / glyph_scale;
    if let Some(c) = sample_glyph((u - 0.5) * units, (v - 0.5) * units) {
        return Some(c);
    }
    let tile = lerp3(TILE_TOP, TILE_BOTTOM, v);
    // Faint 1-unit rim so the tile stays visible on a dark taskbar.
    Some(if sdf > -1.0 / 64.0 {
        lerp3(tile, [1.0; 3], 0.08)
    } else {
        tile
    })
}

/// Render the OpenGear icon (dark tile + spectrum ring) as straight-alpha RGBA, 4×4 supersampled.
pub fn render_opengear_rgba(size: u32) -> Vec<u8> {
    const SS: u32 = 4;
    // Small icons get a larger glyph so the ring stays at least ~2 px thick.
    let glyph_scale = if size <= 24 { 0.84 } else { 0.70 };
    let s = size as f32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0f32; 3];
            let mut hits = 0u32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let u = (px as f32 + (sx as f32 + 0.5) / SS as f32) / s;
                    let v = (py as f32 + (sy as f32 + 0.5) / SS as f32) / s;
                    if let Some(c) = sample_icon(u, v, glyph_scale) {
                        acc.iter_mut().zip(c).for_each(|(a, c)| *a += c);
                        hits += 1;
                    }
                }
            }
            if hits == 0 {
                continue;
            }
            let idx = ((py * size + px) * 4) as usize;
            for (k, a) in acc.iter().enumerate() {
                rgba[idx + k] = (a / hits as f32 * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            rgba[idx + 3] = (hits * 255 / (SS * SS)) as u8;
        }
    }
    rgba
}

/// Build a `tao::window::Icon` for the main OpenGear window & Windows taskbar.
pub fn build_window_icon() -> Option<tao::window::Icon> {
    let rgba = render_opengear_rgba(64);
    tao::window::Icon::from_rgba(rgba, 64, 64).ok()
}

/// Write a standard Windows `.ico` file (16 to 256 px, 32-bit BGRA BMP-in-ICO) next to `opengear.exe`
/// so Desktop & Start Menu shortcuts render the custom OpenGear icon natively.
pub fn ensure_ico_beside_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let ico_path = dir.join("opengear.ico");
    let bytes = encode_multi_ico(&ICO_SIZES);
    let _ = std::fs::write(&ico_path, bytes);
    Some(ico_path)
}

pub(crate) fn encode_multi_ico(sizes: &[u32]) -> Vec<u8> {
    let mut images: Vec<(u32, Vec<u8>)> = sizes
        .iter()
        .map(|&sz| (sz, encode_ico_bmp_entry(sz)))
        .collect();

    let count = images.len() as u16;
    let mut out = Vec::new();
    // ICONDIR header
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (ICO)
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6u32 + (images.len() as u32) * 16;
    for (sz, data) in &images {
        out.push(if *sz >= 256 { 0 } else { *sz as u8 });
        out.push(if *sz >= 256 { 0 } else { *sz as u8 });
        out.push(0); // palette
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bpp
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in images.drain(..) {
        out.extend_from_slice(&data);
    }
    out
}

fn encode_ico_bmp_entry(size: u32) -> Vec<u8> {
    let rgba = render_opengear_rgba(size);
    let and_row_bytes = size.div_ceil(32) * 4;
    let and_size = and_row_bytes * size;
    let xor_size = size * size * 4;

    let mut buf = Vec::with_capacity(40 + (xor_size + and_size) as usize);
    // BITMAPINFOHEADER (height is 2*size per ICO spec)
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(size as i32).to_le_bytes());
    buf.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // planes
    buf.extend_from_slice(&32u16.to_le_bytes()); // bpp
    buf.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    buf.extend_from_slice(&xor_size.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());

    // Bottom-up BGRA pixels
    for y in (0..size).rev() {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            buf.push(rgba[idx + 2]); // B
            buf.push(rgba[idx + 1]); // G
            buf.push(rgba[idx]); // R
            buf.push(rgba[idx + 3]); // A
        }
    }
    // AND mask (all 0s — alpha channel handles transparency)
    buf.resize(buf.len() + and_size as usize, 0);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(rgba: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    /// Pixel of a 64 px icon at `deg` on the ring centre line (glyph scale 0.70).
    fn ring_pixel(rgba: &[u8], deg: f32) -> [u8; 4] {
        let (s, c) = deg.to_radians().sin_cos();
        let at = |k: f32| (32.0 + RING_RADIUS * 0.70 * k).floor() as u32;
        pixel(rgba, 64, at(c), at(s))
    }

    #[test]
    fn brand_icon_draws_open_spectrum_ring_on_tile() {
        let rgba = render_opengear_rgba(64);
        assert_eq!(rgba.len(), 64 * 64 * 4);
        assert_eq!(
            pixel(&rgba, 64, 0, 0)[3],
            0,
            "corners outside the rounded tile"
        );
        let hub = pixel(&rgba, 64, 32, 32);
        assert!(
            hub.iter().all(|&c| c > 220),
            "light hub in the centre: {hub:?}"
        );
        let start = ring_pixel(&rgba, 100.0);
        assert!(
            start[1] > start[0] && start[1] > start[2],
            "emerald start: {start:?}"
        );
        let end = ring_pixel(&rgba, 365.0);
        assert!(end[0] > end[1] && end[0] > end[2], "amber end: {end:?}");
        let gap = ring_pixel(&rgba, 50.0);
        assert_eq!(gap[3], 255, "the opening shows the opaque tile");
        assert!(
            gap[..3].iter().all(|&c| c < 60),
            "dark tile in the opening: {gap:?}"
        );
    }

    #[test]
    fn ico_lists_every_size_including_256() {
        let ico = encode_multi_ico(&ICO_SIZES);
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]), ICO_SIZES.len() as u16);
        let widths: Vec<u8> = (0..ICO_SIZES.len()).map(|i| ico[6 + i * 16]).collect();
        assert_eq!(widths, [16, 24, 32, 48, 64, 0], "256 px is stored as 0");
    }
}
