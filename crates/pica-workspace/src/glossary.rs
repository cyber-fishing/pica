//! Standalone local glossary vault (`.pica-glossary/`), legacy `.pica-glossary.md`
//! backward compatibility, and optional cross-workspace global vault merging.
//!
//! Each term lives in a clean, human-readable Markdown file under
//! `.pica-glossary/<slug>.md` (or in user-organized subdirectories) with standard
//! YAML Frontmatter (`term`, `aliases`, `summary`, `tags`, `sources`, `mastered`)
//! and optional detailed study notes in the Markdown body.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use pica_markdown::{
    GlossaryEntry, GlossarySource, parse_glossary_term_file, parse_workspace_glossary,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::atomic::write_atomic;
use crate::error::WorkspaceError;

/// Default workspace-local glossary vault directory name.
pub const GLOSSARY_VAULT_DIR: &str = ".pica-glossary";
/// Legacy single-file workspace glossary filename (kept for backward compatibility).
pub const LEGACY_GLOSSARY_FILE: &str = ".pica-glossary.md";
/// Maximum Markdown files scanned per vault directory to stay bounded on hostile trees.
const MAX_VAULT_FILES: usize = 20_000;
/// Maximum size in bytes for one `.pica-glossary/*.md` term note.
const MAX_TERM_FILE_BYTES: u64 = 512 * 1024;
/// Maximum size in bytes for legacy `.pica-glossary.md`.
const MAX_LEGACY_GLOSSARY_BYTES: u64 = 256 * 1024;

/// Returns `true` when a workspace-relative path belongs to `.pica-glossary/` or `.pica-glossary.md`.
#[must_use]
pub fn is_glossary_vault_rel(rel: &str) -> bool {
    let trimmed = rel.trim_start_matches("./");
    trimmed == LEGACY_GLOSSARY_FILE
        || trimmed == GLOSSARY_VAULT_DIR
        || trimmed.starts_with(".pica-glossary/")
}

/// Which vault a [`GlossaryRecord`] was loaded from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlossaryScope {
    /// Loaded from the active workspace (`.pica-glossary/` or `.pica-glossary.md`).
    Workspace,
    /// Loaded from the configured global glossary vault directory.
    Global,
}

impl From<GlossaryScope> for GlossarySource {
    fn from(scope: GlossaryScope) -> Self {
        match scope {
            GlossaryScope::Workspace => Self::Workspace,
            GlossaryScope::Global => Self::Global,
        }
    }
}

/// Sort order for [`GlossaryVault::list`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GlossarySort {
    /// Case-insensitive alphabetical order by canonical `term`.
    #[default]
    Alphabetical,
    /// Most recently modified/added term files first, breaking ties alphabetically.
    Recent,
}

/// Filter options for [`GlossaryVault::list`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlossaryFilter {
    /// Keep only terms carrying this tag (case-insensitive).
    pub tag: Option<String>,
    /// Keep only mastered (`Some(true)`) or unmastered (`Some(false)`) terms.
    pub mastered: Option<bool>,
    /// Ordering of returned items.
    pub sort: GlossarySort,
    /// Optional maximum number of items to return.
    pub limit: Option<usize>,
}

/// One complete glossary term record stored in a local or global vault.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlossaryRecord {
    /// Canonical term name.
    pub term: String,
    /// Alternative names, abbreviations, or translations (e.g. `["KV Cache", "键值缓存"]`).
    pub aliases: Vec<String>,
    /// Concise one-sentence summary definition.
    pub summary: String,
    /// Category tags.
    pub tags: Vec<String>,
    /// Workspace-relative source note paths where this term appeared.
    pub sources: Vec<String>,
    /// Whether the user has marked this term as mastered.
    pub mastered: bool,
    /// Detailed Markdown study notes and example sentences.
    pub body: String,
    /// Whether this record came from the workspace vault or the global vault.
    pub scope: GlossaryScope,
    /// Concrete file path on disk (`.pica-glossary/<slug>.md`, global vault file, or `.pica-glossary.md`).
    pub file_path: PathBuf,
    /// Workspace-relative path when the file resides inside the workspace root.
    pub relative_path: Option<String>,
    /// Last modification timestamp in Unix seconds (used for "recent" sorting).
    pub modified_unix_secs: u64,
}

