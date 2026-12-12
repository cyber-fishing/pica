use std::path::Path;

use chrono::{DateTime, Local};
use pica_buffer::{Rope, TextSource as _};
use pica_editor::{
    Container, Leaf, LeafKind, ProjectionPolicy, RunStyle, ViewportProjection, present_block,
};
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};
use pica_workspace::{EntryKind, FileLister, FolderViewRules, TreeEntry, WorkspacePath};

use super::types::{
    ExcerptBlock, ExcerptBlockKind, ExcerptSpan, FolderEntry, FolderEntryKind, FolderSort,
    MarkdownExcerpt,
};
use super::{PREVIEW_LINE_CHARS, PREVIEW_MAX_BLOCKS};

/// Extracts up to 4 formatted blocks from a Markdown prefix (typically at most
/// 8 KiB from [`FileLister::markdown_prefix`]) using Pica's shared CST.
#[must_use]
pub(crate) fn extract_markdown_excerpt(prefix: &str, dialect: DialectFlags) -> MarkdownExcerpt {
    let rope = Rope::from(prefix);
    let tree = SyntaxTree::parse(&rope, dialect);
    let projection =
        ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    let blocks = (0..tree.top_level_count())
        .filter(|&i| tree.top_level_kind(i) != Some(SyntaxKind::BlankLines))
        .filter_map(|i| present_block(&rope, &tree, &projection, i))
        .flat_map(|block| block.leaves)
        .filter_map(|leaf| excerpt_block_from_leaf(&rope, leaf))
        .take(PREVIEW_MAX_BLOCKS)
        .collect();
    MarkdownExcerpt {
        blocks,
        child_count: None,
    }
}

fn excerpt_block_from_leaf(rope: &Rope, leaf: Leaf) -> Option<ExcerptBlock> {
    let (base_kind, code_block) = match leaf.kind {
        LeafKind::Heading { level } => (ExcerptBlockKind::Heading { level }, false),
        LeafKind::Paragraph => (ExcerptBlockKind::Paragraph, false),
        LeafKind::CodeBlock { .. } => (ExcerptBlockKind::Code, true),
        _ => return None,
    };
    let quoted = leaf
        .containers
        .iter()
        .any(|c| matches!(c, Container::Quote | Container::Callout { .. }));
    let marker = leaf
        .containers
        .iter()
        .rev()
        .find_map(|c| match c {
            Container::ListItem { marker, first } => Some((*marker, *first)),
            _ => None,
        })
        .and_then(|(marker, first)| first.then_some(marker));
    let kind = match base_kind {
        ExcerptBlockKind::Paragraph => match marker {
            Some(marker) => ExcerptBlockKind::ListItem { marker },
            None if quoted => ExcerptBlockKind::Quote,
            None => ExcerptBlockKind::Paragraph,
        },
        other => other,
    };

    let mut text = String::new();
    let mut spans = Vec::new();
    let mut remaining = PREVIEW_LINE_CHARS;
    for run in leaf.runs {
        if run
            .style
            .intersects(RunStyle::IMAGE | RunStyle::HTML | RunStyle::SYNTAX)
        {
            continue;
        }
        let fragment = rope.slice(run.range);
        let mut chars = fragment.chars().filter(|&ch| ch != '\r');
        let start = text.len();
        for ch in chars.by_ref().take(remaining) {
            text.push(if ch == '\n' { ' ' } else { ch });
            remaining -= 1;
        }
        if start < text.len() && !run.style.is_empty() {
            spans.push(ExcerptSpan {
                range: start..text.len(),
                style: run.style,
            });
        }
        if chars.next().is_some() {
            text.push('…');
            break;
        }
        if code_block && !text.trim().is_empty() && fragment.contains('\n') {
            break;
        }
    }
    (!text.trim().is_empty()).then_some(ExcerptBlock {
        kind,
        quoted,
        marker,
        text,
        spans,
    })
}

