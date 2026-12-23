//! Deterministic CST block fingerprints for fingerprint-guarded presentation
//! sidecars, built directly over `pica-markdown`'s lossless Green/Red CST.

use std::collections::HashMap;
use std::ops::Range;

use pica_buffer::TextSource;
use pica_markdown::cst::{
    child_of_kind, code_block_text, fenced_code_language, first_token, normalize_newlines,
    table_delimiters, text_without_prefixes,
};
use pica_markdown::{
    CompiledSyntaxRules, CustomBlockRule, CustomSyntaxRuleSet, DialectFlags, RedNode, SyntaxKind,
    SyntaxTree, TokenKind,
};
use serde::{Deserialize, Serialize};

use crate::sidecar::hlc::{fnv1a_64_hex, sha1_hex};

mod index;
pub use index::PresentationIndex;

#[derive(Debug)]
enum Block {
    Table(String, usize, Vec<String>),
    Fold(FoldBlockKind, String),
}
impl Block {
    fn base(&self) -> &str {
        match self {
            Self::Table(hash, ..) | Self::Fold(_, hash) => hash,
        }
    }
}

/// Deterministic fingerprint for one GFM pipe table in a Markdown document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableFingerprint {
    /// Stable occurrence-indexed key: `tbl:<fnv1a-16hex>#<occurrence>`.
    pub table_key: String,
    /// Base structural hash before the `#<occurrence>` suffix.
    pub base_hash: String,
    /// Zero-based occurrence index when identical tables appear in one document.
    pub occurrence: usize,
    /// Number of columns declared by the table header/delimiter row.
    pub column_count: usize,
    /// Normalized header cell labels in column order.
    pub headers: Vec<String>,
    /// UTF-8 byte range (`start..end`) of the `SyntaxKind::Table` node.
    pub byte_range: Range<usize>,
}

/// Kind of foldable or wrappable block tracked by [`FoldFingerprint`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FoldBlockKind {
    /// Fenced code block (` ```lang ... ``` ` or `~~~`).
    FencedCode,
    /// 4-space indented code block.
    IndentedCode,
    /// Callout block (`> [!NOTE] ...`).
    Callout,
    /// Collapsible ATX or Setext heading section (`#`..`######`).
    HeadingSection,
    /// Custom fold block (`:::fold ... :::`).
    CustomFold,
    /// Custom card block (`:::card ... :::`).
    CustomCard,
    /// Any other custom fenced or directive block.
    CustomBlock,
}

impl FoldBlockKind {
    /// Stable lowercase tag mixed into [`FoldFingerprint::base_hash`].
    #[must_use]
    pub const fn as_tag(self) -> &'static str {
        match self {
            Self::FencedCode => "fenced_code",
            Self::IndentedCode => "indented_code",
            Self::Callout => "callout",
            Self::HeadingSection => "heading_section",
            Self::CustomFold => "custom_fold",
            Self::CustomCard => "custom_card",
            Self::CustomBlock => "custom_block",
        }
    }
}

/// Deterministic fingerprint for one foldable/wrappable block in a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoldFingerprint {
    /// Stable occurrence-indexed key: `fold:<kind>:<sha1-40hex>#<occurrence>`.
    pub fold_key: String,
    /// Base content hash before the `#<occurrence>` suffix.
    pub base_hash: String,
    /// Zero-based occurrence index when identical blocks repeat in one document.
    pub occurrence: usize,
    /// Block category.
    pub kind: FoldBlockKind,
    /// UTF-8 byte range (`start..end`) of the block in source.
    pub byte_range: Range<usize>,
}

/// All deterministic CST fingerprints extracted from a Markdown document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentFingerprints {
    /// Every GFM pipe table in document order.
    pub tables: Vec<TableFingerprint>,
    /// Every foldable/wrappable block in document order.
    pub folds: Vec<FoldFingerprint>,
}

impl DocumentFingerprints {
    /// Looks up a table fingerprint by its `table_key`.
    #[must_use]
    pub fn table_by_key(&self, table_key: &str) -> Option<&TableFingerprint> {
        self.tables.iter().find(|t| t.table_key == table_key)
    }

