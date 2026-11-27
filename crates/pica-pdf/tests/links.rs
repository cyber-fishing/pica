//! Link annotations of generated PDFs: destinations (explicit, GoTo, named
//! through `/Dests` and through a name tree), URIs, refused actions, hidden
//! annotations, work caps and rotated or cropped page geometry.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration tests use explicit fixtures and failures"
)]

use std::sync::Arc;

use pica_pdf::{
    LinkTarget, MAX_LINKS_PER_PAGE, MAX_URI_BYTES, PdfDocument, PdfError, PdfLink, parse,
};

/// Serialises numbered objects (object `n` is `objects[n - 1]`) into a file.
fn build(objects: &[String]) -> Vec<u8> {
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

const LINK: &str = "/Type /Annot /Subtype /Link";

/// Pages: object 3 (first), 5 (rotated 90), 9 (180), 10 (270) and 11 (cropped).
/// Named destinations live in `/Dests` and in a two-leaf name tree.
fn document(first_page_annotations: &[String]) -> PdfDocument {
    let page = |extra: &str, annots: &str| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] {extra} /Annots [{annots}] >>"
        )
    };
    let rect = format!("<< {LINK} /Rect [0 0 100 50] /Dest [3 0 R /Fit] >>");
    let objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /Dests << /named [3 0 R /XYZ 50 120 null] \
         /viaDict << /D [3 0 R /FitH 80] >> /sideways [3 0 R /FitV 7] >> \
         /Names << /Dests 4 0 R >> >>"
            .to_owned(),
        "<< /Type /Pages /Kids [3 0 R 5 0 R 9 0 R 10 0 R 11 0 R] /Count 5 >>".to_owned(),
        page("", &first_page_annotations.join(" ")),
        "<< /Kids [6 0 R 7 0 R] >>".to_owned(),
        page("/Rotate 90", &rect),
        "<< /Limits [(a) (m)] /Names [(alpha) [3 0 R /Fit]] >>".to_owned(),
        "<< /Limits [(n) (zz)] /Names [(zeta) [3 0 R /FitR 10 20 30 140]] >>".to_owned(),
        String::new(),
        page("/Rotate 180", &rect),
        page("/Rotate 270", &rect),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /CropBox [50 50 250 150] \
             /Annots [<< {LINK} /Rect [60 60 100 80] /Dest [3 0 R /Fit] >>] >>"
        ),
    ];
    parse(Arc::new(build(&objects))).expect("document parses")
}

fn annotation(entries: &str) -> String {
    format!("<< {LINK} {entries} >>")
}

fn links_of(annotations: &[String]) -> Vec<PdfLink> {
    document(annotations)
        .page_links(0)
        .expect("page links")
        .to_vec()
}

fn page(index: usize, y: Option<f32>) -> LinkTarget {
    LinkTarget::Page { page: index, y }
}

fn approx(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 0.01,
        "{actual} is not {expected}"
    );
}

fn assert_rect(link: &PdfLink, expected: [f32; 4]) {
    let rect = link.rect;
    for (actual, expected) in [rect.x0, rect.y0, rect.x1, rect.y1]
        .into_iter()
        .zip(expected)
    {
        approx(actual, expected);
    }
}

#[test]
fn explicit_destinations_resolve_to_a_page_and_a_top_offset() {
    let links = links_of(&[
        annotation("/Rect [10 150 60 180] /Dest [3 0 R /XYZ 20 100 0]"),
        annotation("/Rect [10 150 60 180] /A << /S /GoTo /D [3 0 R /FitH 50] >>"),
        annotation("/Rect [10 150 60 180] /Dest [3 0 R /Fit]"),
        annotation("/Rect [10 150 60 180] /Dest [3 0 R /XYZ null null null]"),
        annotation("/Rect [10 150 60 180] /Dest [5 0 R /XYZ 40 0 null]"),
        // Turned 270 degrees, a destination without `left` has no height.
        annotation("/Rect [10 150 60 180] /Dest [10 0 R /FitH 50]"),
    ]);
    let targets: Vec<_> = links.iter().map(|link| link.target.clone()).collect();
    // Page space measures down from the top of a 200-point page.
    assert_eq!(
        targets,
        [
            page(0, Some(100.0)),
            page(0, Some(150.0)),
            page(0, None),
            page(0, None),
            // The destination page's own rotation applies: on a page turned
            // a quarter, user x runs down the page.
            page(1, Some(40.0)),
            page(3, None),
        ]
    );
    assert_rect(&links[0], [10.0, 20.0, 60.0, 50.0]);
}

