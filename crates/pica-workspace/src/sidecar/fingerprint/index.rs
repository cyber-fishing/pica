//! Incremental, range-addressable view of presentation keys. The on-disk
//! format and duplicate numbering are shared with the full export API.

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use pica_markdown::SyntaxId;

use super::*;
use crate::sidecar::{
    DocumentPresentationRecord, ResolvedDocumentPresentation, resolve_presentation,
};

#[derive(Clone, Debug)]
struct Entry {
    bytes: Range<usize>,
    // The furthest containing range up to and including this index.
    through: usize,
    block: Arc<Block>,
    occurrence: usize,
    key: OnceLock<Box<str>>,
}

impl Entry {
    fn new(block: Block, bytes: Range<usize>) -> Self {
        Self {
            bytes,
            through: 0,
            block: Arc::new(block),
            occurrence: 0,
            key: OnceLock::new(),
        }
    }

    fn key(&self) -> &str {
        self.key
            .get_or_init(|| format!("{}#{}", self.block.base(), self.occurrence).into_boxed_str())
    }

    fn custom(&self) -> bool {
        matches!(
            &*self.block,
            Block::Fold(
                FoldBlockKind::CustomCard | FoldBlockKind::CustomFold | FoldBlockKind::CustomBlock,
                _
            )
        )
    }
}

/// Matching table and fold keys for a single document. Keeps no document text
/// or tree. It can be updated across a bounded sequence of incremental edits.
#[derive(Clone, Debug, Default)]
pub struct PresentationIndex {
    tree: Option<SyntaxId>,
    len: usize,
    entries: Vec<Entry>,
    has_custom: bool,
}

impl PresentationIndex {
    /// Updates the built-in fold and table index. Unrelated trees, or edits
    /// outside the retained lineage, are always reindexed from scratch.
    pub fn update(&mut self, tree: &SyntaxTree, source: &(impl TextSource + ?Sized)) {
        if self.tree == Some(tree.id()) {
            return;
        }
        let change = self.tree.and_then(|id| tree.changed_blocks_since(id));
        if let Some(change) = change {
            let at = |i| {
                tree.top_level_range(i)
                    .map_or(source.len(), |r| r.start.get())
            };
            let start = at(change.new.start);
            let new_end = at(change.new.end);
            // The suffix after the replacement has exactly the same bytes.
            let old_end = self.len - (source.len() - new_end);
            let first = self.entries.partition_point(|e| e.bytes.start < start);
            let end = self.entries.partition_point(|e| e.bytes.start < old_end);
            let mut inserted = Vec::new();
            walk_cst_blocks(
                addressable_roots(tree, change.new),
                source,
                &mut |block, bytes| inserted.push(Entry::new(block, bytes)),
            );
            let renumber = !inserted.is_empty() || first != end;
            if old_end != new_end {
                for e in &mut self.entries[end..] {
                    e.bytes =
                        (e.bytes.start - old_end + new_end)..(e.bytes.end - old_end + new_end);
                    e.through = e.through - old_end + new_end;
                }
            }
            if renumber {
                sort_entries(&mut inserted);
                self.entries.splice(first..end, inserted);
            }
            // A custom fence may contain any number of top-level blocks. A
            // change to either delimiter can affect both sides of the splice.
            let has_custom = self.refresh_custom(tree, source);
            if renumber || has_custom {
                self.renumber();
            }
        } else {
            self.entries.clear();
            self.has_custom = false;
            walk_cst_blocks(
                addressable_roots(tree, 0..tree.top_level_count()),
                source,
                &mut |block, bytes| {
                    self.entries.push(Entry::new(block, bytes));
                },
            );
            self.refresh_custom(tree, source);
            sort_entries(&mut self.entries);
            self.renumber();
        }
        self.tree = Some(tree.id());
        self.len = source.len();
    }

    fn refresh_custom(&mut self, tree: &SyntaxTree, source: &(impl TextSource + ?Sized)) -> bool {
        let removed = self.has_custom;
        if removed {
            self.entries.retain(|entry| !entry.custom());
        }
        let base_count = self.entries.len();
        visit_custom(
            tree,
            source,
            Some(&default_fold_custom_rules()),
            &mut |block, bytes| {
                self.entries.push(Entry::new(block, bytes));
            },
        );
        self.has_custom = base_count != self.entries.len();
        if self.has_custom {
            sort_entries(&mut self.entries);
        }
        removed || self.has_custom
    }

