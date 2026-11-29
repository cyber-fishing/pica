//! Re-pointing the links of one page's Pandoc AST at the generated site.
//!
//! Works on the AST only: every `Link` node the CST produced is looked at, no
//! Markdown or HTML text is scanned. Anchors need no work here, because the
//! AST's heading ids already are the Pica heading slugs.

use std::collections::HashSet;
use std::path::Path;

use pica_workspace::SiteVisibility;
use pica_workspace::uri::decode_link_component_lossy;

use serde_json::Value;

use super::paths::{PageMap, href, parent_dir, resolve_destination};
use super::{SiteIssue, SiteIssueKind};
use crate::error::ExportError;
use crate::materialize::Materializer;

/// Rewrites the links of the page `current` and collects what is broken.
pub(super) struct LinkRewriter<'a> {
    pub pages: &'a PageMap,
    /// What the site leaves out: listed paths and hidden pages.
    pub hidden: &'a SiteVisibility,
    /// The heading slugs of every page, indexed like `pages.entries()`.
    pub anchors: &'a [HashSet<String>],
    pub current: usize,
    pub images: &'a mut Materializer,
    /// The files the workspace tree lists: the only ones a link may copy.
    pub listed: &'a HashSet<String>,
    pub root: &'a Path,
    pub issues: Vec<SiteIssue>,
}

impl LinkRewriter<'_> {
    pub(super) fn rewrite(&mut self, value: &mut Value) -> Result<(), ExportError> {
        match value {
            Value::Object(map) => {
                if matches!(
                    map.get("t").and_then(Value::as_str),
                    Some("RawBlock" | "RawInline")
                ) {
                    return Ok(());
                }
                for child in map.values_mut() {
                    self.rewrite(child)?;
                }
            }
            Value::Array(items) => self.rewrite_list(items)?,
            _ => {}
        }
        Ok(())
    }

    /// Rewrites a list, where a `Link` can be re-pointed or, when its target is
    /// not published, replaced by its text.
    fn rewrite_list(&mut self, items: &mut Vec<Value>) -> Result<(), ExportError> {
        let mut rewritten = Vec::with_capacity(items.len());
        for mut item in std::mem::take(items) {
            if is_link(&item) {
                match self.link(&mut item)? {
                    Fate::Keep => rewritten.push(item),
                    Fate::Unlink => rewritten.extend(link_text(item)),
                }
            } else {
                self.rewrite(&mut item)?;
                rewritten.push(item);
            }
        }
        *items = rewritten;
        Ok(())
    }

    fn link(&mut self, link: &mut Value) -> Result<Fate, ExportError> {
        let Some(content) = link.get_mut("c") else {
            return Ok(Fate::Keep);
        };
        if let Some(text) = content.get_mut(1) {
            self.rewrite(text)?;
        }
        let url = content
            .pointer("/2/0")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        match self.destination(&url)? {
            Destination::Keep => {}
            Destination::Hidden => return Ok(Fate::Unlink),
            Destination::To(new) => {
                if let Some(slot) = content.pointer_mut("/2/0") {
                    *slot = Value::String(new);
                }
            }
        }
        Ok(Fate::Keep)
    }

    /// What a destination becomes: a new URL, the text alone when its page is
    /// not published, or as written.
    fn destination(&mut self, url: &str) -> Result<Destination, ExportError> {
        if url.is_empty() || is_external(url) {
            return Ok(Destination::Keep);
        }
        if let Some(fragment) = url.strip_prefix('#') {
            self.check_anchor(self.current, fragment, url);
            return Ok(Destination::Keep);
        }
        let split = url.find(['?', '#']).unwrap_or(url.len());
        let (path, rest) = url.split_at(split);
        let source = &self.pages.entries()[self.current].source;
        let Some(normalized) =
            resolve_destination(parent_dir(source), &decode_link_component_lossy(path))
        else {
            self.broken(url);
            return Ok(Destination::Keep);
        };
        if let Some(target) = self.pages.find(&normalized) {
            if let Some((_, fragment)) = rest.split_once('#') {
                self.check_anchor(target, fragment, url);
            }
            let entries = self.pages.entries();
            return Ok(Destination::To(
                href(&entries[self.current].output, &entries[target].output) + rest,
            ));
        }
        if self.hidden.is_hidden(&normalized) {
            self.report(SiteIssueKind::HiddenTarget, url);
            return Ok(Destination::Hidden);
        }
        if !self.listed.contains(&normalized) {
            // Not in the tree (ignored, hidden): never published. A path that
            // is not there at all is just a broken link.
            if self.root.join(&normalized).exists() {
                self.report(SiteIssueKind::SkippedResource, url);
            } else {
                self.broken(url);
            }
            return Ok(Destination::Keep);
        }
        match self.images.place_linked_file(url)? {
            Some(placed) => Ok(Destination::To(placed + rest)),
            // Refused because the site hides the real file: reported with the
            // other withheld targets of the page.
            None if self.images.withheld().iter().any(|target| target == url) => {
                Ok(Destination::Hidden)
            }
            None => {
                self.broken(url);
                Ok(Destination::Keep)
            }
        }
    }

    fn check_anchor(&mut self, page: usize, fragment: &str, written: &str) {
        let name = decode_link_component_lossy(fragment);
        if !name.is_empty() && !self.anchors[page].contains(&name) {
            self.report(SiteIssueKind::MissingAnchor, written);
        }
    }

    fn broken(&mut self, written: &str) {
        self.report(SiteIssueKind::BrokenLink, written);
    }

    fn report(&mut self, kind: SiteIssueKind, target: &str) {
        self.issues.push(SiteIssue {
            page: self.pages.entries()[self.current].source.clone(),
            kind,
            target: target.to_owned(),
        });
    }
}

/// What happens to one link.
enum Fate {
    Keep,
    Unlink,
}

/// What a link destination turns into.
enum Destination {
    Keep,
    Hidden,
    To(String),
}

fn is_link(value: &Value) -> bool {
    value.get("t").and_then(Value::as_str) == Some("Link")
}

/// The inlines of a `Link` node, which replace it.
fn link_text(mut link: Value) -> Vec<Value> {
    match link.pointer_mut("/c/1").map(Value::take) {
        Some(Value::Array(text)) => text,
        _ => Vec::new(),
    }
}

/// Whether a destination names another site or protocol (`https:`, `mailto:`,
/// `//host`), as opposed to a path.
fn is_external(url: &str) -> bool {
    if url.starts_with("//") {
        return true;
    }
    let scheme_end = url.find([':', '/', '?', '#']);
    scheme_end.is_some_and(|at| {
        url.as_bytes().get(at) == Some(&b':')
            && at > 0
            && url[..at]
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
    })
}

#[cfg(test)]
mod tests {
    use super::is_external;

    #[test]
    fn schemes_and_network_paths_are_external() {
        for url in ["https://a.b/c", "mailto:x@y.z", "//cdn.x/y", "tel:+1"] {
            assert!(is_external(url), "{url}");
        }
        for url in ["a.md", "../b/c.md#x", "./a:b.md", "x?y=a:b", "#a:b"] {
            assert!(!is_external(url), "{url}");
        }
    }
}
