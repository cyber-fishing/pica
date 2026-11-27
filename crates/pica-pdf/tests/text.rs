//! Text extraction from generated PDFs: order, spacing, rotation, CJK
//! through ToUnicode maps, ligatures and the per-page work cap.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration tests use explicit fixtures and failures"
)]

use std::sync::Arc;

use pica_pdf::{
    MAX_CHARS_PER_GLYPH, MAX_CHARS_PER_PAGE, MAX_CONTENT_BYTES, MAX_GLYPHS_PER_PAGE, PdfDocument,
    TextPosition, TextSelection, find_all, parse,
};

/// Fonts: `/F1` is Helvetica; `/F2` is a non-embedded Type0 font whose
/// ToUnicode map sends code 1 to U+4F60, 2 to U+597D and 3 to the ligature
/// U+FB01.
const RESOURCES: &str = "<< /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
     /Encoding /WinAnsiEncoding >> /F2 5 0 R >> >>";

const TO_UNICODE: &str = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
/CMapName /Adobe-Identity-UCS def /CMapType 2 def \
1 begincodespacerange <0000> <FFFF> endcodespacerange \
3 beginbfchar <0001> <4F60> <0002> <597D> <0003> <FB01> endbfchar \
endcmap CMapName currentdict /CMap defineresource pop end end";

fn pdf(pages: &[(&str, u16)], to_unicode: &str) -> Vec<u8> {
    let kids = (0..pages.len())
        .map(|index| format!("{} 0 R", 7 + index * 2))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
        format!(
            "<< /Length {} >>\nstream\n{to_unicode}\nendstream",
            to_unicode.len()
        ),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Arial \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 1000 >>"
            .to_owned(),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Arial /Encoding /Identity-H \
         /DescendantFonts [4 0 R] /ToUnicode 3 0 R >>"
            .to_owned(),
        String::new(),
    ];
    for (index, (content, rotate)) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Rotate {rotate} \
             /Resources {RESOURCES} /Contents {} 0 R >>",
            8 + index * 2
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }
    // Object 6 is unused padding that keeps the page ids at 7, 9, ...
    objects[5] = "<< >>".to_owned();
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    bytes
}

fn document(pages: &[(&str, u16)]) -> PdfDocument {
    parse(Arc::new(pdf(pages, TO_UNICODE))).expect("generated PDF parses")
}

fn lines(document: &PdfDocument, page: usize) -> Vec<String> {
    let text = document.page_text(page).expect("page text");
    text.lines()
        .iter()
        .map(|line| text.text(line.range.clone()))
        .collect()
}

#[test]
fn lines_come_out_in_reading_order_with_word_spaces() {
    let doc = document(&[(
        "BT /F1 12 Tf 20 170 Td (Hello World) Tj 0 -30 Td (Second line) Tj ET",
        0,
    )]);
    assert_eq!(lines(&doc, 0), ["Hello World", "Second line"]);
    let text = doc.page_text(0).unwrap();
    let first = &text.lines()[0];
    // The page is 200 high and the text sits near the top, in y-down space.
    assert!(first.rect.y0 > 10.0 && first.rect.y1 < 40.0, "{first:?}");
    assert!(first.rect.x0 >= 19.0 && first.rect.x1 > 60.0);
    assert!(text.lines()[1].rect.y0 > first.rect.y1 - 1.0);
}

#[test]
fn kerned_arrays_split_words_only_where_the_gap_is_wide() {
    let doc = document(&[(
        "BT /F1 12 Tf 20 100 Td [(Wor) -20 (ld) -400 (next)] TJ ET",
        0,
    )]);
    assert_eq!(lines(&doc, 0), ["World next"]);
}

