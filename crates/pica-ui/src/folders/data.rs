//! One-level directory snapshots and bounded previews. All I/O lives on workers.
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use pica_buffer::Rope;
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree, cst::collect_text};
use pica_workspace::{
    EntryKind, FileLister, FolderViewRules, TreeEntry, WorkspaceError, WorkspacePath,
};

use crate::media::{MediaImage, MediaKey, embedded_keys, load_preview_image};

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
    pub title: String,
    pub excerpt: String,
    pub count: Option<usize>,
    pub image: Option<Arc<MediaImage>>,
}

impl Source {
    pub fn entries(
        &self,
        dir: Option<&WorkspacePath>,
        rules: &FolderViewRules,
    ) -> Result<Vec<TreeEntry>, WorkspaceError> {
        let mut entries = self.files.folder(dir, self.ignored)?;
        entries.retain(|entry| rules.admits(&entry.path, entry.kind == EntryKind::Directory));
        Ok(entries)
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
        let mut cover = None;
        // Prefer a recognisable illustration, but never parse a whole folder to find one.
        for child in children
            .iter()
            .filter(|c| {
                c.kind == EntryKind::Markdown || image::ImageFormat::from_path(&c.name).is_ok()
            })
            .take(3)
        {
            let candidate = self.file_preview(child);
            if candidate.image.is_some() {
                cover = Some(candidate);
                break;
            }
            if cover.is_none() {
                cover = Some(candidate);
            }
        }
        let mut preview = cover.unwrap_or_else(|| Preview {
            title: children.first().map(|c| c.name.clone()).unwrap_or_default(),
            excerpt: children
                .iter()
                .skip(1)
                .take(2)
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>()
                .join(" · "),
            ..Default::default()
        });
        preview.count = Some(children.len());
        preview
    }

    fn file_preview(&self, file: &TreeEntry) -> Preview {
        let mut preview = Preview {
            title: file.name.clone(),
            ..Default::default()
        };
        let key = match file.kind {
            EntryKind::Markdown => {
                let Ok(text) = self.files.markdown_prefix(&file.path) else {
                    return preview;
                };
                let rope = Rope::from(text.as_str());
                let syntax = SyntaxTree::parse(&rope, self.dialect);
                for block in syntax.root().child_nodes() {
                    if block.kind() == SyntaxKind::Heading && preview.title == file.name {
                        let title = collect_text(&rope, &block, |k| k == SyntaxKind::HeadingMarker);
                        let title = title.trim();
                        if !title.is_empty() {
                            preview.title = title.chars().take(96).collect();
                        }
                    }
                    if block.kind() == SyntaxKind::Paragraph && preview.excerpt.is_empty() {
                        let text = collect_text(&rope, &block, |_| false);
                        preview.excerpt = text
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                            .chars()
                            .take(150)
                            .collect();
                    }
                }
                embedded_keys(&self.root, file.path.as_str(), &rope, &syntax)
                    .into_iter()
                    .min_by(|a, b| a.path().cmp(b.path()))
            }
            EntryKind::Other if image::ImageFormat::from_path(&file.name).is_ok() => Some(
                MediaKey::new(&self.root, self.root.join(file.path.as_str())),
            ),
            _ => None,
        };
        if let Some(key) = key
            && key.path().is_file()
        {
            preview.image = load_preview_image(&key, (280, 120)).ok().map(Arc::new);
        }
        preview
    }
}
