//! Градиент фона для стилей: сверху вниз или пятна света (glow) на первом цвете.

pub fn render(cols: &[[f32; 3]], glow: bool, w: u32, h: u32) -> image::RgbImage {
    const ANCHORS: [(f32, f32); 3] = [(0.12, 0.18), (0.78, 0.38), (0.35, 0.85)];
    let mut img = image::RgbImage::new(w, h);
    if cols.len() < 2 {
        return img;
    }
    for (x, y, px) in img.enumerate_pixels_mut() {
        let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
        let mut c = if glow {
            let mut c = cols[0];
            for (col, (ax, ay)) in cols[1..].iter().zip(ANCHORS) {
                let d = ((u - ax) * 1.6).powi(2) + (v - ay).powi(2);
                let k = (-d / 0.11).exp();
                for i in 0..3 {
                    c[i] += (col[i] - c[i]) * k;
                }
            }
            c
        } else {
            let t = v * (cols.len() - 1) as f32;
            let i = (t as usize).min(cols.len() - 2);
            let k = t - i as f32;
            std::array::from_fn(|j| cols[i][j] + (cols[i + 1][j] - cols[i][j]) * k)
        };
        // лёгкий шум, чтобы не было полос
        let n =
            ((x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663)) % 256) as f32 / 255.0 - 0.5;
        for v in &mut c {
            *v = (*v + n).clamp(0.0, 255.0);
        }
        *px = image::Rgb(c.map(|v| v.round() as u8));
    }
    img
}