impl GlossaryRecord {
    /// Converts this vault record into a [`GlossaryEntry`] for CST matching and rendering.
    #[must_use]
    pub fn to_entry(&self) -> GlossaryEntry {
        let vault_path = if self
            .file_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == LEGACY_GLOSSARY_FILE)
        {
            None
        } else {
            Some(
                self.relative_path
                    .clone()
                    .unwrap_or_else(|| self.file_path.to_string_lossy().into_owned()),
            )
        };
        GlossaryEntry {
            term: self.term.clone(),
            aliases: self.aliases.clone(),
            definition: self.summary.clone(),
            tags: self.tags.clone(),
            sources: self.sources.clone(),
            mastered: self.mastered,
            body: self.body.clone(),
            source: self.scope.into(),
            def_range: None,
            vault_path,
        }
    }
}

/// Input payload for creating or updating a term in `.pica-glossary/`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlossaryUpsert {
    /// Canonical term name.
    pub term: String,
    /// Concise one-sentence definition.
    pub summary: String,
    /// Aliases/abbreviations to attach (merged with existing aliases on update).
    pub aliases: Vec<String>,
    /// Tags to attach (merged with existing tags on update).
    pub tags: Vec<String>,
    /// Workspace-relative source note paths to attach (merged with existing sources).
    pub sources: Vec<String>,
    /// Optional explicit mastered flag (`None` keeps existing value or defaults to `false`).
    pub mastered: Option<bool>,
    /// Optional detailed Markdown body (`None` keeps existing body on update).
    pub body: Option<String>,
    /// When `true`, renders the file and computes the target path without writing to disk.
    pub dry_run: bool,
}

/// Result returned by [`GlossaryVault::upsert_term`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GlossaryWriteResult {
    /// Final term record after create/merge.
    pub record: GlossaryRecord,
    /// `true` when a brand-new `.md` term file was (or would be) created.
    pub created: bool,
    /// Whether this call was a dry-run preview.
    pub dry_run: bool,
    /// Full Markdown content written (or planned) for the term file.
    pub rendered_markdown: String,
}

/// Loaded view over a workspace glossary vault (`.pica-glossary/` + `.pica-glossary.md`)
/// merged with an optional cross-workspace global glossary directory.
#[derive(Clone, Debug, Default)]
pub struct GlossaryVault {
    workspace_root: PathBuf,
    global_dir: Option<PathBuf>,
    records: Vec<GlossaryRecord>,
}

impl GlossaryVault {
    /// Loads workspace `.pica-glossary/`, legacy `.pica-glossary.md`, and optional
    /// global vault directory into one unified vault.
    ///
    /// Precedence on canonical term collision (case-insensitive):
    /// 1. Workspace `.pica-glossary/**/*.md`
    /// 2. Legacy workspace `.pica-glossary.md`
    /// 3. Global glossary directory `**/*.md`
    #[must_use]
    pub fn load(workspace_root: &Path, global_dir: Option<&Path>) -> Self {
        let mut records = Vec::new();
        let mut seen_terms: HashSet<String> = HashSet::new();

        let ws_vault_dir = workspace_root.join(GLOSSARY_VAULT_DIR);
        if ws_vault_dir.is_dir() {
            load_vault_directory(
                &ws_vault_dir,
                Some(workspace_root),
                GlossaryScope::Workspace,
                &mut seen_terms,
                &mut records,
            );
        }

        // Backward compatibility with legacy single-file `.pica-glossary.md`.
        let legacy_path = workspace_root.join(LEGACY_GLOSSARY_FILE);
        if let Ok(meta) = std::fs::metadata(&legacy_path)
            && meta.is_file()
            && meta.len() <= MAX_LEGACY_GLOSSARY_BYTES
            && let Ok(raw) = std::fs::read_to_string(&legacy_path)
        {
            let mtime = file_mtime_secs(&meta);
            for entry in parse_workspace_glossary(&raw) {
                if seen_terms.insert(entry.term.to_lowercase()) {
                    records.push(GlossaryRecord {
                        term: entry.term,
                        aliases: Vec::new(),
                        summary: entry.definition,
                        tags: Vec::new(),
                        sources: Vec::new(),
                        mastered: false,
                        body: String::new(),
                        scope: GlossaryScope::Workspace,
                        file_path: legacy_path.clone(),
                        relative_path: Some(LEGACY_GLOSSARY_FILE.to_owned()),
                        modified_unix_secs: mtime,
                    });
                }
            }
        }

        // Optional cross-workspace global glossary vault.
        let global_path = global_dir
            .filter(|dir| dir.is_dir())
            .filter(|dir| !same_dir(dir, &ws_vault_dir))
            .map(Path::to_path_buf);
        if let Some(ref gdir) = global_path {
            load_vault_directory(
                gdir,
                None,
                GlossaryScope::Global,
                &mut seen_terms,
                &mut records,
            );
        }

        records.sort_by(|a, b| {
            a.term
                .to_lowercase()
                .cmp(&b.term.to_lowercase())
                .then_with(|| a.term.cmp(&b.term))
        });

        Self {
            workspace_root: workspace_root.to_path_buf(),
            global_dir: global_path,
            records,
        }
    }

