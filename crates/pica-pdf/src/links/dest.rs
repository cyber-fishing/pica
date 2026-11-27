//! Resolves a link's destination: an explicit array, a name in the catalog's
//! `/Dests` dictionary, or a name in the `/Names /Dests` name tree.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::{Array, Dict, MaybeRef, Object};

use super::geometry::PageSpace;
use super::{
    LinkTarget, MAX_NAME_TREE_DEPTH, MAX_NAME_TREE_VISITS, MAX_NAME_VISITS_PER_PAGE, PageIds,
};

/// What examining one `/Kids` entry costs, in visits: it parses a dictionary,
/// unlike an entry of a `/Names` array.
const KID_COST: usize = 8;

/// Resolved names kept per document.
const CACHED_NAMES: usize = 4_096;

type PdfString<'a> = hayro::hayro_syntax::object::String<'a>;

/// Named destinations already resolved, shared between clones of a document:
/// a name used by many links (a table of contents) is looked up once. A name
/// whose lookup ran out of budget is not stored.
#[derive(Clone, Default)]
pub(crate) struct NameCache(Arc<Mutex<HashMap<Vec<u8>, Option<LinkTarget>>>>);

impl NameCache {
    fn get(&self, name: &[u8]) -> Option<Option<LinkTarget>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned()
    }

    fn insert(&self, name: &[u8], target: Option<LinkTarget>) {
        let mut names = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if names.len() >= CACHED_NAMES {
            names.clear();
        }
        names.insert(name.to_vec(), target);
    }
}

/// Looks destinations up for the links of one page. Each name-tree walk has
/// its own visit budget, and the walks of one page share a larger one.
pub(super) struct Resolver<'a> {
    pdf: &'a Pdf,
    catalog: Option<Dict<'a>>,
    ids: &'a PageIds,
    names: &'a NameCache,
    visits_left: usize,
    page_visits_left: usize,
}

impl<'a> Resolver<'a> {
    pub(super) fn new(pdf: &'a Pdf, ids: &'a PageIds, names: &'a NameCache) -> Self {
        let xref = pdf.xref();
        Self {
            pdf,
            catalog: xref.get::<Dict<'_>>(xref.root_id()),
            ids,
            names,
            visits_left: 0,
            page_visits_left: MAX_NAME_VISITS_PER_PAGE,
        }
    }

    /// The target a `/Dest` or `/D` value names.
    pub(super) fn destination(&mut self, value: &Object<'_>) -> Option<LinkTarget> {
        match value {
            Object::Array(array) => self.explicit(array),
            Object::Name(name) => self.named(name.as_ref()),
            Object::String(name) => self.named(name.as_bytes()),
            _ => None,
        }
    }

    fn named(&mut self, name: &[u8]) -> Option<LinkTarget> {
        if let Some(target) = self.names.get(name) {
            return target;
        }
        let allowance = MAX_NAME_TREE_VISITS.min(self.page_visits_left);
        self.visits_left = allowance;
        let target = self.resolve_name(name);
        self.page_visits_left -= allowance - self.visits_left;
        if self.visits_left > 0 {
            self.names.insert(name, target.clone());
        }
        target
    }

    fn resolve_name(&mut self, name: &[u8]) -> Option<LinkTarget> {
        let catalog = self.catalog.clone()?;
        let value = catalog
            .get::<Dict<'_>>(b"Dests")
            .and_then(|dests| dests.get::<Object<'_>>(name))
            .or_else(|| {
                let root = catalog
                    .get::<Dict<'_>>(b"Names")?
                    .get::<Dict<'_>>(b"Dests")?;
                self.tree_lookup(&root, name, 0)
            })?;
        match value {
            Object::Array(array) => self.explicit(&array),
            Object::Dict(dict) => self.explicit(&dict.get::<Array<'_>>(b"D")?),
            _ => None,
        }
    }

    /// Finds `key` in a name tree. `/Limits` prune subtrees that cannot hold
    /// it; depth and total visits are bounded.
    fn tree_lookup(&mut self, node: &Dict<'a>, key: &[u8], depth: usize) -> Option<Object<'a>> {
        if depth > MAX_NAME_TREE_DEPTH || !self.visit() {
            return None;
        }
        if let Some(names) = node.get::<Array<'_>>(b"Names") {
            let mut entries = names.flex_iter();
            while let Some(candidate) = entries.next::<PdfString<'_>>() {
                let value = entries.next::<Object<'_>>();
                if !self.visit() {
                    return None;
                }
                if candidate.as_bytes() == key {
                    return value;
                }
            }
        }
        for kid in node.get::<Array<'_>>(b"Kids")?.iter::<Dict<'_>>() {
            // Every kid costs a visit, pruned or not, so a huge `/Kids` array
            // cannot be scanned without bound.
            if !self.spend(KID_COST) {
                return None;
            }
            if !within_limits(&kid, key) {
                continue;
            }
            if let Some(found) = self.tree_lookup(&kid, key, depth + 1) {
                return Some(found);
            }
        }
        None
    }

    fn visit(&mut self) -> bool {
        self.spend(1)
    }

    fn spend(&mut self, visits: usize) -> bool {
        self.visits_left = self.visits_left.saturating_sub(visits);
        self.visits_left > 0
    }

    /// `[page /XYZ left top zoom]`, `[page /FitH top]` and the other forms.
    fn explicit(&self, array: &Array<'_>) -> Option<LinkTarget> {
        let mut items = array.raw_iter();
        let MaybeRef::Ref(page_ref) = items.next()? else {
            return None;
        };
        let page = *self.ids.get(&(page_ref.obj_number, page_ref.gen_number))?;
        // Heights are measured on the destination page, with its rotation.
        let space = PageSpace::of(self.pdf.pages().get(page)?);
        let kind = match items.next()? {
            MaybeRef::NotRef(Object::Name(name)) => name.as_str().to_owned(),
            _ => return None,
        };
        let numbers: Vec<Option<f64>> = items.take(4).map(|item| number(&item)).collect();
        let at = |index: usize| numbers.get(index).copied().flatten();
        // The coordinate each form leaves out is taken from the crop box's left edge,
        // so the point survives rotation; only a stated `top` becomes `y`.
        let (left, top) = match kind.as_str() {
            "XYZ" => (at(0), at(1)),
            "FitH" | "FitBH" => (None, at(0)),
            "FitR" => (at(0), at(3)),
            _ => (None, None),
        };
        // On a page turned a quarter the vertical position follows `left`; a
        // destination that states none has no usable height.
        let y = top
            .filter(|_| left.is_some() || !space.swaps_axes())
            .map(|top| space.point((left.unwrap_or(space.left), top)).1 as f32);
        Some(LinkTarget::Page {
            page,
            y: y.filter(|y| y.is_finite()),
        })
    }
}

fn number(item: &MaybeRef<Object<'_>>) -> Option<f64> {
    match item {
        MaybeRef::NotRef(Object::Number(number)) => Some(number.as_f64()),
        _ => None,
    }
}

/// Whether `key` can be inside a node whose `/Limits` are `[least greatest]`;
/// a node without usable limits is searched.
fn within_limits(node: &Dict<'_>, key: &[u8]) -> bool {
    let Some(limits) = node.get::<Array<'_>>(b"Limits") else {
        return true;
    };
    let mut bounds = limits.iter::<PdfString<'_>>();
    match (bounds.next(), bounds.next()) {
        (Some(least), Some(greatest)) => least.as_bytes() <= key && key <= greatest.as_bytes(),
        _ => true,
    }
}
