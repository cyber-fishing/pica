//! Reads the `/Link` annotations of one page.

use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::{Array, Dict, Name, Object, Rect};
use hayro::hayro_syntax::page::Page;

use super::dest::{NameCache, Resolver};
use super::geometry::PageSpace;
use super::{
    LinkTarget, MAX_ANNOTATIONS_PER_PAGE, MAX_LINKS_PER_PAGE, MAX_URI_BYTES, PageIds, PdfLink,
};

/// Quadrilaterals read from one annotation; a link wrapping over many lines
/// has one per line.
const MAX_QUADS: usize = 64;
const FLAG_HIDDEN: i32 = 1 << 1;
const FLAG_NO_VIEW: i32 = 1 << 5;

pub(super) fn parse(pdf: &Pdf, page: &Page<'_>, ids: &PageIds, names: &NameCache) -> Vec<PdfLink> {
    let Some(annotations) = page.raw().get::<Array<'_>>(b"Annots") else {
        return Vec::new();
    };
    let space = PageSpace::of(page);
    let mut resolver = Resolver::new(pdf, ids, names);
    let mut links = Vec::new();
    for annotation in annotations
        .iter::<Dict<'_>>()
        .take(MAX_ANNOTATIONS_PER_PAGE)
    {
        if links.len() >= MAX_LINKS_PER_PAGE {
            break;
        }
        if !is_visible_link(&annotation) {
            continue;
        }
        let Some(target) = target(&annotation, &mut resolver) else {
            continue;
        };
        for rect in regions(&annotation, space) {
            if links.len() >= MAX_LINKS_PER_PAGE {
                break;
            }
            links.push(PdfLink {
                rect,
                target: target.clone(),
            });
        }
    }
    links
}

fn is_visible_link(annotation: &Dict<'_>) -> bool {
    let is_link = annotation
        .get::<Name<'_>>(b"Subtype")
        .is_some_and(|name| name.as_str() == "Link");
    let flags = annotation.get::<i32>(b"F").unwrap_or(0);
    is_link && flags & (FLAG_HIDDEN | FLAG_NO_VIEW) == 0
}

/// The action of a link: a destination (`/Dest` or a `GoTo` action) or a URI.
/// Every other action type yields nothing.
fn target(annotation: &Dict<'_>, resolver: &mut Resolver<'_>) -> Option<LinkTarget> {
    if let Some(dest) = annotation.get::<Object<'_>>(b"Dest") {
        return resolver.destination(&dest);
    }
    let action = annotation.get::<Dict<'_>>(b"A")?;
    let kind = action.get::<Name<'_>>(b"S")?;
    match kind.as_str() {
        "GoTo" => resolver.destination(&action.get::<Object<'_>>(b"D")?),
        "URI" => {
            let uri = action.get::<hayro::hayro_syntax::object::String<'_>>(b"URI")?;
            uri_text(uri.as_bytes()).map(LinkTarget::Uri)
        }
        _ => None,
    }
}

/// A URI is 7-bit ASCII by specification; anything else, an empty string or
/// an overlong one is not a link.
fn uri_text(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    (!text.is_empty() && text.len() <= MAX_URI_BYTES).then(|| text.to_owned())
}

/// The clickable regions: one per quadrilateral, else the annotation `/Rect`.
fn regions(annotation: &Dict<'_>, space: PageSpace) -> Vec<crate::text::TextRect> {
    let quads: Vec<f64> = annotation
        .get::<Array<'_>>(b"QuadPoints")
        .map(|points| points.iter::<f64>().take(MAX_QUADS * 8).collect())
        .unwrap_or_default();
    let (quads, _) = quads.as_chunks::<8>();
    let from_quads: Vec<_> = quads
        .iter()
        .filter_map(|&[ax, ay, bx, by, cx, cy, dx, dy]| {
            space.bounds(&[(ax, ay), (bx, by), (cx, cy), (dx, dy)])
        })
        .collect();
    if !from_quads.is_empty() {
        return from_quads;
    }
    annotation
        .get::<Rect>(b"Rect")
        .and_then(|rect| {
            space.bounds(&[
                (rect.x0, rect.y0),
                (rect.x1, rect.y0),
                (rect.x1, rect.y1),
                (rect.x0, rect.y1),
            ])
        })
        .into_iter()
        .collect()
}