    /// Workspace root this vault was loaded for.
    #[must_use]
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Global glossary vault directory if configured and present.
    #[must_use]
    pub fn global_dir(&self) -> Option<&Path> {
        self.global_dir.as_deref()
    }

    /// All loaded glossary records in alphabetical order.
    #[must_use]
    pub fn records(&self) -> &[GlossaryRecord] {
        &self.records
    }

    /// Converts all vault records into [`GlossaryEntry`] values for [`pica_markdown::GlossaryIndex`].
    #[must_use]
    pub fn to_entries(&self) -> Vec<GlossaryEntry> {
        self.records.iter().map(GlossaryRecord::to_entry).collect()
    }

    /// Sorted unique tag names across all loaded glossary entries.
    #[must_use]
    pub fn all_tags(&self) -> Vec<String> {
        let mut set = BTreeSet::new();
        for rec in &self.records {
            for tag in &rec.tags {
                let t = tag.trim();
                if !t.is_empty() {
                    set.insert(t.to_owned());
                }
            }
        }
        set.into_iter().collect()
    }

    /// Looks up a record by canonical term or alias (exact match first, then case-insensitive).
    #[must_use]
    pub fn lookup(&self, query: &str) -> Option<&GlossaryRecord> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        if let Some(rec) = self.records.iter().find(|r| r.term == q) {
            return Some(rec);
        }
        if let Some(rec) = self
            .records
            .iter()
            .find(|r| r.aliases.iter().any(|a| a == q))
        {
            return Some(rec);
        }
        let q_lower = q.to_lowercase();
        if let Some(rec) = self
            .records
            .iter()
            .find(|r| r.term.to_lowercase() == q_lower)
        {
            return Some(rec);
        }
        self.records
            .iter()
            .find(|r| r.aliases.iter().any(|a| a.to_lowercase() == q_lower))
    }

    /// Lists records matching `filter`.
    #[must_use]
    pub fn list(&self, filter: &GlossaryFilter) -> Vec<&GlossaryRecord> {
        let tag_lower = filter
            .tag
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_lowercase);

        let mut items: Vec<&GlossaryRecord> = self
            .records
            .iter()
            .filter(|rec| {
                if let Some(want_mastered) = filter.mastered
                    && rec.mastered != want_mastered
                {
                    return false;
                }
                if let Some(ref want_tag) = tag_lower
                    && !rec.tags.iter().any(|t| t.to_lowercase() == *want_tag)
                {
                    return false;
                }
                true
            })
            .collect();

        match filter.sort {
            GlossarySort::Alphabetical => {
                items.sort_by(|a, b| {
                    a.term
                        .to_lowercase()
                        .cmp(&b.term.to_lowercase())
                        .then_with(|| a.term.cmp(&b.term))
                });
            }
            GlossarySort::Recent => {
                items.sort_by(|a, b| {
                    b.modified_unix_secs
                        .cmp(&a.modified_unix_secs)
                        .then_with(|| a.term.to_lowercase().cmp(&b.term.to_lowercase()))
                });
            }
        }

        if let Some(limit) = filter.limit {
            items.truncate(limit);
        }
        items
    }

    /// Searches across canonical term, aliases, tags, summary, and personal body notes.
    #[must_use]
    pub fn search(&self, query: &str, limit: Option<usize>) -> Vec<&GlossaryRecord> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            let mut all: Vec<&GlossaryRecord> = self.records.iter().collect();
            if let Some(limit) = limit {
                all.truncate(limit);
            }
            return all;
        }

        let mut scored: Vec<(u8, &GlossaryRecord)> = self
            .records
            .iter()
            .filter_map(|rec| {
                let term_lower = rec.term.to_lowercase();
                let rank = if term_lower == q {
                    0
                } else if rec.aliases.iter().any(|a| a.to_lowercase() == q) {
                    1
                } else if term_lower.starts_with(&q) {
                    2
                } else if term_lower.contains(&q) {
                    3
                } else if rec.aliases.iter().any(|a| a.to_lowercase().contains(&q)) {
                    4
                } else if rec.tags.iter().any(|t| t.to_lowercase().contains(&q)) {
                    5
                } else if rec.summary.to_lowercase().contains(&q) {
                    6
                } else if rec.body.to_lowercase().contains(&q) {
                    7
                } else {
                    return None;
                };
                Some((rank, rec))
            })
            .collect();

        scored.sort_by(|(ra, a), (rb, b)| {
            ra.cmp(rb)
                .then_with(|| a.term.to_lowercase().cmp(&b.term.to_lowercase()))
        });
        if let Some(limit) = limit {
            scored.truncate(limit);
        }
        scored.into_iter().map(|(_, r)| r).collect()
    }

    /// Creates or updates a standalone Markdown term file inside `<workspace_root>/.pica-glossary/`.
    ///
    /// When a term with the same canonical name (case-insensitive) already exists inside
    /// `.pica-glossary/`, its `aliases`, `tags`, and `sources` are merged and its existing
    /// personal `body` notes are preserved unless `input.body` is explicitly provided.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError`] on empty term/summary or filesystem I/O failure.
    pub fn upsert_term(
        workspace_root: &Path,
        input: &GlossaryUpsert,
    ) -> Result<GlossaryWriteResult, WorkspaceError> {
        let term = input.term.trim();
        let summary = input.summary.trim();
        if term.is_empty() {
            return Err(WorkspaceError::InvalidPath {
                path: workspace_root.join(GLOSSARY_VAULT_DIR),
                reason: "glossary term name must not be empty",
            });
        }
        if summary.is_empty() {
            return Err(WorkspaceError::InvalidPath {
                path: workspace_root.join(GLOSSARY_VAULT_DIR),
                reason: "glossary summary must not be empty",
            });
        }

        let vault_dir = workspace_root.join(GLOSSARY_VAULT_DIR);
        let existing_vault = Self::load(workspace_root, None);
        let existing = existing_vault
            .records
            .iter()
            .find(|r| {
                r.scope == GlossaryScope::Workspace
                    && r.term.eq_ignore_ascii_case(term)
                    && r.file_path.starts_with(&vault_dir)
            })
            .cloned();

        let (file_path, relative_path, created) = if let Some(ref rec) = existing {
            (rec.file_path.clone(), rec.relative_path.clone(), false)
        } else {
            let slug = choose_unique_slug(&vault_dir, term);
            let rel = format!("{GLOSSARY_VAULT_DIR}/{slug}.md");
            (vault_dir.join(format!("{slug}.md")), Some(rel), true)
        };

        let mut aliases = existing
            .as_ref()
            .map(|r| r.aliases.clone())
            .unwrap_or_default();
        merge_unique(&mut aliases, &input.aliases);

        let mut tags = existing
            .as_ref()
            .map(|r| r.tags.clone())
            .unwrap_or_default();
        merge_unique(&mut tags, &input.tags);

        let mut sources = existing
            .as_ref()
            .map(|r| r.sources.clone())
            .unwrap_or_default();
        merge_unique(&mut sources, &input.sources);

        let mastered = input
            .mastered
            .unwrap_or_else(|| existing.as_ref().is_some_and(|r| r.mastered));
        let body = match &input.body {
            Some(explicit) => explicit.trim().to_owned(),
            None => existing
                .as_ref()
                .map(|r| r.body.clone())
                .unwrap_or_default(),
        };

        let mut record = GlossaryRecord {
            term: term.to_owned(),
            aliases,
            summary: summary.to_owned(),
            tags,
            sources,
            mastered,
            body,
            scope: GlossaryScope::Workspace,
            file_path: file_path.clone(),
            relative_path,
            modified_unix_secs: now_unix_secs(),
        };
        let rendered_markdown = render_term_markdown(&record);

        if !input.dry_run {
            std::fs::create_dir_all(&vault_dir)
                .map_err(|err| WorkspaceError::from_io(&vault_dir, err))?;
            write_atomic(&file_path, rendered_markdown.as_bytes())?;
            if let Ok(meta) = std::fs::metadata(&file_path) {
                record.modified_unix_secs = file_mtime_secs(&meta);
            }
        }

        Ok(GlossaryWriteResult {
            record,
            created,
            dry_run: input.dry_run,
            rendered_markdown,
        })
    }

    /// Toggles or sets `mastered` on an existing standalone vault `.md` file atomically.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError`] if the file cannot be read, parsed, or written.
    pub fn set_mastered(
        file_path: &Path,
        workspace_root: Option<&Path>,
        mastered: bool,
    ) -> Result<GlossaryRecord, WorkspaceError> {
        let raw = std::fs::read_to_string(file_path)
            .map_err(|err| WorkspaceError::from_io(file_path, err))?;
        let fallback_term = file_path.file_stem().and_then(|s| s.to_str());
        let parsed = parse_glossary_term_file(&raw, fallback_term).ok_or_else(|| {
            WorkspaceError::InvalidPath {
                path: file_path.to_path_buf(),
                reason: "file is not a valid glossary term note",
            }
        })?;
        let rel = workspace_root.and_then(|root| rel_posix_path(root, file_path));
        let scope = if rel.is_some() {
            GlossaryScope::Workspace
        } else {
            GlossaryScope::Global
        };
        let mut record = GlossaryRecord {
            term: parsed.term,
            aliases: parsed.aliases,
            summary: parsed.summary,
            tags: parsed.tags,
            sources: parsed.sources,
            mastered,
            body: parsed.body,
            scope,
            file_path: file_path.to_path_buf(),
            relative_path: rel,
            modified_unix_secs: now_unix_secs(),
        };
        let rendered = render_term_markdown(&record);
        write_atomic(file_path, rendered.as_bytes())?;
        if let Ok(meta) = std::fs::metadata(file_path) {
            record.modified_unix_secs = file_mtime_secs(&meta);
        }
        Ok(record)
    }
}