pub(super) fn normalize_folder(folder: &str) -> String {
    folder
        .split('/')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

pub(super) fn parent_folder(folder: &str) -> String {
    folder
        .rsplit_once('/')
        .map_or_else(String::new, |(parent, _)| parent.to_owned())
}

pub(super) fn rebase_relative_path(path: &str, old: &str, new: &str) -> Option<String> {
    let (old, new) = (normalize_folder(old), normalize_folder(new));
    if old.is_empty() {
        return None;
    }
    if path == old {
        return Some(new);
    }
    let rest = path.strip_prefix(&old)?.strip_prefix('/')?;
    Some(if new.is_empty() {
        rest.to_owned()
    } else {
        format!("{new}/{rest}")
    })
}

pub(super) fn rebase_entry(entry: &mut FolderEntry, old: &str, new: &str) -> bool {
    let Some(rebased) = rebase_relative_path(&entry.path, old, new) else {
        return false;
    };
    if let Some(name) = rebased.rsplit('/').next() {
        entry.name = name.to_owned();
    }
    entry.path = rebased;
    true
}

pub(super) fn folder_entry_from_tree(root: &Path, entry: &TreeEntry) -> FolderEntry {
    let kind = FolderEntryKind::from_tree_entry(entry);
    let metadata = std::fs::symlink_metadata(root.join(entry.path.as_str())).ok();
    let modified = metadata.as_ref().and_then(|m| m.modified().ok());
    let modified_label = modified
        .map(|t| DateTime::<Local>::from(t).format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let size_bytes = metadata
        .as_ref()
        .filter(|m| kind != FolderEntryKind::Directory && m.is_file())
        .map(std::fs::Metadata::len);
    FolderEntry {
        path: entry.path.as_str().to_owned(),
        name: entry.name.clone(),
        kind,
        modified,
        modified_label,
        size_bytes,
        child_count: None,
    }
}

pub(super) fn sort_entries(entries: &mut [FolderEntry], sort: FolderSort) {
    let recent = sort == FolderSort::Recent;
    entries.sort_by_cached_key(|e| {
        (
            e.kind != FolderEntryKind::Directory,
            std::cmp::Reverse(if recent { e.modified } else { None }),
            e.name.to_lowercase(),
            e.name.clone(),
        )
    });
}

pub(super) fn build_excerpt(
    lister: &FileLister,
    rules: &FolderViewRules,
    dialect: DialectFlags,
    path: &WorkspacePath,
    kind: FolderEntryKind,
) -> MarkdownExcerpt {
    match kind {
        FolderEntryKind::Markdown => lister
            .markdown_prefix(path)
            .map(|prefix| extract_markdown_excerpt(&prefix, dialect))
            .unwrap_or_default(),
        FolderEntryKind::Directory => {
            let Ok(children) = lister.folder_for_browser(Some(path), rules) else {
                return MarkdownExcerpt::default();
            };
            // Prefer README.md / index.md as the curated folder overview, then
            // fall back to the first non-empty Markdown note or child folder index.
            let overview = children
                .iter()
                .find(|c| {
                    c.kind == EntryKind::Markdown
                        && matches!(
                            c.name.to_ascii_lowercase().as_str(),
                            "readme.md" | "index.md"
                        )
                })
                .into_iter()
                .chain(
                    children
                        .iter()
                        .filter(|c| c.kind == EntryKind::Markdown)
                        .take(3),
                )
                .filter_map(|c| {
                    let parsed =
                        extract_markdown_excerpt(&lister.markdown_prefix(&c.path).ok()?, dialect);
                    (!parsed.blocks.is_empty()).then_some(parsed)
                })
                .next();
            let mut excerpt = overview.unwrap_or_else(|| MarkdownExcerpt {
                blocks: children
                    .iter()
                    .take(3)
                    .map(|c| {
                        let clean = c
                            .name
                            .strip_suffix(".md")
                            .or_else(|| c.name.strip_suffix(".MD"))
                            .unwrap_or(&c.name);
                        ExcerptBlock {
                            kind: ExcerptBlockKind::Paragraph,
                            quoted: false,
                            marker: None,
                            text: clean.to_owned(),
                            spans: Vec::new(),
                        }
                    })
                    .collect(),
                child_count: None,
            });
            excerpt.child_count = Some(children.len());
            excerpt
        }
        _ => MarkdownExcerpt::default(),
    }
}
