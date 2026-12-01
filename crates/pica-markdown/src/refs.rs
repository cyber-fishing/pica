//! The document-level reference index.
//!
//! Every top-level block carries a small, position-independent summary of
//! the link reference definitions and footnote definitions inside it. The
//! document index merges those summaries in document order. See
//! `docs/markdown-frontend.zh-CN.md` §5.2.

use std::collections::{BTreeSet, HashMap};
use std::mem::size_of;
use std::sync::Arc;

/// One link reference definition, as written in the source.
///
/// The destination and title are raw source text: backslash escapes and
/// entity references are not resolved here, because that is inline-level
/// processing. Line endings inside a multi-line title are normalised to
/// `\n` and the indentation of its continuation lines is removed, exactly as
/// CommonMark strips paragraph continuation indentation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LinkDefinition {
    /// The normalised label (see [`normalize_label`]).
    pub label: String,
    /// The destination without enclosing `<` `>`.
    pub destination: String,
    /// The title without its delimiters, if the definition has one.
    pub title: Option<String>,
}

/// The definitions found inside one top-level block, in document order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct BlockReferences {
    /// Link reference definitions.
    pub links: Vec<LinkDefinition>,
    /// Normalised footnote labels of footnote definitions.
    pub footnotes: Vec<String>,
}

impl BlockReferences {
    /// Returns `true` when the block defines nothing.
    pub fn is_empty(&self) -> bool {
        self.links.is_empty() && self.footnotes.is_empty()
    }

    /// Appends the definitions of a later sibling or descendant.
    pub fn extend(&mut self, other: Self) {
        self.links.extend(other.links);
        self.footnotes.extend(other.footnotes);
    }

    /// Converts the summary into the shared form stored per top-level block.
    pub fn into_shared(self) -> Option<Arc<Self>> {
        (!self.is_empty()).then(|| Arc::new(self))
    }
}

/// A footnote known to the document.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FootnoteEntry {
    /// The normalised label.
    pub label: String,
    /// The 1-based number, assigned by order of first definition.
    pub number: u32,
    /// How many definitions use this label; more than one means the later
    /// ones are shadowed duplicates.
    pub definitions: u32,
}

/// The merged link and footnote definitions of a whole document.
///
/// Link labels follow CommonMark: the first definition of a normalised label
/// wins, and every later duplicate is kept (in order) so that diagnostics can
/// report it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReferenceIndex {
    links: HashMap<String, Vec<LinkDefinition>>,
    footnotes: Vec<FootnoteEntry>,
    footnote_numbers: HashMap<String, usize>,
}

impl ReferenceIndex {
    /// Merges per-block summaries given in document order.
    pub(crate) fn merge<'a>(blocks: impl IntoIterator<Item = &'a BlockReferences>) -> Self {
        let mut index = Self::default();
        for block in blocks {
            for link in &block.links {
                index
                    .links
                    .entry(link.label.clone())
                    .or_default()
                    .push(link.clone());
            }
            for label in &block.footnotes {
                match index.footnote_numbers.get(label) {
                    Some(&position) => {
                        if let Some(entry) = index.footnotes.get_mut(position) {
                            entry.definitions = entry.definitions.saturating_add(1);
                        }
                    }
                    None => {
                        let number = u32::try_from(index.footnotes.len() + 1).unwrap_or(u32::MAX);
                        index
                            .footnote_numbers
                            .insert(label.clone(), index.footnotes.len());
                        index.footnotes.push(FootnoteEntry {
                            label: label.clone(),
                            number,
                            definitions: 1,
                        });
                    }
                }
            }
        }
        index
    }

    /// Returns `true` when the document defines no links and no footnotes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.links.is_empty() && self.footnotes.is_empty()
    }

    /// Looks up the effective (first) definition of a link label as written
    /// in the source; the label is normalised first.
    #[must_use]
    pub fn link(&self, label: &str) -> Option<&LinkDefinition> {
        self.links.get(&normalize_label(label))?.first()
    }

    /// Returns every definition of a link label in document order; all but
    /// the first are shadowed duplicates.
    #[must_use]
    pub fn link_definitions(&self, label: &str) -> &[LinkDefinition] {
        self.links
            .get(&normalize_label(label))
            .map_or(&[], Vec::as_slice)
    }

    /// Iterates over the effective link definitions in no particular order.
    pub fn links(&self) -> impl Iterator<Item = &LinkDefinition> {
        self.links.values().filter_map(|all| all.first())
    }

    /// Iterates over the shadowed duplicate link definitions.
    pub fn duplicate_links(&self) -> impl Iterator<Item = &LinkDefinition> {
        self.links.values().flat_map(|all| all.iter().skip(1))
    }

    /// Looks up a footnote by its label as written in the source.
    #[must_use]
    pub fn footnote(&self, label: &str) -> Option<&FootnoteEntry> {
        let position = *self.footnote_numbers.get(&normalize_label(label))?;
        self.footnotes.get(position)
    }

    /// Returns the footnotes in numbering order.
    #[must_use]
    pub fn footnotes(&self) -> &[FootnoteEntry] {
        &self.footnotes
    }
}