/// Renders one [`GlossaryRecord`] into a clean, human-readable Markdown file with
/// standard YAML frontmatter.
#[must_use]
pub fn render_term_markdown(record: &GlossaryRecord) -> String {
    let mut out = String::from("---\n");
    out.push_str(&format!("term: {}\n", yaml_scalar(&record.term)));
    if record.aliases.is_empty() {
        out.push_str("aliases: []\n");
    } else {
        out.push_str("aliases:\n");
        for alias in &record.aliases {
            out.push_str(&format!("  - {}\n", yaml_scalar(alias)));
        }
    }
    out.push_str(&format!("summary: {}\n", yaml_scalar(&record.summary)));
    if record.tags.is_empty() {
        out.push_str("tags: []\n");
    } else {
        out.push_str("tags:\n");
        for tag in &record.tags {
            out.push_str(&format!("  - {}\n", yaml_scalar(tag)));
        }
    }
    if record.sources.is_empty() {
        out.push_str("sources: []\n");
    } else {
        out.push_str("sources:\n");
        for src in &record.sources {
            out.push_str(&format!("  - {}\n", yaml_scalar(src)));
        }
    }
    out.push_str(&format!("mastered: {}\n", record.mastered));
    out.push_str("---\n");
    if !record.body.trim().is_empty() {
        out.push('\n');
        out.push_str(record.body.trim_end());
        out.push('\n');
    }
    out
}

