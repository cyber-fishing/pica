//! The renderer through the public API: real formulas on a real page, saved
//! as a PNG so they can be looked at.

use pica_ui::math::render::{RenderOptions, render};
use resvg::tiny_skia::{IntSize, Pixmap, PixmapPaint, Transform};

const FORMULAS: [(&str, bool); 6] = [
    (r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}", true),
    (r"\sum_{i=1}^{n} i = \frac{n(n+1)}{2}", true),
    (r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}", true),
    (r"\alpha + \beta = \Gamma \quad \text{中文 text}", true),
    (r"x^2 + y^2 = z^2", false),
    (r"\mathbf{E} = -\nabla \phi", false),
];

#[test]
fn formulas_land_on_a_page_png() {
    let scale = 2.0;
    let mut page = Pixmap::new(1000, 700).expect("page");
    page.fill(resvg::tiny_skia::Color::WHITE);
    let mut y = 20.0;
    for (source, display) in FORMULAS {
        let options = RenderOptions {
            display,
            font_size: if display { 24.0 } else { 18.0 },
            color: [0x26, 0x23, 0x1f, 0xff],
            scale,
        };
        let math = render(source, &options).expect(source);
        let size = IntSize::from_wh(math.width_px, math.height_px).expect("size");
        let image = Pixmap::from_vec(math.pixels, size).expect("pixmap");
        page.draw_pixmap(
            40,
            y as i32,
            image.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        y += f64::from(math.height_px) + 30.0;
    }
    let dir = std::env::var("PICA_MATH_PNG_DIR")
        .unwrap_or_else(|_| std::env::temp_dir().display().to_string());
    let path = std::path::Path::new(&dir).join("formulas.png");
    page.save_png(&path).expect("png");
    assert!(path.exists());
}