/// The exact reference values observed while resolving one inline node.
///
/// Unlike an epoch, this can remain valid when unrelated definitions change.
/// Values are compared directly rather than hashed, so a fingerprint collision
/// cannot produce a stale syntax tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReferenceSnapshot {
    links: Vec<(String, Option<LinkDefinition>)>,
    /// Labels and their definition-order number; `None` records a failed lookup.
    footnotes: Vec<(String, Option<u32>)>,
}

impl ReferenceSnapshot {
    /// Whether every successful and failed lookup still has the same value.
    #[must_use]
    pub fn matches(&self, index: &ReferenceIndex) -> bool {
        self.links.iter().all(|(label, expected)| {
            index.links.get(label).and_then(|all| all.first()) == expected.as_ref()
        }) && self.footnotes.iter().all(|(label, expected)| {
            index
                .footnote_numbers
                .get(label)
                .and_then(|position| index.footnotes.get(*position))
                .map(|entry| entry.number)
                == *expected
        })
    }

    /// Whether this node performs no reference lookups.
    #[doc(hidden)]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.links.is_empty() && self.footnotes.is_empty()
    }

    /// Heap bytes owned by this snapshot's reference keys and values.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.links.capacity() * size_of::<(String, Option<LinkDefinition>)>()
            + self.footnotes.capacity() * size_of::<(String, Option<u32>)>()
            + self
                .links
                .iter()
                .map(|(label, definition)| {
                    label.capacity()
                        + definition.as_ref().map_or(0, |definition| {
                            definition.label.capacity()
                                + definition.destination.capacity()
                                + definition
                                    .title
                                    .as_ref()
                                    .map_or(0, |title| title.capacity())
                        })
                })
                .sum::<usize>()
            + self
                .footnotes
                .iter()
                .map(|(label, _)| label.capacity())
                .sum::<usize>()
    }
}

#[derive(Debug, Default)]
pub(crate) struct ReferenceDependencies {
    pub links: BTreeSet<String>,
    pub footnotes: BTreeSet<String>,
}

impl ReferenceDependencies {
    pub fn snapshot(&self, index: &ReferenceIndex) -> ReferenceSnapshot {
        ReferenceSnapshot {
            links: self
                .links
                .iter()
                .map(|label| {
                    (
                        label.clone(),
                        index.links.get(label).and_then(|all| all.first()).cloned(),
                    )
                })
                .collect(),
            footnotes: self
                .footnotes
                .iter()
                .map(|label| {
                    (
                        label.clone(),
                        index
                            .footnote_numbers
                            .get(label)
                            .and_then(|position| index.footnotes.get(*position))
                            .map(|entry| entry.number),
                    )
                })
                .collect(),
        }
    }
}

/// Normalises a link or footnote label for matching (CommonMark §4.7).
///
/// Surrounding brackets are not expected. Leading and trailing whitespace is
/// removed, internal runs of spaces, tabs and line endings collapse to one
/// space, and the result is Unicode case folded (lower case then upper case,
/// which maps for example `ẞ` and `ss` to the same key).
#[must_use]
pub fn normalize_label(label: &str) -> String {
    let mut collapsed = String::with_capacity(label.len());
    for word in label
        .split([' ', '\t', '\n', '\r'])
        .filter(|word| !word.is_empty())
    {
        if !collapsed.is_empty() {
            collapsed.push(' ');
        }
        collapsed.push_str(word);
    }
    collapsed.to_lowercase().to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(label: &str, destination: &str) -> LinkDefinition {
        LinkDefinition {
            label: normalize_label(label),
            destination: destination.to_owned(),
            title: None,
        }
    }

    #[test]
    fn labels_fold_case_and_collapse_whitespace() {
        assert_eq!(normalize_label("  Foo \t\r\n bar "), "FOO BAR");
        assert_eq!(normalize_label("ẞ"), normalize_label("ss"));
        assert_eq!(normalize_label("Привет"), normalize_label("ПРИВЕТ"));
        assert_eq!(normalize_label(" \n "), "");
    }

    #[test]
    fn first_definition_wins_and_duplicates_stay_visible() {
        let first = BlockReferences {
            links: vec![link("Foo", "/a")],
            footnotes: vec![normalize_label("n")],
        };
        let second = BlockReferences {
            links: vec![link("foo", "/b"), link("bar", "/c")],
            footnotes: vec![normalize_label("m"), normalize_label("N")],
        };
        let index = ReferenceIndex::merge([&first, &second]);
        assert_eq!(
            index.link("FOO").map(|d| d.destination.as_str()),
            Some("/a")
        );
        assert_eq!(index.link_definitions("foo").len(), 2);
        assert_eq!(index.duplicate_links().count(), 1);
        assert_eq!(
            index.footnote("n").map(|f| (f.number, f.definitions)),
            Some((1, 2))
        );
        assert_eq!(index.footnote("M").map(|f| f.number), Some(2));
        assert_eq!(index, ReferenceIndex::merge([&first, &second]));
        assert_ne!(index, ReferenceIndex::merge([&second, &first]));
    }
}