/// Converts a term name (English, Chinese, or mixed) into a clean, filesystem-safe slug.
#[must_use]
pub fn term_slug(term: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in term.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !ch.is_ascii() && ch.is_alphanumeric() {
            slug.push(ch);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 96 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-').to_owned();
    if trimmed.is_empty() || matches!(trimmed.as_str(), "." | "..") {
        let digest = Sha256::digest(term.as_bytes());
        let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
        format!("term-{hex}")
    } else {
        trimmed
    }
}

fn choose_unique_slug(vault_dir: &Path, term: &str) -> String {
    let base = term_slug(term);
    if !vault_dir.join(format!("{base}.md")).exists() {
        return base;
    }
    for n in 2..=999_u32 {
        let candidate = format!("{base}-{n}");
        if !vault_dir.join(format!("{candidate}.md")).exists() {
            return candidate;
        }
    }
    let digest = Sha256::digest(term.as_bytes());
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("{base}-{hex}")
}

fn yaml_scalar(value: &str) -> String {
    let needs_quote = value.is_empty()
        || value.starts_with([
            ' ', '\t', '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'',
            '"', '%', '@', '`',
        ])
        || value.ends_with([' ', '\t', ':'])
        || value.contains(": ")
        || value.contains(" #")
        || value.contains(['\n', '\r', '\t', '"', '\''])
        || matches!(
            value.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "~"
        );
    if !needs_quote {
        return value.to_owned();
    }
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    format!("\"{escaped}\"")
}

fn merge_unique(target: &mut Vec<String>, additions: &[String]) {
    let mut seen: HashSet<String> = target.iter().map(|s| s.to_lowercase()).collect();
    for item in additions {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_lowercase()) {
            target.push(trimmed.to_owned());
        }
    }
}