    // A structural insertion/deletion can change all following duplicate
    // ordinals, even outside the edited range. Share equal descriptors.
    fn renumber(&mut self) {
        let mut seen: HashMap<String, (Arc<Block>, usize)> = HashMap::new();
        let mut through = 0;
        for e in &mut self.entries {
            through = through.max(e.bytes.end);
            e.through = through;
            let occurrence = if let Some((block, count)) = seen.get_mut(e.block.base()) {
                e.block = Arc::clone(block);
                *count += 1;
                *count
            } else {
                seen.insert(e.block.base().to_owned(), (Arc::clone(&e.block), 0));
                0
            };
            if occurrence != e.occurrence {
                e.occurrence = occurrence;
                e.key.take();
            }
        }
    }

    /// Returns the table key for a rendered table or a range inside it.
    #[must_use]
    pub fn table_key(&self, bytes: Range<usize>) -> Option<&str> {
        self.lookup(bytes, |b| matches!(b, Block::Table(..)))
    }

    /// Returns the key of the requested kind at a rendered source range.
    #[must_use]
    pub fn fold_key(&self, bytes: Range<usize>, kinds: &[FoldBlockKind]) -> Option<&str> {
        self.lookup(
            bytes,
            |b| matches!(b, Block::Fold(kind, _) if kinds.contains(kind)),
        )
    }

    fn lookup(&self, bytes: Range<usize>, matches: impl Fn(&Block) -> bool) -> Option<&str> {
        let first = self.entries.partition_point(|e| e.through <= bytes.start);
        let mut enclosing = None;
        let mut overlap = None;
        for e in &self.entries[first..] {
            if e.bytes.start > bytes.start && e.bytes.start >= bytes.end {
                break;
            }
            if !matches(&e.block) {
                continue;
            }
            if e.bytes.start == bytes.start {
                return Some(e.key());
            }
            if e.bytes.start <= bytes.start && e.bytes.end >= bytes.end {
                enclosing.get_or_insert(e);
            }
            if e.bytes.start < bytes.end && e.bytes.end > bytes.start {
                overlap.get_or_insert(e);
            }
        }
        enclosing.or(overlap).map(Entry::key)
    }

    /// Resolves only stored keys. Unseen tables need neither a formatted
    /// occurrence key nor a copy of their normalized headers.
    #[must_use]
    pub fn resolve(&self, record: &DocumentPresentationRecord) -> ResolvedDocumentPresentation {
        let wanted: HashSet<_> = record
            .tables
            .keys()
            .chain(record.blocks.keys())
            .filter_map(|key| {
                let (base, n) = key.rsplit_once('#')?;
                Some((base, n.parse::<usize>().ok()?))
            })
            .collect();
        let mut fps = DocumentFingerprints::default();
        if !wanted.is_empty() {
            for e in &self.entries {
                if !wanted.contains(&(e.block.base(), e.occurrence)) {
                    continue;
                }
                match &*e.block {
                    Block::Table(base_hash, column_count, headers) => {
                        fps.tables.push(TableFingerprint {
                            table_key: e.key().to_owned(),
                            base_hash: base_hash.clone(),
                            occurrence: e.occurrence,
                            column_count: *column_count,
                            headers: headers.clone(),
                            byte_range: e.bytes.clone(),
                        })
                    }
                    Block::Fold(kind, base_hash) => fps.folds.push(FoldFingerprint {
                        fold_key: e.key().to_owned(),
                        base_hash: base_hash.clone(),
                        occurrence: e.occurrence,
                        kind: *kind,
                        byte_range: e.bytes.clone(),
                    }),
                }
            }
        }
        resolve_presentation(record, &fps)
    }
}

// Skip common leaves before constructing a red node. Containers still
// enter walk_cst_blocks, which descends into nested tables and folds.
// Range iteration uses a single cursor even for a full-document edit.
fn addressable_roots(
    tree: &SyntaxTree,
    blocks: Range<usize>,
) -> impl Iterator<Item = RedNode> + '_ {
    tree.top_level_spans_from(blocks.start)
        .take(blocks.len())
        .enumerate()
        .filter(|(_, (kind, _))| {
            !matches!(
                kind,
                SyntaxKind::Paragraph
                    | SyntaxKind::BlankLines
                    | SyntaxKind::Heading
                    | SyntaxKind::ThematicBreak
            )
        })
        .filter_map(move |(offset, _)| tree.top_level_block(blocks.start + offset))
}

