//! One-level directory snapshots and bounded previews. All I/O lives on workers.
use std::ops::Range;
use std::path::PathBuf;
use std::time::SystemTime;

use pica_buffer::{Rope, TextSource as _};
use pica_editor::{
    Container, Leaf, LeafKind, ListMarker, ProjectionPolicy, RunStyle, ViewportProjection,
    present_block,
};
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};
use pica_workspace::{
    EntryKind, FileLister, FolderViewRules, TreeEntry, WorkspaceError, WorkspacePath,
};

const PREVIEW_LINES: usize = 4;
const PREVIEW_LINE_CHARS: usize = 160;

#[derive(Clone)]
pub(super) struct Source {
    pub root: PathBuf,
    pub files: FileLister,
    pub dialect: DialectFlags,
    pub ignored: bool,
}

pub(super) struct Item {
    pub entry: TreeEntry,
    pub modified: Option<SystemTime>,
    pub date: String,
}

#[derive(Default)]
pub(super) struct Preview {
    pub lines: Vec<PreviewLine>,
    pub count: Option<usize>,
}

#[derive(Default)]
pub(super) struct PreviewLine {
    pub text: String,
    pub styles: Vec<(Range<usize>, RunStyle)>,
    pub heading: bool,
    pub quoted: bool,
    pub marker: Option<ListMarker>,
}

impl Source {
    pub fn entries(
        &self,
        dir: Option<&WorkspacePath>,
        rules: &FolderViewRules,
    ) -> Result<Vec<TreeEntry>, WorkspaceError> {
        self.files.folder_for_browser(dir, rules)
    }

    pub fn items(
        &self,
        dir: Option<&WorkspacePath>,
        rules: &FolderViewRules,
    ) -> Result<Vec<Item>, String> {
        let rows = self.entries(dir, rules).map_err(|e| e.to_string())?;
        Ok(rows
            .into_iter()
            .map(|entry| {
                let modified = std::fs::symlink_metadata(self.root.join(entry.path.as_str()))
                    .ok()
                    .and_then(|metadata| metadata.modified().ok());
                let date = modified
                    .map(|t| {
                        chrono::DateTime::<chrono::Local>::from(t)
                            .format("%Y-%m-%d")
                            .to_string()
                    })
                    .unwrap_or_default();
                Item {
                    entry,
                    modified,
                    date,
                }
            })
            .collect())
    }

    pub fn preview(&self, entry: &TreeEntry, rules: &FolderViewRules) -> Preview {
        if entry.kind != EntryKind::Directory {
            return self.file_preview(entry);
        }
        let Ok(children) = self.entries(Some(&entry.path), rules) else {
            return Preview::default();
        };
        // A directory can show the opening of one note, with bounded reads even
        // when several preceding notes are empty or start with media.
        let mut preview = children
            .iter()
            .filter(|child| child.kind == EntryKind::Markdown)
            .take(3)
            .map(|child| self.file_preview(child))
            .find(|preview| !preview.lines.is_empty())
            .unwrap_or_else(|| Preview {
                lines: children
                    .iter()
                    .take(3)
                    .map(|child| PreviewLine {
                        text: child.name.clone(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            });
        preview.count = Some(children.len());
        preview
    }

    fn file_preview(&self, file: &TreeEntry) -> Preview {
        if file.kind != EntryKind::Markdown {
            return Preview::default();
        }
        let Ok(prefix) = self.files.markdown_prefix(&file.path) else {
            return Preview::default();
        };
        let text = Rope::from(prefix.as_str());
        let tree = SyntaxTree::parse(&text, self.dialect);
        let projection =
            ViewportProjection::new(&text, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
        let lines = (0..tree.top_level_count())
            .filter(|&index| tree.top_level_kind(index) != Some(SyntaxKind::BlankLines))
            .filter_map(|index| present_block(&text, &tree, &projection, index))
            .flat_map(|block| block.leaves)
            .filter_map(|leaf| preview_line(&text, leaf))
            .take(PREVIEW_LINES)
            .collect();
        Preview { lines, count: None }
    }
}

fn preview_line(text: &Rope, leaf: Leaf) -> Option<PreviewLine> {
    let (heading, code_block) = match leaf.kind {
        LeafKind::Heading { .. } => (true, false),
        LeafKind::Paragraph => (false, false),
        LeafKind::CodeBlock { .. } => (false, true),
        _ => return None,
    };
    let mut line = PreviewLine {
        heading,
        quoted: leaf
            .containers
            .iter()
            .any(|container| matches!(container, Container::Quote | Container::Callout { .. })),
        marker: leaf
            .containers
            .iter()
            .rev()
            .find_map(|container| match container {
                Container::ListItem { marker, first } => Some((*marker, *first)),
                _ => None,
            })
            .and_then(|(marker, first)| first.then_some(marker)),
        ..Default::default()
    };
    let mut remaining = PREVIEW_LINE_CHARS;
    for run in leaf.runs {
        if run
            .style
            .intersects(RunStyle::IMAGE | RunStyle::HTML | RunStyle::SYNTAX)
        {
            continue;
        }
        let fragment = text.slice(run.range);
        let mut chars = fragment.chars().filter(|&ch| ch != '\r');
        let start = line.text.len();
        for ch in chars.by_ref().take(remaining) {
            line.text.push(if ch == '\n' { ' ' } else { ch });
            remaining -= 1;
        }
        if start < line.text.len() && !run.style.is_empty() {
            line.styles.push((start..line.text.len(), run.style));
        }
        if chars.next().is_some() {
            line.text.push('…');
            break;
        }
        if code_block && !line.text.trim().is_empty() && fragment.contains('\n') {
            break;
        }
    }
    (!line.text.trim().is_empty()).then_some(line)
}
