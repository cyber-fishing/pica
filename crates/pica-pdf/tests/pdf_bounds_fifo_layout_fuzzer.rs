//! Wave 6B randomized adversarial fuzzer for `pica-pdf`.
//!
//! Exercises:
//! 1. `load_unless_cancelled` against a Unix FIFO (named pipe) inside the
//!    workspace root — must fail promptly as non-regular file instead of
//!    permanently blocking inside `File::open(O_RDONLY)`.
//! 2. `ContinuousLayout::new` + `visible_range` across 500 randomized extreme
//!    page sizes (`1e35`), `NaN`/`±Inf`, `overscan = usize::MAX`, and
//!    viewports landing strictly inside inter-page gaps (must never panic,
//!    never emit `Inf`/`NaN`, and never return an inverted range `start > end`).
//! 3. `parse` + `page_text` against synthetic malformed PDFs carrying extreme
//!    finite text transform coordinates (`±2e38`) asserting all extracted
//!    character/line bounding rects stay finite.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use pica_pdf::{ContinuousLayout, PageInfo, parse};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x9DF0_1234_5678_9ABC) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        usize::try_from(self.next_u64() % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }

    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.usize(slice.len())]
    }
}

#[cfg(unix)]
#[test]
fn fifo_inside_workspace_does_not_hang_load_unless_cancelled() {
    use std::process::Command;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use pica_pdf::{PdfError, load_unless_cancelled};

    let tmp = tempfile::tempdir().expect("tempdir");
    let fifo = tmp.path().join("hang.pdf");
    let status = Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo available on unix");
    assert!(status.success(), "mkfifo failed");

    let root = tmp.path().to_path_buf();
    let fifo_clone = fifo.clone();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let res = load_unless_cancelled(&root, &fifo_clone, || false);
        let _ = tx.send(res);
    });

    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(res) => {
            assert!(
                matches!(res, Err(PdfError::Io(_))),
                "FIFO must be rejected as non-regular file, got {res:?}"
            );
        }
        Err(_) => {
            panic!("load_unless_cancelled hung on Unix FIFO inside workspace!");
        }
    }
}

#[test]
fn fuzz_continuous_layout_and_visible_range_invariants() {
    let extreme_floats = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -100.0,
        -0.0,
        0.0,
        1.0,
        10.0,
        100.0,
        612.0,
        792.0,
        1e20,
        1e35,
        f32::MAX,
    ];
    let overscans = [0usize, 1, 2, 100, usize::MAX - 1, usize::MAX];

    // Explicit inter-page gap and overscan overflow checks.
    let two_pages = vec![
        PageInfo {
            width: 100.0,
            height: 100.0,
        },
        PageInfo {
            width: 100.0,
            height: 100.0,
        },
    ];
    let gap_layout = ContinuousLayout::new(&two_pages, 100.0, 20.0);
    // Page 0 is 20..120, page 1 is 140..240; viewport 125..135 lies strictly inside the gap.
    if let Some(range) = gap_layout.visible_range(125.0, 10.0, 0) {
        assert!(
            range.start() <= range.end(),
            "visible_range returned inverted range inside inter-page gap: {range:?}"
        );
    }
    // `overscan = usize::MAX` must NOT overflow/panic!
    let full = gap_layout
        .visible_range(0.0, 100.0, usize::MAX)
        .expect("non-empty layout");
    assert_eq!(full, 0..=1);

    // 500 randomized layouts with extreme dimensions, gaps, scrolls, and overscans.
    for seed in 0..500u64 {
        let mut rng = Rng::new(seed);
        let count = rng.usize(10);
        let pages: Vec<PageInfo> = (0..count)
            .map(|_| PageInfo {
                width: *rng.pick(&extreme_floats),
                height: *rng.pick(&extreme_floats),
            })
            .collect();
        let width = *rng.pick(&extreme_floats);
        let gap = *rng.pick(&extreme_floats);
        let layout = ContinuousLayout::new(&pages, width, gap);

        assert!(
            layout.content_height.is_finite() && layout.content_height >= 0.0,
            "seed={seed}: non-finite content_height={}",
            layout.content_height
        );
        for (i, p) in layout.pages.iter().enumerate() {
            assert!(
                p.top.is_finite()
                    && p.width.is_finite()
                    && p.height.is_finite()
                    && p.top >= 0.0
                    && p.width >= 0.0
                    && p.height >= 0.0,
                "seed={seed}: page[{i}] has non-finite or negative geometry: {p:?}"
            );
        }

        for _ in 0..5 {
            let scroll_top = *rng.pick(&extreme_floats);
            let viewport_h = *rng.pick(&extreme_floats);
            let overscan = *rng.pick(&overscans);
            if let Some(range) = layout.visible_range(scroll_top, viewport_h, overscan) {
                assert!(
                    range.start() <= range.end() && *range.end() < layout.pages.len(),
                    "seed={seed}: invalid visible_range {range:?} for {} pages",
                    layout.pages.len()
                );
            }
        }
    }
}

/// Builds a minimal valid 1-page PDF whose content stream executes `stream_body`.
fn build_minimal_pdf(stream_body: &[u8]) -> Vec<u8> {
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = vec![0usize];

    let mut push_obj = |pdf: &mut Vec<u8>, body: &[u8]| {
        offsets.push(pdf.len());
        let id = offsets.len() - 1;
        pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };

    push_obj(&mut pdf, b"<< /Type /Catalog /Pages 2 0 R >>");
    push_obj(&mut pdf, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    push_obj(
        &mut pdf,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
    );
    let mut content_obj = format!("<< /Length {} >>\nstream\n", stream_body.len()).into_bytes();
    content_obj.extend_from_slice(stream_body);
    content_obj.extend_from_slice(b"\nendstream");
    push_obj(&mut pdf, &content_obj);
    push_obj(
        &mut pdf,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    );

    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes());
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn fuzz_extreme_pdf_text_coordinates_produce_only_finite_rects() {
    // Huge finite text transform matrices that previously overflowed `u1 - u0` into Inf -> NaN.
    let streams: [&[u8]; 3] = [
        b"BT /F1 1 Tf 2e38 0 0 1 -2e38 100 Tm (AB) Tj ET",
        b"BT /F1 1e35 Tf 1 0 0 1 -1e38 100 Tm (Hello World) Tj ET",
        b"BT /F1 12 Tf 1 0 0 1 72 720 Tm (Normal text) Tj ET",
    ];

    for (idx, stream) in streams.iter().enumerate() {
        let bytes = build_minimal_pdf(stream);
        if let Ok(doc) = parse(Arc::new(bytes))
            && let Ok(text) = doc.page_text(0)
        {
            for ch in text.chars() {
                let r = ch.rect;
                assert!(
                    r.x0.is_finite() && r.y0.is_finite() && r.x1.is_finite() && r.y1.is_finite(),
                    "stream[{idx}]: non-finite TextChar rect: {r:?}"
                );
            }
            for line in text.lines() {
                let r = line.rect;
                assert!(
                    r.x0.is_finite() && r.y0.is_finite() && r.x1.is_finite() && r.y1.is_finite(),
                    "stream[{idx}]: non-finite TextLine rect: {r:?}"
                );
            }
        }
    }
}

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}
