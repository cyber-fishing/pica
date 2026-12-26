//! Reference auditing protects both saved documents and unsaved edits.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use pica_buffer::BufferMetadata;
use pica_markdown::frontmatter::Frontmatter;
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};

use crate::link_scan::{resolve_local_destination, visit_media_references};
use crate::path::WorkspacePath;
use crate::{sandbox, tree};

/// Walks every user Markdown document (disk + unsaved open overlays, ignoring
/// `.gitignore` and dot-file hiding) via the lossless `pica-markdown` CST and
/// returns `(target_workspace_rel_path -> set_of_note_paths, unreadable_notes)`.
pub(crate) fn collect_workspace_media_references(
    root: &Path,
    open_documents: &[(WorkspacePath, String)],
    include_disk: impl Fn(&WorkspacePath) -> bool,
) -> (BTreeMap<String, BTreeSet<String>>, Vec<String>) {
    let mut refs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut unreadable_notes: Vec<String> = Vec::new();
    // An unsaved buffer may add OR remove links. Discarding it must always
    // leave the on-disk document readable, so protect both versions.
    let files = match tree::all_user_markdown_files(root) {
        Ok(files) => files,
        Err(error) => return (refs, vec![error.to_string()]),
    };
    let filtered: Vec<WorkspacePath> = files.into_iter().filter(include_disk).collect();
    let scan_one = |note: &WorkspacePath,
                    local_refs: &mut BTreeMap<String, BTreeSet<String>>,
                    local_unreadable: &mut Vec<String>| {
        let bytes = sandbox::check_real(root, note, Path::new(note.as_str()))
            .ok()
            .filter(|path| {
                std::fs::metadata(path).is_ok_and(|m| m.len() <= crate::MAX_RESOURCE_TEXT_BYTES)
            })
            .and_then(|path| std::fs::read(path).ok());
        if let Some(text) = bytes
            .as_deref()
            .and_then(|data| BufferMetadata::utf8_content(data).ok())
        {
            record_destinations(note, text, local_refs);
        } else {
            local_unreadable.push(note.as_str().to_owned());
        }
    };
    if filtered.len() <= 8 {
        for note in &filtered {
            scan_one(note, &mut refs, &mut unreadable_notes);
        }
    } else {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let workers = std::thread::available_parallelism()
            .map_or(4, std::num::NonZeroUsize::get)
            .clamp(1, 8)
            .min(filtered.len());
        let next_idx = AtomicUsize::new(0);
        let parts = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let next_idx = &next_idx;
                let filtered = &filtered;
                handles.push(scope.spawn(move || {
                    let mut local_refs = BTreeMap::new();
                    let mut local_unreadable = Vec::new();
                    loop {
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        let Some(note) = filtered.get(idx) else {
                            break;
                        };
                        scan_one(note, &mut local_refs, &mut local_unreadable);
                    }
                    (local_refs, local_unreadable)
                }));
            }
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .collect::<Vec<_>>()
        });
        for (local_refs, local_unreadable) in parts {
            for (target, notes) in local_refs {
                refs.entry(target).or_default().extend(notes);
            }
            unreadable_notes.extend(local_unreadable);
        }
        unreadable_notes.sort();
    }
    for (note, text) in open_documents {
        record_destinations(note, text, &mut refs);
    }
    (refs, unreadable_notes)
}

fn record_destinations(
    note: &WorkspacePath,
    text: &str,
    refs: &mut BTreeMap<String, BTreeSet<String>>,
) {
    let markdown = text.contains("](") || text.contains("]:");
    let html = text.contains('<');
    let first = text.trim_start_matches('\u{feff}');
    let frontmatter = first.starts_with("---") || first.starts_with("+++");
    if !markdown && !html && !frontmatter {
        return;
    }
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let mut record = |destination: &str| {
        if let Some(resolved) = resolve_local_destination(note, destination) {
            let notes = refs.entry(resolved.as_str().to_owned()).or_default();
            if !notes.contains(note.as_str()) {
                notes.insert(note.as_str().to_owned());
            }
        }
    };
    if markdown || html {
        visit_media_references(&tree, text, &mut |span| record(&span.decoded));
    }
    if frontmatter {
        for dest in collect_cst_frontmatter_media_destinations(&tree, text) {
            record(&dest);
        }
    }
}

fn collect_cst_frontmatter_media_destinations(tree: &SyntaxTree, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for block in tree.root().child_nodes().take(1) {
        if block.kind() != SyntaxKind::Frontmatter {
            continue;
        }
        let Some(fm) = Frontmatter::read(text, &block) else {
            continue;
        };
        if let Some(map) = fm.metadata() {
            for value in map.values() {
                collect_json_strings(value, &mut out);
            }
        }
        // Fallback line scan in case YAML/TOML is mid-edit or contains unparseable syntax.
        for line in fm.body.lines() {
            let trimmed = line.trim();
            let candidate = trimmed
                .split_once(':')
                .or_else(|| trimmed.split_once('='))
                .map(|(_, rhs)| rhs.trim())
                .or_else(|| trimmed.strip_prefix('-').map(str::trim));
            if let Some(val) = candidate {
                let unquoted = val.trim_matches('"').trim_matches('\'').trim();
                if !unquoted.is_empty() {
                    out.push(unquoted.to_owned());
                }
            }
        }
    }
    out
}

fn collect_json_strings(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::String(s) if !s.trim().is_empty() => out.push(s.trim().to_owned()),
        serde_json::Value::Array(items) => {
            for item in items {
                collect_json_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for val in map.values() {
                collect_json_strings(val, out);
            }
        }
        _ => {}
    }
}