fn load_vault_directory(
    dir: &Path,
    workspace_root: Option<&Path>,
    scope: GlossaryScope,
    seen_terms: &mut HashSet<String>,
    out: &mut Vec<GlossaryRecord>,
) {
    let mut files = Vec::new();
    collect_md_files(dir, &mut files);
    files.sort();

    for file_path in files {
        let Ok(meta) = std::fs::metadata(&file_path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_TERM_FILE_BYTES {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&file_path) else {
            continue;
        };
        let fallback_term = file_path.file_stem().and_then(|s| s.to_str());
        let Some(parsed) = parse_glossary_term_file(&raw, fallback_term) else {
            continue;
        };
        if !seen_terms.insert(parsed.term.to_lowercase()) {
            continue;
        }
        let relative_path = workspace_root.and_then(|root| rel_posix_path(root, &file_path));
        out.push(GlossaryRecord {
            term: parsed.term,
            aliases: parsed.aliases,
            summary: parsed.summary,
            tags: parsed.tags,
            sources: parsed.sources,
            mastered: parsed.mastered,
            body: parsed.body,
            scope,
            file_path,
            relative_path,
            modified_unix_secs: file_mtime_secs(&meta),
        });
    }
}

fn collect_md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        if out.len() >= MAX_VAULT_FILES {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            if out.len() >= MAX_VAULT_FILES {
                break;
            }
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') {
                continue;
            }
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
            {
                out.push(path);
            }
        }
    }
}