    /// Looks up a fold fingerprint by its `fold_key`.
    #[must_use]
    pub fn fold_by_key(&self, fold_key: &str) -> Option<&FoldFingerprint> {
        self.folds.iter().find(|f| f.fold_key == fold_key)
    }
}

/// Parses `source` using Pica's single `pica-markdown` CST parser
/// ([`SyntaxTree::parse`] with [`DialectFlags::pica`]) and computes all table
/// and fold block fingerprints.
#[must_use]
pub fn compute_document_fingerprints(source: &str) -> DocumentFingerprints {
    let tree = SyntaxTree::parse(source, DialectFlags::pica());
    compute_document_fingerprints_from_tree(&tree, source)
}

/// Computes all table and fold block fingerprints from an existing
/// [`SyntaxTree`] using Pica's built-in custom block presets (`:::fold` and
/// `:::card`).
#[must_use]
pub fn compute_document_fingerprints_from_tree(
    tree: &SyntaxTree,
    source: &str,
) -> DocumentFingerprints {
    let default_rules = default_fold_custom_rules();
    compute_document_fingerprints_with_rules(tree, source, Some(&default_rules))
}

/// Computes all table and fold block fingerprints from an existing
/// [`SyntaxTree`] and optional workspace [`CompiledSyntaxRules`].
#[must_use]
pub fn compute_document_fingerprints_with_rules(
    tree: &SyntaxTree,
    source: &str,
    custom_rules: Option<&CompiledSyntaxRules>,
) -> DocumentFingerprints {
    let mut raw_tables: Vec<(String, usize, Vec<String>, Range<usize>)> = Vec::new();
    let mut raw_folds: Vec<(FoldBlockKind, String, Range<usize>)> = Vec::new();

    let mut collect = |block, range| match block {
        Block::Table(base, count, headers) => raw_tables.push((base, count, headers, range)),
        Block::Fold(kind, base) => raw_folds.push((kind, base, range)),
    };
    walk_cst_blocks(tree.root().child_nodes(), source, &mut collect);
    visit_custom(tree, source, custom_rules, &mut collect);

    // Sort in deterministic document order before assigning `#n` occurrence indices.
    raw_tables.sort_by(|a, b| {
        a.3.start
            .cmp(&b.3.start)
            .then_with(|| a.3.end.cmp(&b.3.end))
    });
    raw_folds.sort_by(|a, b| {
        a.2.start
            .cmp(&b.2.start)
            .then_with(|| b.2.end.cmp(&a.2.end))
            .then_with(|| a.0.as_tag().cmp(b.0.as_tag()))
    });

    let mut table_counts: HashMap<String, usize> = HashMap::new();
    let tables = raw_tables
        .into_iter()
        .map(|(base_hash, column_count, headers, byte_range)| {
            let entry = table_counts.entry(base_hash.clone()).or_insert(0);
            let occurrence = *entry;
            *entry += 1;
            let table_key = format!("{base_hash}#{occurrence}");
            TableFingerprint {
                table_key,
                base_hash,
                occurrence,
                column_count,
                headers,
                byte_range,
            }
        })
        .collect();

    let mut fold_counts: HashMap<String, usize> = HashMap::new();
    let folds = raw_folds
        .into_iter()
        .map(|(kind, base_hash, byte_range)| {
            let entry = fold_counts.entry(base_hash.clone()).or_insert(0);
            let occurrence = *entry;
            *entry += 1;
            let fold_key = format!("{base_hash}#{occurrence}");
            FoldFingerprint {
                fold_key,
                base_hash,
                occurrence,
                kind,
                byte_range,
            }
        })
        .collect();

    DocumentFingerprints { tables, folds }
}

fn default_fold_custom_rules() -> CompiledSyntaxRules {
    let ruleset = CustomSyntaxRuleSet {
        inline: Vec::new(),
        block: vec![
            CustomBlockRule::preset_fold(),
            CustomBlockRule::builtin_proof(),
            CustomBlockRule::preset_card(),
        ],
    };
    CompiledSyntaxRules::compile(&ruleset)
}