fn sort_entries(entries: &mut [Entry]) {
    entries.sort_unstable_by(|a, b| {
        a.bytes
            .start
            .cmp(&b.bytes.start)
            .then_with(|| b.bytes.end.cmp(&a.bytes.end))
            .then_with(|| a.block.base().cmp(b.block.base()))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidecar::{BlockPresentation, HlcStamp, LwwEntry, TablePresentation};
    use pica_buffer::{BufferOffset, InputEdit, Rope};

    const TABLE: &str = "| A | B |\n| --- | --- |\n| 甲 | 1 |\n\n";
    const CODE: &str = "~~~rust\nfn main() {}\n~~~\n\n";

    fn verify(index: &mut PresentationIndex, tree: &SyntaxTree, text: &str) {
        index.update(tree, &Rope::from(text));
        let full = compute_document_fingerprints(text);
        assert_eq!(index.entries.len(), full.tables.len() + full.folds.len());
        let mut stored = DocumentPresentationRecord::default();
        let stamp = HlcStamp::new(1, 1, "test");
        for t in &full.tables {
            assert_eq!(
                index.table_key(t.byte_range.clone()),
                Some(t.table_key.as_str())
            );
            stored.tables.insert(
                t.table_key.clone(),
                LwwEntry::live(
                    TablePresentation {
                        widths: vec![Some(125.0)],
                        ..Default::default()
                    },
                    stamp.clone(),
                ),
            );
        }
        for f in &full.folds {
            assert_eq!(
                index.fold_key(f.byte_range.clone(), &[f.kind]),
                Some(f.fold_key.as_str())
            );
            stored.blocks.insert(
                f.fold_key.clone(),
                LwwEntry::live(
                    BlockPresentation {
                        folded: Some(true),
                        ..Default::default()
                    },
                    stamp.clone(),
                ),
            );
        }
        stored.blocks.insert(
            "fold:lost#0".into(),
            LwwEntry::live(BlockPresentation::default(), stamp.clone()),
        );
        stored.tables.insert(
            "broken".into(),
            LwwEntry::live(TablePresentation::default(), stamp),
        );
        assert_eq!(index.resolve(&stored), resolve_presentation(&stored, &full));
    }

    fn replace(tree: &SyntaxTree, text: &mut String, old: &str, new: &str) -> SyntaxTree {
        let start = text.find(old).unwrap();
        text.replace_range(start..start + old.len(), new);
        tree.reparse(
            text,
            InputEdit {
                start: BufferOffset::new(start),
                old_end: BufferOffset::new(start + old.len()),
                new_end: BufferOffset::new(start + new.len()),
            },
        )
    }

    #[test]
    fn edits_before_duplicates_retain_canonical_keys_and_ranges() {
        let mut index = PresentationIndex::default();
        let mut text = format!(
            "# 记录\n\n{TABLE}{CODE}{TABLE}{CODE}> [!NOTE] 内容\n> ~~~rust\n> fn main() {{}}\n> ~~~\n\n尾声\n"
        );
        let mut tree = SyntaxTree::parse(&text, DialectFlags::pica());
        verify(&mut index, &tree, &text);
        for (old, new) in [
            ("记录", "题🙂"),
            (TABLE, ""),
            (CODE, ""),
            ("", TABLE),
            ("", CODE),
            ("甲", "乙"),
            ("A", "新"),
            ("尾声", "尾声\n\n:::fold 标题\n\n内容\n\n:::\n"),
            ("内容\n\n:::", "内容\n\n?"),
            ("?", ":::"),
        ] {
            tree = replace(&tree, &mut text, old, new);
            verify(&mut index, &tree, &text);
        }
        for i in 0..48 {
            tree = replace(&tree, &mut text, "尾声", "尾声★");
            if i == 3 || i == 47 {
                verify(&mut index, &tree, &text);
            }
        }
        verify(&mut index, &SyntaxTree::parse("", DialectFlags::pica()), "");
    }

    #[test]
    fn empty_metadata_keeps_repeated_block_keys_lazy_and_shared() {
        let source = format!("{TABLE}{CODE}").repeat(800);
        let tree = SyntaxTree::parse(&source, DialectFlags::pica());
        let mut index = PresentationIndex::default();
        index.update(&tree, &source);
        assert_eq!(
            index.resolve(&DocumentPresentationRecord::default()),
            ResolvedDocumentPresentation::default()
        );
        assert_eq!(index.entries.len(), 1600);
        assert!(index.entries.iter().all(|e| e.key.get().is_none()));
        assert!(Arc::ptr_eq(
            &index.entries[1].block,
            &index.entries[1599].block
        ));
        let end = source.len() - 6;
        assert!(
            index
                .fold_key(end..end + 1, &[FoldBlockKind::FencedCode])
                .unwrap()
                .ends_with("#799")
        );
        assert_eq!(
            index
                .entries
                .iter()
                .filter(|e| e.key.get().is_some())
                .count(),
            1
        );
    }
}