fn rel_posix_path(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

fn file_mtime_secs(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_loads_subdirectories_legacy_file_and_global_with_precedence() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path().join("workspace");
        let global = tmp.path().join("global-glossary");
        std::fs::create_dir_all(ws.join(".pica-glossary/llm")).expect("ws vault");
        std::fs::create_dir_all(&global).expect("global vault");

        std::fs::write(
            ws.join(".pica-glossary/llm/kv-cache.md"),
            "---\nterm: KV Cache\naliases:\n  - 键值缓存\nsummary: Workspace KV Cache definition.\ntags:\n  - llm\nsources:\n  - daily/2026-04-01.md\nmastered: false\n---\n\nPersonal workspace note.\n",
        )
        .expect("write ws kv");

        std::fs::write(
            ws.join(".pica-glossary.md"),
            "*[KV Cache]: Legacy should lose to vault dir\n*[CST]: Legacy CST definition\n",
        )
        .expect("write legacy");

        std::fs::write(
            global.join("kv-cache.md"),
            "---\nterm: KV Cache\nsummary: Global should lose to workspace\n---\n",
        )
        .expect("write global kv");
        std::fs::write(
            global.join("rlhf.md"),
            "---\nterm: RLHF\naliases:\n  - 基于人类反馈的强化学习\nsummary: Reinforcement Learning from Human Feedback.\ntags:\n  - alignment\nmastered: true\n---\n",
        )
        .expect("write global rlhf");

        let vault = GlossaryVault::load(&ws, Some(&global));
        assert_eq!(vault.records().len(), 3);

        let kv = vault.lookup("键值缓存").expect("lookup by alias");
        assert_eq!(kv.term, "KV Cache");
        assert_eq!(kv.summary, "Workspace KV Cache definition.");
        assert_eq!(kv.scope, GlossaryScope::Workspace);
        assert_eq!(
            kv.relative_path.as_deref(),
            Some(".pica-glossary/llm/kv-cache.md")
        );

        let cst = vault.lookup("CST").expect("legacy CST");
        assert_eq!(cst.summary, "Legacy CST definition");
        assert_eq!(cst.scope, GlossaryScope::Workspace);

        let rlhf = vault.lookup("rlhf").expect("global RLHF");
        assert_eq!(rlhf.scope, GlossaryScope::Global);
        assert!(rlhf.mastered);

        let unmastered = vault.list(&GlossaryFilter {
            mastered: Some(false),
            ..GlossaryFilter::default()
        });
        assert_eq!(unmastered.len(), 2);

        let llm_tagged = vault.list(&GlossaryFilter {
            tag: Some("LLM".to_owned()),
            ..GlossaryFilter::default()
        });
        assert_eq!(llm_tagged.len(), 1);
        assert_eq!(llm_tagged[0].term, "KV Cache");
    }

    #[test]
    fn upsert_creates_merges_and_toggles_mastered_atomically() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path();

        // Dry run creates nothing on disk.
        let preview = GlossaryVault::upsert_term(
            ws,
            &GlossaryUpsert {
                term: "Speculative Decoding".to_owned(),
                summary: "Use a small draft model to accelerate autoregressive decoding."
                    .to_owned(),
                aliases: vec!["投机解码".to_owned()],
                tags: vec!["inference".to_owned()],
                sources: vec!["reports/2026-04-02.md".to_owned()],
                mastered: None,
                body: Some("Draft + verify in parallel.".to_owned()),
                dry_run: true,
            },
        )
        .expect("dry run");
        assert!(preview.dry_run);
        assert!(preview.created);
        assert!(!ws.join(".pica-glossary").exists());

        // Real write creates `.pica-glossary/speculative-decoding.md`.
        let created = GlossaryVault::upsert_term(
            ws,
            &GlossaryUpsert {
                term: "Speculative Decoding".to_owned(),
                summary: "Use a small draft model to accelerate autoregressive decoding."
                    .to_owned(),
                aliases: vec!["投机解码".to_owned()],
                tags: vec!["inference".to_owned()],
                sources: vec!["reports/2026-04-02.md".to_owned()],
                mastered: None,
                body: Some("Draft + verify in parallel.".to_owned()),
                dry_run: false,
            },
        )
        .expect("create");
        assert!(created.created);
        assert!(created.record.file_path.is_file());

        // Upsert again merges sources/tags and preserves personal body notes.
        let updated = GlossaryVault::upsert_term(
            ws,
            &GlossaryUpsert {
                term: "Speculative Decoding".to_owned(),
                summary: "Accelerate LLM decoding via draft-and-verify.".to_owned(),
                aliases: vec!["SD".to_owned()],
                tags: vec!["llm".to_owned()],
                sources: vec!["reports/2026-04-03.md".to_owned()],
                mastered: None,
                body: None,
                dry_run: false,
            },
        )
        .expect("update");
        assert!(!updated.created);
        assert_eq!(updated.record.aliases, vec!["投机解码", "SD"]);
        assert_eq!(updated.record.tags, vec!["inference", "llm"]);
        assert_eq!(
            updated.record.sources,
            vec!["reports/2026-04-02.md", "reports/2026-04-03.md"]
        );
        assert_eq!(updated.record.body, "Draft + verify in parallel.");

        // Mark mastered persists cleanly.
        let mastered =
            GlossaryVault::set_mastered(&updated.record.file_path, Some(ws), true).expect("master");
        assert!(mastered.mastered);
        let reloaded = GlossaryVault::load(ws, None);
        assert!(reloaded.lookup("投机解码").expect("reloaded").mastered);
    }
}