#[test]
fn named_destinations_come_from_the_dests_dictionary_and_the_name_tree() {
    let links = links_of(&[
        annotation("/Rect [0 0 10 10] /Dest /named"),
        annotation("/Rect [0 0 10 10] /A << /S /GoTo /D /viaDict >>"),
        annotation("/Rect [0 0 10 10] /Dest (alpha)"),
        annotation("/Rect [0 0 10 10] /A << /S /GoTo /D (zeta) >>"),
        annotation("/Rect [0 0 10 10] /Dest (missing)"),
        annotation("/Rect [0 0 10 10] /Dest /sideways"),
    ]);
    let targets: Vec<_> = links.iter().map(|link| link.target.clone()).collect();
    assert_eq!(
        targets,
        [
            page(0, Some(80.0)),
            page(0, Some(120.0)),
            page(0, None),
            page(0, Some(60.0)),
            page(0, None),
        ]
    );
}

#[test]
fn uris_are_read_and_unsupported_actions_are_never_links() {
    let long = "a".repeat(MAX_URI_BYTES + 1);
    let links = links_of(&[
        annotation("/Rect [0 0 10 10] /A << /S /URI /URI (https://example.com/a?b=c) >>"),
        annotation("/Rect [0 0 10 10] /A << /S /URI /URI (javascript:alert\\(1\\)) >>"),
        annotation("/Rect [0 0 10 10] /A << /S /Launch /F (calc.exe) >>"),
        annotation("/Rect [0 0 10 10] /A << /S /JavaScript /JS (app.alert\\(1\\)) >>"),
        annotation("/Rect [0 0 10 10] /A << /S /GoToR /F (other.pdf) /D [0 /Fit] >>"),
        annotation("/Rect [0 0 10 10] /A << /S /SubmitForm /F (https://x.test) >>"),
        annotation(&format!("/Rect [0 0 10 10] /A << /S /URI /URI ({long}) >>")),
        annotation("/Rect [0 0 10 10] /A << /S /URI /URI () >>"),
        annotation("/Rect [0 0 10 10]"),
    ]);
    let targets: Vec<_> = links.into_iter().map(|link| link.target).collect();
    assert_eq!(
        targets,
        [
            LinkTarget::Uri("https://example.com/a?b=c".to_owned()),
            LinkTarget::Uri("javascript:alert(1)".to_owned()),
        ]
    );
}

#[test]
fn hidden_and_non_link_annotations_are_skipped() {
    let links = links_of(&[
        annotation("/Rect [0 0 10 10] /F 2 /Dest /named"),
        "<< /Type /Annot /Subtype /Widget /Rect [0 0 10 10] /Dest /named >>".to_owned(),
        annotation("/Rect [0 0 10 10] /F 4 /Dest /named"),
    ]);
    assert_eq!(links.len(), 1);
}

#[test]
fn a_wrapped_link_has_one_region_per_quadrilateral() {
    let quads = "[10 190 90 190 10 170 90 170 10 160 50 160 10 140 50 140]";
    let links = links_of(&[annotation(&format!(
        "/Rect [10 140 90 190] /QuadPoints {quads} /Dest /named"
    ))]);
    assert_eq!(links.len(), 2);
    assert_rect(&links[0], [10.0, 10.0, 90.0, 30.0]);
    assert_rect(&links[1], [10.0, 40.0, 50.0, 60.0]);
    assert_eq!(links[0].target, links[1].target);
}