fn visit_custom(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    custom_rules: Option<&CompiledSyntaxRules>,
    visit: &mut impl FnMut(Block, Range<usize>),
) {
    if let Some(rules) = custom_rules {
        for matched in rules.scan_blocks(tree, source) {
            let fence_lower = matched
                .effective_rule
                .fence_type
                .trim()
                .to_ascii_lowercase();
            let kind = match fence_lower.as_str() {
                "fold" => FoldBlockKind::CustomFold,
                "card" => FoldBlockKind::CustomCard,
                _ => FoldBlockKind::CustomBlock,
            };
            let normalized_body = normalize_newlines(&matched.body);
            let mut payload = String::new();
            payload.push_str(kind.as_tag());
            payload.push('\0');
            payload.push_str(&fence_lower);
            payload.push('\0');
            payload.push_str(matched.title.trim());
            payload.push('\0');
            payload.push_str(normalized_body.trim());
            let base_hash = format!("fold:{}:{}", kind.as_tag(), sha1_hex(payload.as_bytes()));
            visit(Block::Fold(kind, base_hash), matched.byte_range);
        }
    }
}

fn walk_cst_blocks(
    mut roots: impl Iterator<Item = RedNode>,
    source: &(impl TextSource + ?Sized),
    visit: &mut impl FnMut(Block, Range<usize>),
) {
    let mut stack = Vec::new();
    while let Some(node) = stack.pop().or_else(|| roots.next()) {
        let range = node.range();
        let byte_range = range.start.get()..range.end.get();
        match node.kind() {
            SyntaxKind::Table => {
                let (base_hash, column_count, headers) = fingerprint_table_node(&node, source);
                visit(Block::Table(base_hash, column_count, headers), byte_range);
                continue;
            }
            SyntaxKind::FencedCodeBlock => {
                let lang = fenced_code_language(source, &node)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let body = code_block_text(source, &node);
                let base_hash = fold_hash(FoldBlockKind::FencedCode, &lang, &body);
                visit(
                    Block::Fold(FoldBlockKind::FencedCode, base_hash),
                    byte_range,
                );
                continue;
            }
            SyntaxKind::IndentedCodeBlock => {
                let body = code_block_text(source, &node);
                let base_hash = fold_hash(FoldBlockKind::IndentedCode, "", &body);
                visit(
                    Block::Fold(FoldBlockKind::IndentedCode, base_hash),
                    byte_range,
                );
                continue;
            }
            SyntaxKind::Heading => {
                let level = child_of_kind(&node, SyntaxKind::HeadingMarker)
                    .and_then(|marker| first_token(&marker))
                    .map_or(1_u8, |token| match token.kind() {
                        TokenKind::HashRun => {
                            u8::try_from(token.range().end.get() - token.range().start.get())
                                .map_or(6, |h| h.min(6))
                        }
                        TokenKind::EqualsRun => 1,
                        _ => 2,
                    });
                let raw_title = child_of_kind(&node, SyntaxKind::InlineContent)
                    .map(|c| text_without_prefixes(source, &c))
                    .unwrap_or_default();
                let cleaned = strip_html_comments(&raw_title);
                let normalized = normalize_cell_text(&cleaned);
                let level_tag = format!("h{level}");
                let base_hash = fold_hash(FoldBlockKind::HeadingSection, &level_tag, &normalized);
                visit(
                    Block::Fold(FoldBlockKind::HeadingSection, base_hash),
                    byte_range,
                );
                continue;
            }
            SyntaxKind::Callout => {
                let raw = normalize_newlines(&text_without_prefixes(source, &node));
                let trimmed = raw.trim_end_matches('\n');
                let base_hash = fold_hash(FoldBlockKind::Callout, "", trimmed);
                visit(Block::Fold(FoldBlockKind::Callout, base_hash), byte_range);
                // Continue descending so nested code blocks/tables inside a callout also get fingerprinted.
            }
            SyntaxKind::BlockQuote
            | SyntaxKind::List
            | SyntaxKind::ListItem
            | SyntaxKind::FootnoteDefinition => {}
            _ => continue,
        }
        // Only containers can contain other addressable blocks. In particular,
        // do not expand a paragraph just to traverse its inline content.
        stack.extend(node.child_nodes());
    }
}

