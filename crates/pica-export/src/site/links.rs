//! Re-pointing the links of one page's Pandoc AST at the generated site.
//!
//! Works on the AST only: every `Link` node the CST produced is looked at, no
//! Markdown or HTML text is scanned. Anchors need no work here, because the
//! AST's heading ids already are the Pica heading slugs.

use std::collections::HashSet;
use std::path::Path;

use serde_json::Value;

use super::paths::{PageMap, href, parent_dir, resolve_destination};
use super::{SiteIssue, SiteIssueKind};
use crate::ast::image::percent_decode;
use crate::error::ExportError;
use crate::materialize::Materializer;

/// Rewrites the links of the page `current` and collects what is broken.
pub(super) struct LinkRewriter<'a> {
    pub pages: &'a PageMap,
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
            Value::Object(map) => match map.get("t").and_then(Value::as_str) {
                Some("Link") => {
                    if let Some(text) = map.get_mut("c").and_then(|c| c.get_mut(1)) {
                        self.rewrite(text)?;
                    }
                    let url = map
                        .get("c")
                        .and_then(|c| c.pointer("/2/0"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    if let Some(new) = self.destination(&url)?
                        && let Some(slot) = map.get_mut("c").and_then(|c| c.pointer_mut("/2/0"))
                    {
                        *slot = Value::String(new);
                    }
                }
                Some("RawBlock" | "RawInline") => {}
                _ => {
                    for child in map.values_mut() {
                        self.rewrite(child)?;
                    }
                }
            },
            Value::Array(items) => {
                for child in items {
                    self.rewrite(child)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The URL a destination becomes, `None` to keep it as written.
    fn destination(&mut self, url: &str) -> Result<Option<String>, ExportError> {
        if url.is_empty() || is_external(url) {
            return Ok(None);
        }
        if let Some(fragment) = url.strip_prefix('#') {
            self.check_anchor(self.current, fragment, url);
            return Ok(None);
        }
        let split = url.find(['?', '#']).unwrap_or(url.len());
        let (path, rest) = url.split_at(split);
        let source = &self.pages.entries()[self.current].source;
        let Some(normalized) = resolve_destination(parent_dir(source), &percent_decode(path))
        else {
            self.broken(url);
            return Ok(None);
        };
        if let Some(target) = self.pages.find(&normalized) {
            if let Some((_, fragment)) = rest.split_once('#') {
                self.check_anchor(target, fragment, url);
            }
            let entries = self.pages.entries();
            return Ok(Some(
                href(&entries[self.current].output, &entries[target].output) + rest,
            ));
        }
        if !self.listed.contains(&normalized) {
            // Not in the tree (ignored, hidden): never published. A path that
            // is not there at all is just a broken link.
            if self.root.join(&normalized).exists() {
                self.report(SiteIssueKind::SkippedResource, url);
            } else {
                self.broken(url);
            }
            return Ok(None);
        }
        match self.images.place_linked_file(url)? {
            Some(placed) => Ok(Some(placed + rest)),
            None => {
                self.broken(url);
                Ok(None)
            }
        }
    }

    fn check_anchor(&mut self, page: usize, fragment: &str, written: &str) {
        let name = percent_decode(fragment);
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
