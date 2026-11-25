//! Integration tests for generated PDFs and continuous page layout.

use std::path::Path;
use std::sync::Arc;

use pica_pdf::{
    ContinuousLayout, FileVersion, MAX_FILE_BYTES, MAX_PAGE_PIXELS, PageInfo, PdfError,
    ScrollAnchor, load, parse,
};

#[derive(Clone, Copy)]
struct TestPage {
    width: f32,
    height: f32,
    rotation: u16,
    color: &'static str,
}

fn page(width: f32, height: f32) -> TestPage {
    TestPage {
        width,
        height,
        rotation: 0,
        color: "0.85 0.15 0.1",
    }
}

/// A small, complete PDF with correct byte offsets and one filled rectangle
/// per page. It deliberately needs no fonts or external fixture files.
fn pdf(pages: &[TestPage]) -> Vec<u8> {
    build_pdf(pages, false)
}

fn build_pdf(pages: &[TestPage], encrypted: bool) -> Vec<u8> {
    let kids = (0..pages.len())
        .map(|index| format!("{} 0 R", 3 + index * 2))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
    ];
    for (index, page) in pages.iter().enumerate() {
        let content_id = 4 + index * 2;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Rotate {} /Contents {content_id} 0 R >>",
            page.width, page.height, page.rotation
        ));
        let content = format!(
            "{} rg 0 0 {} {} re f\n",
            page.color, page.width, page.height
        );
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}endstream",
            content.len()
        ));
    }

    if encrypted {
        // A Standard security-handler dictionary whose credentials do not
        // match the empty password. The content need not be a useful encrypted
        // fixture: loading must stop with a structured password error.
        objects.push(format!(
            "<< /Filter /Standard /V 1 /R 2 /O <{0}> /U <{0}> /P -1 >>",
            "00".repeat(32)
        ));
    }

    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0];
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    bytes.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    let encryption = if encrypted {
        format!(
            " /Encrypt {encrypt} 0 R /ID [<{id}> <{id}>]",
            encrypt = objects.len(),
            id = "00".repeat(16)
        )
    } else {
        String::new()
    };
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R{encryption} >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    bytes
}

fn info(width: f32, height: f32) -> PageInfo {
    PageInfo { width, height }
}

#[test]
fn parses_and_rasterises_multiple_pages_without_fixtures() {
    let mut second = page(100.0, 50.0);
    second.color = "0.1 0.2 0.9";
    let document = parse(Arc::new(pdf(&[page(120.0, 60.0), second]))).expect("parse PDF");
    assert_eq!(document.page_count(), 2);
    assert_eq!(document.pages(), &[info(120.0, 60.0), info(100.0, 50.0)]);

    let first = document.render_page(0, 2.0).expect("render first");
    assert_eq!((first.width, first.height), (240, 120));
    assert_eq!(first.pixels.len(), 240 * 120 * 4);
    assert!(
        first
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| { pixel[0] > 180 && pixel[1] < 100 && pixel[2] < 100 && pixel[3] == 255 })
    );
    let second = document.render_page(1, 1.0).expect("render second");
    assert!(
        second
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| { pixel[2] > 180 && pixel[0] < 100 && pixel[3] == 255 })
    );
}

#[test]
fn rotation_changes_geometry_and_bitmap_dimensions() {
    let mut rotated = page(200.0, 100.0);
    rotated.rotation = 90;
    let document = parse(Arc::new(pdf(&[rotated]))).expect("parse PDF");
    assert_eq!(document.pages(), &[info(100.0, 200.0)]);
    let rendered = document.render_page(0, 1.5).expect("render");
    assert_eq!((rendered.width, rendered.height), (150, 300));
}

#[test]
fn malformed_empty_and_out_of_bounds_inputs_are_errors() {
    assert_eq!(
        parse(Arc::new(b"not a PDF".to_vec())).expect_err("invalid"),
        PdfError::Invalid
    );
    assert_eq!(
        parse(Arc::new(pdf(&[]))).expect_err("empty"),
        PdfError::Empty
    );
    let document = parse(Arc::new(pdf(&[page(10.0, 10.0)]))).expect("parse");
    assert_eq!(
        document.render_page(1, 1.0).expect_err("bad page"),
        PdfError::PageOutOfBounds(1)
    );
    for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert_eq!(
            document.render_page(0, scale).expect_err("bad scale"),
            PdfError::InvalidScale
        );
    }
}

#[test]
fn password_protected_input_is_a_structured_error() {
    let encrypted = build_pdf(&[page(20.0, 10.0)], true);
    assert_eq!(
        parse(Arc::new(encrypted)).expect_err("password-protected"),
        PdfError::Encrypted
    );
}