#[test]
fn rotation_and_crop_box_map_user_space_to_page_space() {
    let doc = document(&[]);
    let region = |index: usize| doc.page_links(index).expect("links")[0].clone();
    // The user-space rectangle [0 0 100 50] on a 300 x 200 media box.
    assert_rect(&region(1), [0.0, 0.0, 50.0, 100.0]);
    assert_rect(&region(2), [200.0, 0.0, 300.0, 50.0]);
    assert_rect(&region(3), [150.0, 200.0, 200.0, 300.0]);
    // Cropped to [50 50 250 150]: [60 60 100 80] lies 10 right of, and 20
    // above the bottom of, the crop box that is 100 points tall.
    assert_rect(&region(4), [10.0, 70.0, 50.0, 90.0]);
}

#[test]
fn the_number_of_links_per_page_is_capped() {
    let many: Vec<String> = (0..MAX_LINKS_PER_PAGE + 50)
        .map(|_| annotation("/Rect [0 0 10 10] /Dest /named"))
        .collect();
    assert_eq!(links_of(&many).len(), MAX_LINKS_PER_PAGE);
}

#[test]
fn links_are_cached_and_a_missing_page_is_an_error() {
    let doc = document(&[annotation("/Rect [0 0 10 10] /Dest /named")]);
    assert!(doc.cached_page_links(0).is_none());
    let first = doc.page_links(0).expect("links");
    assert!(Arc::ptr_eq(
        &first,
        &doc.cached_page_links(0).expect("cached")
    ));
    assert_eq!(doc.page_links(9).unwrap_err(), PdfError::PageOutOfBounds(9));
    assert!(links_of(&[]).is_empty());
}

#[test]
fn a_cyclic_name_tree_terminates() {
    let objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /Names << /Dests 4 0 R >> >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] \
             /Annots [<< {LINK} /Rect [0 0 10 10] /Dest (nowhere) >>] >>"
        ),
        "<< /Kids [4 0 R 4 0 R] >>".to_owned(),
    ];
    let doc = parse(Arc::new(build(&objects))).expect("parses");
    assert!(doc.page_links(0).expect("links").is_empty());
}

/// A one-page document whose links name `names` in a name tree with the given
/// root `/Kids` and leaves.
fn name_tree_document(kids: &str, leaves: Vec<String>, annotations: &str) -> PdfDocument {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /Names << /Dests 4 0 R >> >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [{annotations}] >>"),
        format!("<< /Kids [{kids}] >>"),
    ];
    objects.extend(leaves);
    parse(Arc::new(build(&objects))).expect("parses")
}

#[test]
fn kids_pruned_by_limits_still_spend_the_lookup_budget() {
    // Thousands of kids whose limits exclude the name, then the leaf that holds it.
    let kids = format!("{} 6 0 R", "5 0 R ".repeat(5_000));
    let doc = name_tree_document(
        &kids,
        vec![
            "<< /Limits [(a) (b)] /Names [] >>".to_owned(),
            "<< /Limits [(y) (zzzz)] /Names [(zzz) [3 0 R /Fit]] >>".to_owned(),
        ],
        &annotation("/Rect [0 0 10 10] /Dest (zzz)"),
    );
    assert!(doc.page_links(0).expect("links").is_empty());
}

#[test]
fn a_page_of_many_distinct_names_in_one_leaf_keeps_every_link() {
    const NAMES: usize = 600;
    let entries: String = (0..NAMES)
        .map(|index| format!("(n{index:04}) [3 0 R /Fit] "))
        .collect();
    let annotations: String = (0..NAMES)
        .map(|index| annotation(&format!("/Rect [0 0 10 10] /Dest (n{index:04})")))
        .collect::<Vec<_>>()
        .join(" ");
    let doc = name_tree_document(
        "5 0 R",
        vec![format!("<< /Names [{entries}] >>")],
        &annotations,
    );
    assert_eq!(doc.page_links(0).expect("links").len(), NAMES);
}