#[test]
fn rotated_pages_report_boxes_in_displayed_page_space() {
    let doc = document(&[("BT /F1 12 Tf 20 170 Td (Hello) Tj ET", 90)]);
    assert_eq!(lines(&doc, 0), ["Hello"]);
    let info = doc.pages()[0];
    assert_eq!((info.width, info.height), (200.0, 300.0));
    let text = doc.page_text(0).unwrap();
    let rect = text.lines()[0].rect;
    assert!(
        rect.x1 <= info.width + 0.5 && rect.y1 <= info.height + 0.5,
        "{rect:?}"
    );
    // Text reads downwards on a page rotated by 90 degrees.
    assert!(rect.height() > rect.width(), "{rect:?}");
    let first = text.chars()[0].rect;
    let last = text.chars()[4].rect;
    assert!(first.y0 < last.y0);
}

#[test]
fn cid_fonts_use_their_to_unicode_map_and_ligatures_expand() {
    let doc = document(&[("BT /F2 14 Tf 20 100 Td <000100020003> Tj ET", 0)]);
    assert_eq!(lines(&doc, 0), ["你好fi"]);
    let text = doc.page_text(0).unwrap();
    assert!(find_all(&text, "好f").len() == 1);
}

#[test]
fn selection_text_joins_lines_and_pages() {
    let doc = document(&[
        ("BT /F1 12 Tf 20 170 Td (alpha) Tj 0 -30 Td (beta) Tj ET", 0),
        ("BT /F1 12 Tf 20 170 Td (gamma) Tj ET", 0),
    ]);
    let selection = TextSelection {
        anchor: TextPosition { page: 0, caret: 2 },
        head: TextPosition { page: 1, caret: 3 },
    };
    assert_eq!(doc.selection_text(&selection).unwrap(), "pha\nbeta\ngam");
    let backwards = TextSelection {
        anchor: selection.head,
        head: selection.anchor,
    };
    assert_eq!(doc.selection_text(&backwards).unwrap(), "pha\nbeta\ngam");
    assert!(doc.page_text(9).is_err());
}

#[test]
fn text_is_cached_and_pages_without_text_are_empty() {
    let doc = document(&[("0 0 10 10 re f", 0)]);
    assert!(doc.cached_page_text(0).is_none());
    assert!(doc.page_text(0).unwrap().is_empty());
    let first = doc.cached_page_text(0).expect("cached after extraction");
    assert!(Arc::ptr_eq(&first, &doc.page_text(0).unwrap()));
}

#[test]
fn a_page_with_endless_text_is_capped() {
    let run = "a".repeat(MAX_GLYPHS_PER_PAGE + 5_000);
    let content = format!("BT /F1 1 Tf 0 100 Td ({run}) Tj ET");
    let doc = document(&[(&content, 0)]);
    let text = doc.page_text(0).unwrap();
    let letters = text.chars().iter().filter(|c| c.ch == 'a').count();
    assert_eq!(letters, MAX_GLYPHS_PER_PAGE);
}

#[test]
fn a_hostile_to_unicode_map_cannot_multiply_the_text() {
    // One code maps to 5,000 characters; the page shows it 2,000 times.
    let long: String = "0041".repeat(5_000);
    let cmap = TO_UNICODE.replace("<0001> <4F60>", &format!("<0001> <{long}>"));
    let content = format!("BT /F2 1 Tf 0 100 Td <{}> Tj ET", "0001".repeat(2_000));
    let doc = parse(Arc::new(pdf(&[(&content, 0)], &cmap))).expect("PDF parses");
    let text = doc.page_text(0).unwrap();
    assert!(text.len() <= 2_000 * MAX_CHARS_PER_GLYPH, "{}", text.len());
    assert!(text.len() <= MAX_CHARS_PER_PAGE);
    assert!(
        text.len() >= 2_000,
        "text is still extracted: {}",
        text.len()
    );
}

#[test]
fn oversized_content_streams_are_not_interpreted() {
    let filler = "q Q ".repeat(MAX_CONTENT_BYTES / 4 + 10);
    let content = format!("{filler}BT /F1 12 Tf 20 100 Td (late) Tj ET");
    let doc = document(&[(&content, 0)]);
    assert!(doc.page_text(0).unwrap().is_empty());
}