fn fingerprint_table_node(
    node: &RedNode,
    source: &(impl TextSource + ?Sized),
) -> (String, usize, Vec<String>) {
    let headers: Vec<String> = child_of_kind(node, SyntaxKind::TableHeaderRow)
        .map(|row| {
            row.child_nodes()
                .filter(|child| child.kind() == SyntaxKind::TableCell)
                .map(|cell| normalize_cell_text(&text_without_prefixes(source, &cell)))
                .collect()
        })
        .unwrap_or_default();

    let delimiter_cols = child_of_kind(node, SyntaxKind::TableDelimiterRow)
        .map_or(0, |row| table_delimiters(&row).count());
    let column_count = headers.len().max(delimiter_cols);

    let mut payload = String::from("pica-table-v1\0");
    use std::fmt::Write as _;
    let _ = write!(&mut payload, "{column_count}\0");
    for cell in &headers {
        let _ = write!(&mut payload, "{}:{cell}\0", cell.len());
    }
    let base_hash = format!("tbl:{}", fnv1a_64_hex(payload.as_bytes()));
    (base_hash, column_count, headers)
}

fn normalize_cell_text(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_html_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        if let Some(end) = after.find("-->") {
            rest = &after[end + 3..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn fold_hash(kind: FoldBlockKind, qualifier: &str, normalized_body: &str) -> String {
    let mut payload =
        String::with_capacity(kind.as_tag().len() + qualifier.len() + normalized_body.len() + 4);
    payload.push_str(kind.as_tag());
    payload.push('\0');
    payload.push_str(qualifier);
    payload.push('\0');
    payload.push_str(normalized_body);
    format!("fold:{}:{}", kind.as_tag(), sha1_hex(payload.as_bytes()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn duplicate_tables_get_stable_occurrence_keys_and_column_changes_invalidate() {
        let doc = "\
# Report

| Name | Score |
| --- | --- |
| Alice | 95 |

Paragraph between tables.

|  Name  |  Score  |
| --- | --- |
| Bob | 88 |
";
        let fps = compute_document_fingerprints(doc);
        assert_eq!(fps.tables.len(), 2);
        assert_eq!(fps.tables[0].base_hash, fps.tables[1].base_hash);
        assert_eq!(fps.tables[0].occurrence, 0);
        assert_eq!(fps.tables[1].occurrence, 1);
        assert_ne!(fps.tables[0].table_key, fps.tables[1].table_key);
        assert_eq!(fps.tables[0].column_count, 2);
        assert_eq!(fps.tables[0].headers, vec!["Name", "Score"]);
        assert!(doc[fps.tables[0].byte_range.clone()].starts_with("| Name | Score |"));

        // Adding a column changes table_key so stale presentation overlays cannot misapply.
        let altered = "| Name | Score | Grade |\n| --- | --- | --- |\n| Alice | 95 | A |\n";
        let altered_fps = compute_document_fingerprints(altered);
        assert_eq!(altered_fps.tables.len(), 1);
        assert_ne!(altered_fps.tables[0].base_hash, fps.tables[0].base_hash);
    }

    #[test]
    fn fingerprints_code_blocks_callouts_and_custom_fold_card_blocks() {
        let doc = "\
```rust
fn main() {}
```

```rust
fn main() {}
```

    indented_line();

> [!NOTE] Heads up
> Important detail.

:::fold Expand details
Hidden body content.
:::

:::card Overview
Summary card body.
:::
";
        let fps = compute_document_fingerprints(doc);
        assert_eq!(fps.folds.len(), 6);
        assert_eq!(fps.folds[0].kind, FoldBlockKind::FencedCode);
        assert_eq!(fps.folds[1].kind, FoldBlockKind::FencedCode);
        assert_eq!(fps.folds[0].base_hash, fps.folds[1].base_hash);
        assert_eq!(fps.folds[0].occurrence, 0);
        assert_eq!(fps.folds[1].occurrence, 1);
        assert_eq!(fps.folds[2].kind, FoldBlockKind::IndentedCode);
        assert_eq!(fps.folds[3].kind, FoldBlockKind::Callout);
        assert_eq!(fps.folds[4].kind, FoldBlockKind::CustomFold);
        assert_eq!(fps.folds[5].kind, FoldBlockKind::CustomCard);
    }
}
