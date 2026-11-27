//! Link annotations of a PDF page: where they are and what they do.
//!
//! Only two actions are understood: a jump to a destination inside the same
//! document and an external URI. Every other action (Launch, JavaScript,
//! GoToR, SubmitForm …) is ignored and never executed. Parsing is lazy and per
//! page ([`PdfDocument::page_links`]) and bounded: the annotations scanned, the
//! links kept and the name-tree entries visited per page are all capped, so a
//! hostile file cannot make one page unboundedly expensive.

mod annots;
mod dest;
mod geometry;

pub(crate) use dest::NameCache;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use hayro::hayro_syntax::Pdf;

use crate::text::TextRect;
use crate::{PdfDocument, PdfError};

/// Annotations looked at on one page; the rest are ignored.
pub const MAX_ANNOTATIONS_PER_PAGE: usize = 5_000;
/// Links kept from one page.
pub const MAX_LINKS_PER_PAGE: usize = 1_000;
/// Longest URI kept, in bytes.
pub const MAX_URI_BYTES: usize = 2_048;
/// Deepest name-tree nesting followed when resolving a named destination.
pub const MAX_NAME_TREE_DEPTH: usize = 16;
/// Name-tree nodes, kids and entries visited by one name lookup.
pub const MAX_NAME_TREE_VISITS: usize = 20_000;

/// Name-tree visits one page may spend on all its named destinations.
pub const MAX_NAME_VISITS_PER_PAGE: usize = 500_000;

/// Pages whose links are kept per document.
const CACHED_PAGES: usize = 256;

/// What activating a link does.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkTarget {
    /// An external address. The scheme is **not** vetted here; the caller
    /// decides which schemes it opens.
    Uri(String),
    /// A position in this document.
    Page {
        /// Zero-based destination page.
        page: usize,
        /// Distance of the target from the page's top edge, in page points
        /// (the same space as [`TextRect`]), when the destination names one.
        y: Option<f32>,
    },
}

/// One clickable region of a page.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfLink {
    /// The region in page space (origin top left, PDF points).
    pub rect: TextRect,
    /// What the link does.
    pub target: LinkTarget,
}

impl PdfLink {
    /// Whether the page point `(x, y)` lies in the link's region.
    #[must_use]
    pub fn contains(&self, (x, y): (f32, f32)) -> bool {
        (self.rect.x0..=self.rect.x1).contains(&x) && (self.rect.y0..=self.rect.y1).contains(&y)
    }
}

/// Maps a page object to its zero-based index.
pub(crate) type PageIds = Arc<HashMap<(u32, i32), usize>>;

/// Records which object number each page has, so a destination's page
/// reference resolves to an index.
pub(crate) fn page_ids(pdf: &Pdf) -> PageIds {
    let ids = pdf
        .pages()
        .iter()
        .enumerate()
        .filter_map(|(index, page)| {
            let id = page.raw().obj_id()?;
            Some(((id.obj_number, id.gen_number), index))
        })
        .collect();
    Arc::new(ids)
}

/// A small cache of parsed pages, shared between clones of a document.
#[derive(Clone, Default)]
pub(crate) struct LinkCache(Arc<Mutex<HashMap<usize, Arc<[PdfLink]>>>>);

impl LinkCache {
    fn get(&self, page: usize) -> Option<Arc<[PdfLink]>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&page)
            .cloned()
    }

    fn insert(&self, page: usize, links: Arc<[PdfLink]>) {
        let mut pages = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if pages.len() >= CACHED_PAGES {
            pages.clear();
        }
        pages.insert(page, links);
    }
}

impl PdfDocument {
    /// The links of a zero-based page, parsing them on the calling thread when
    /// they are not cached. Callers should run this on a background executor.
    ///
    /// # Errors
    ///
    /// Returns [`PdfError::PageOutOfBounds`] for a missing page.
    pub fn page_links(&self, index: usize) -> Result<Arc<[PdfLink]>, PdfError> {
        if let Some(links) = self.cached_page_links(index) {
            return Ok(links);
        }
        let page = self
            .pdf
            .pages()
            .get(index)
            .ok_or(PdfError::PageOutOfBounds(index))?;
        let links: Arc<[PdfLink]> =
            annots::parse(&self.pdf, page, &self.page_ids, &self.name_cache).into();
        self.link_cache.insert(index, Arc::clone(&links));
        Ok(links)
    }

    /// The links of a page if they were already parsed; never blocks on
    /// parsing.
    #[must_use]
    pub fn cached_page_links(&self, index: usize) -> Option<Arc<[PdfLink]>> {
        self.link_cache.get(index)
    }
}