#[test]
fn raster_limits_are_checked_before_hayro_allocates() {
    let document = parse(Arc::new(pdf(&[page(20_000.0, 10.0)]))).expect("parse");
    assert_eq!(
        document.render_page(0, 1.0).expect_err("dimension"),
        PdfError::DimensionsTooLarge
    );
    let document = parse(Arc::new(pdf(&[page(10_000.0, 10_000.0)]))).expect("parse");
    assert_eq!(
        document.render_page(0, 1.0).expect_err("pixels"),
        PdfError::TooManyPixels
    );
    const {
        assert!(MAX_PAGE_PIXELS < 10_000 * 10_000);
    }
}

#[test]
fn loading_rechecks_the_workspace_and_limits_file_bytes() {
    let root = tempfile::tempdir().expect("root");
    let outside = tempfile::tempdir().expect("outside");
    let inside = root.path().join("slides.pdf");
    let foreign = outside.path().join("foreign.pdf");
    std::fs::write(&inside, pdf(&[page(20.0, 10.0)])).expect("write inside");
    std::fs::write(&foreign, pdf(&[page(20.0, 10.0)])).expect("write outside");

    let document = load(root.path(), &inside).expect("load inside");
    assert_eq!(document.page_count(), 1);
    assert_eq!(
        FileVersion::of(&inside).map(|version| version.len),
        document.version().map(|version| version.len)
    );
    assert_eq!(
        load(root.path(), &foreign).expect_err("outside"),
        PdfError::OutsideWorkspace
    );
    #[cfg(unix)]
    {
        let escape = root.path().join("escape.pdf");
        std::os::unix::fs::symlink(&foreign, &escape).expect("symlink");
        assert_eq!(
            load(root.path(), &escape).expect_err("symlink outside"),
            PdfError::OutsideWorkspace
        );
    }

    let large = root.path().join("large.pdf");
    let file = std::fs::File::create(&large).expect("large file");
    file.set_len(MAX_FILE_BYTES + 1).expect("sparse file");
    assert_eq!(
        load(root.path(), &large).expect_err("too large"),
        PdfError::FileTooLarge
    );
    assert!(matches!(
        load(outside.path(), Path::new("missing.pdf")),
        Err(PdfError::Io(_))
    ));
}

#[test]
fn parsed_documents_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<pica_pdf::PdfDocument>();
}

#[test]
fn continuous_layout_preserves_aspect_ratios_and_virtualises_pages() {
    let layout = ContinuousLayout::new(
        &[info(200.0, 100.0), info(100.0, 200.0), info(200.0, 100.0)],
        100.0,
        10.0,
    );
    assert_eq!(layout.pages[0].top, 10.0);
    assert_eq!(layout.pages[0].height, 50.0);
    assert_eq!(layout.pages[1].top, 70.0);
    assert_eq!(layout.pages[1].height, 200.0);
    assert_eq!(layout.pages[2].top, 280.0);
    assert_eq!(layout.content_height, 340.0);
    assert_eq!(layout.visible_range(60.0, 100.0, 0), Some(0..=1));
    assert_eq!(layout.visible_range(60.0, 100.0, 1), Some(0..=2));
    assert_eq!(layout.visible_range(300.0, 20.0, 0), Some(2..=2));
    assert_eq!(layout.page_at_center(60.0, 100.0), Some(1));
    assert_eq!(layout.page_top(2), Some(280.0));
    assert_eq!(layout.page_top(3), None);
}

#[test]
fn resize_restores_the_same_page_relative_anchor() {
    let pages = [info(200.0, 100.0), info(200.0, 100.0)];
    let before = ContinuousLayout::new(&pages, 200.0, 10.0);
    let anchor = before.anchor(145.0);
    assert_eq!(anchor.page, 1);
    assert!((anchor.relative - 0.25).abs() < 0.001);
    let after = ContinuousLayout::new(&pages, 100.0, 10.0);
    assert_eq!(after.pages[1].top, 70.0);
    assert!((after.restore(anchor) - 82.5).abs() < 0.001);
    assert_eq!(
        after.restore(ScrollAnchor {
            page: 99,
            relative: 0.5
        }),
        0.0
    );
}

#[test]
fn empty_and_degenerate_layouts_are_bounded() {
    let empty = ContinuousLayout::new(&[], 100.0, 10.0);
    assert_eq!(empty.visible_range(0.0, 100.0, 2), None);
    assert_eq!(empty.page_at_center(0.0, 100.0), None);
    assert_eq!(empty.anchor(0.0), ScrollAnchor::default());
    let zero = ContinuousLayout::new(&[info(0.0, f32::NAN)], f32::NAN, f32::INFINITY);
    assert_eq!(zero.content_height, 0.0);
    assert_eq!(zero.pages[0].height, 0.0);
}
