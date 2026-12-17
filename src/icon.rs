// The app icon, drawn in code so there's no image file to ship: a cyan rounded
// square with a white arrow dropping into a tray. Used by the window (src/ui.rs), the
// Windows .exe icon (build.rs) and the macOS .icns (examples/make_icns.rs).

/// RGBA pixels of a `size` x `size` icon.
pub fn icon_rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let mut px = vec![0u8; (size * size * 4) as usize];
    // Supersample 4x4 per pixel for smooth edges.
    const SS: u32 = 4;
    for y in 0..size {
        for x in 0..size {
            let mut bg = 0.0f32;
            let mut fg = 0.0f32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let u = (x as f32 + (sx as f32 + 0.5) / SS as f32) / s;
                    let v = (y as f32 + (sy as f32 + 0.5) / SS as f32) / s;
                    if in_rounded_rect(u, v, 0.04, 0.22) {
                        bg += 1.0;
                        if in_glyph(u, v) {
                            fg += 1.0;
                        }
                    }
                }
            }
            let n = (SS * SS) as f32;
            let (bg, fg) = (bg / n, fg / n);
            let t = (x as f32 + y as f32) / (2.0 * s);
            // Gradient from #00D9FF (top-left) to #2E6BFF (bottom-right).
            let base = [lerp(0.0, 46.0, t), lerp(217.0, 107.0, t), 255.0];
            let i = ((y * size + x) * 4) as usize;
            for c in 0..3 {
                let col = base[c] * (1.0 - fg / bg.max(1e-6)) + 255.0 * (fg / bg.max(1e-6));
                px[i + c] = col.round().clamp(0.0, 255.0) as u8;
            }
            px[i + 3] = (bg * 255.0).round() as u8;
        }
    }
    px
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn in_rounded_rect(u: f32, v: f32, inset: f32, radius: f32) -> bool {
    let (lo, hi) = (inset, 1.0 - inset);
    if u < lo || u > hi || v < lo || v > hi {
        return false;
    }
    let cx = u.clamp(lo + radius, hi - radius);
    let cy = v.clamp(lo + radius, hi - radius);
    (u - cx).powi(2) + (v - cy).powi(2) <= radius * radius
}

fn in_glyph(u: f32, v: f32) -> bool {
    // Arrow stem.
    let stem = (0.44..=0.56).contains(&u) && (0.20..=0.50).contains(&v);
    // Arrow head: triangle pointing down, tip at (0.5, 0.66).
    let head = (0.44..=0.66).contains(&v) && (u - 0.5).abs() <= (0.66 - v) * 0.95;
    // Tray: a U shape under the arrow.
    let tray_base = (0.22..=0.78).contains(&u) && (0.72..=0.80).contains(&v);
    let tray_sides = ((0.22..=0.30).contains(&u) || (0.70..=0.78).contains(&u)) && (0.58..=0.80).contains(&v);
    stem || head || tray_base || tray_sides
}
