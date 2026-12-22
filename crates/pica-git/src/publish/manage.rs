//! Inspecting and selectively deleting Pica-published static sites on a remote
//! publish branch (`gh-pages`, etc.) through the private publish clone.
//!
//! Only files recorded in `.pica-published` (plus `.pica-published` itself and
//! `site.json` when deleting an entire site) are ever deleted; non-Pica files
//! such as `CNAME` or `README.md` are never touched.

use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Read as _};
use std::path::Path;

use crate::auth::HttpsAuth;
use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::redact::redact_credentials;
use crate::run::Kind;

use super::{PublishPlan, Publisher, message_for, parse_changes, root, tree, validate};

/// Summary metadata file written by Pica at the root of an exported site.
const SITE_FILE: &str = "site.json";
/// Maximum size of `site.json` inspected when listing remote published sites.
const SITE_FILE_MAX: u64 = 64 * 1024;

/// A Pica-published static site discovered on a remote publish branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemotePublishedSite {
    /// Top-level folder holding the site (`None` for a root-level site,
    /// `Some(name)` for `<name>/` under a multi-site docs repository).
    pub folder: Option<String>,
    /// Site title extracted from `site.json`, when present and valid.
    pub title: Option<String>,
    /// Page count extracted from `site.json`, when present and valid.
    pub pages_count: Option<usize>,
    /// Sorted relative paths recorded in `.pica-published`.
    pub files: Vec<String>,
    /// Whether a readable regular `site.json` exists for this site.
    pub has_site_json: bool,
}

impl Publisher {
    /// Fetches `branch` from `url` into the private publish clone (never
    /// touching the workspace repository) and lists every Pica-published site
    /// found at the branch root or inside top-level directories.
    ///
    /// Returns `Ok(vec![])` when the remote branch does not exist yet.
    ///
    /// # Errors
    ///
    /// [`GitError::CredentialsInUrl`] and [`GitError::InvalidPublishTarget`]
    /// for an invalid destination, [`GitError::AuthenticationNeeded`],
    /// [`GitError::Busy`], and any other [`GitError`] from running git.
    pub fn list_published_sites(
        &self,
        cache: &Path,
        url: &str,
        branch: &str,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<Vec<RemotePublishedSite>, GitError> {
        validate::remote_url(url)?;
        validate::branch(branch)?;
        let repo = self.clone_repo_for(cache, url, branch, cancel)?;
        let _writer = repo.begin_write()?;
        let Some(base) = self.fetch_branch(&repo, url, branch, cancel, auth)? else {
            return Ok(Vec::new());
        };
        self.reset(&repo, Some(&base), cancel)?;

        let mut sites = Vec::new();
        if let Some(root_site) = inspect_site_dir(&repo.root, None)? {
            sites.push(root_site);
        }

        for entry in fs::read_dir(&repo.root)? {
            tree::check_cancelled(cancel)?;
            let entry = entry?;
            let Ok(folder) = entry.file_name().into_string() else {
                continue;
            };
            if folder.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
                continue;
            }
            if let Some(site) = inspect_site_dir(&path, Some(folder))? {
                sites.push(site);
            }
        }

        sites.sort_by(|a, b| a.folder.cmp(&b.folder));
        Ok(sites)
    }

    /// Fetches `branch` from `url` into the private publish clone and stages a
    /// deletion of either the whole published site (`paths.is_none()`) or a
    /// specific subset of Pica-owned paths (`paths.is_some()`).
    ///
    /// Only files listed in `.pica-published` are removed (plus `.pica-published`
    /// itself and `site.json` when `paths.is_none()`). Non-Pica files such as
    /// `CNAME` or `README.md` are never deleted.
    ///
    /// The returned [`PublishPlan`] can be inspected with
    /// [`Publisher::sites_in_plan`], updated with [`Publisher::add_root_files`],
    /// and pushed with [`Publisher::push`].
    ///
    /// # Errors
    ///
    /// [`GitError::CredentialsInUrl`], [`GitError::InvalidPublishTarget`],
    /// [`GitError::UnsafePublishPath`] for invalid target paths or symlink
    /// traversal, [`GitError::PushTransportUnsupported`] in `send-pack` mode
    /// for an unreachable remote, [`GitError::Busy`], and any git errors.
    #[allow(clippy::too_many_arguments)]
    pub fn plan_delete_published(
        &self,
        cache: &Path,
        url: &str,
        branch: &str,
        subdir: Option<&str>,
        paths: Option<&[String]>,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<PublishPlan, GitError> {
        validate::remote_url(url)?;
        validate::branch(branch)?;
        let subdir = subdir.map(validate::subdir).transpose()?;
        if let Some(targets) = paths {
            for target in targets {
                if !tree::is_plain(target) || target == tree::MANIFEST || target == root::MANIFEST {
                    return Err(GitError::UnsafePublishPath(target.clone()));
                }
            }
        }

        let repo = self.clone_repo_for(cache, url, branch, cancel)?;
        let address = self.push_address(&repo, url, cancel)?;
        let _writer = repo.begin_write()?;
        let base = self.fetch_branch(&repo, url, branch, cancel, auth)?;
        self.reset(&repo, base.as_deref(), cancel)?;

        if base.is_some() {
            let target_root = match &subdir {
                Some(dir) => tree::contained(&repo.root, dir)?,
                None => repo.root.clone(),
            };
            if fs::symlink_metadata(&target_root).is_ok_and(|meta| meta.is_dir()) {
                let prune_stop = if subdir.is_some() {
                    &repo.root
                } else {
                    &target_root
                };
                apply_delete(&target_root, prune_stop, paths, cancel)?;
            }
        }

        self.git(
            &repo,
            Kind::Write,
            "add",
            ["add", "--all", "--force", "--", "."],
            cancel,
        )?;
        let diff = self.git(
            &repo,
            Kind::Read,
            "diff",
            [
                "diff",
                "--cached",
                "--name-status",
                "--no-renames",
                "--no-ext-diff",
                "-z",
            ],
            cancel,
        )?;
        let changes = parse_changes(&diff.stdout, subdir.as_deref())?;
        let tree_id = self
            .git(&repo, Kind::Read, "write-tree", ["write-tree"], cancel)?
            .text()
            .trim()
            .to_owned();
        let message = message_for(&tree_id, &changes);
        Ok(PublishPlan {
            remote: redact_credentials(url),
            branch: branch.to_owned(),
            subdir,
            base,
            added: changes.added,
            modified: changes.modified,
            removed: changes.removed,
            replaces_history: false,
            message,
            tree: tree_id,
            url: url.to_owned(),
            address,
            clone: repo.root,
        })
    }
}

/// Inspects a single directory (either the branch root or a top-level folder)
/// for `.pica-published` and/or `site.json`.
fn inspect_site_dir(
    dir: &Path,
    folder: Option<String>,
) -> Result<Option<RemotePublishedSite>, GitError> {
    let manifest_path = dir.join(tree::MANIFEST);
    let has_manifest = fs::symlink_metadata(&manifest_path).is_ok_and(|meta| meta.is_file());
    let site_json_text = read_small_site_json(dir);
    let has_site_json = site_json_text.is_some();

    if !has_manifest && !has_site_json {
        return Ok(None);
    }

    let files: Vec<String> = if has_manifest {
        tree::read_manifest(dir)?.into_iter().collect()
    } else {
        Vec::new()
    };
    let (title, pages_count) = site_json_text
        .as_deref()
        .map(parse_site_json_fields)
        .unwrap_or((None, None));

    Ok(Some(RemotePublishedSite {
        folder,
        title,
        pages_count,
        files,
        has_site_json,
    }))
}

fn read_small_site_json(dir: &Path) -> Option<String> {
    let file = dir.join(SITE_FILE);
    let meta = fs::symlink_metadata(&file).ok()?;
    if !meta.is_file() || meta.len() > SITE_FILE_MAX {
        return None;
    }
    let mut text = String::new();
    fs::File::open(&file)
        .and_then(|handle| handle.take(SITE_FILE_MAX).read_to_string(&mut text))
        .ok()?;
    Some(text)
}

fn remove_regular_file(path: &Path, prune_root: &Path) -> Result<(), GitError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => match fs::remove_file(path) {
            Ok(()) => {
                tree::prune_empty_parents(prune_root, path);
                Ok(())
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        },
        Ok(_) => Err(GitError::UnsafePublishPath(path.display().to_string())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn apply_delete(
    target_root: &Path,
    prune_stop: &Path,
    paths: Option<&[String]>,
    cancel: &CancelToken,
) -> Result<(), GitError> {
    let manifest_path = tree::contained(target_root, tree::MANIFEST)?;
    let has_manifest = fs::symlink_metadata(&manifest_path).is_ok_and(|meta| meta.is_file());
    let owned = if has_manifest {
        tree::read_manifest(target_root)?
    } else {
        BTreeSet::new()
    };

    match paths {
        None => {
            for rel in &owned {
                tree::check_cancelled(cancel)?;
                let file_path = tree::contained(target_root, rel)?;
                remove_regular_file(&file_path, prune_stop)?;
            }
            let site_json = tree::contained(target_root, SITE_FILE)?;
            if fs::symlink_metadata(&site_json).is_ok_and(|meta| meta.is_file()) {
                remove_regular_file(&site_json, prune_stop)?;
            }
            if has_manifest {
                remove_regular_file(&manifest_path, prune_stop)?;
            }
        }
        Some(targets) => {
            let mut remaining = owned.clone();
            let mut removed_any = false;
            for rel in targets {
                tree::check_cancelled(cancel)?;
                if !owned.contains(rel) {
                    continue;
                }
                remaining.remove(rel);
                removed_any = true;
                let file_path = tree::contained(target_root, rel)?;
                remove_regular_file(&file_path, target_root)?;
            }
            if has_manifest && removed_any {
                tree::write_if_changed(
                    &manifest_path,
                    tree::manifest_text(&remaining).as_bytes(),
                    cancel,
                )?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal dependency-free top-level JSON extractor for `site.json`
// ---------------------------------------------------------------------------

/// Extracts top-level `"title"` (string) and `"pages"` / `"pages_count"`
/// (unsigned integer) from a JSON object without adding a JSON crate
/// dependency. Ignores nested fields (such as `papers[].title`) and returns
/// `(None, None)` if the input is not a JSON object.
fn parse_site_json_fields(text: &str) -> (Option<String>, Option<usize>) {
    let mut parser = JsonCursor::new(text);
    parser.skip_ws();
    if !parser.consume_byte(b'{') {
        return (None, None);
    }
    let mut title: Option<String> = None;
    let mut pages: Option<usize> = None;
    let mut pages_count_fallback: Option<usize> = None;

    parser.skip_ws();
    if parser.consume_byte(b'}') {
        return (title, pages);
    }
    loop {
        parser.skip_ws();
        let Some(key) = parser.parse_string() else {
            break;
        };
        parser.skip_ws();
        if !parser.consume_byte(b':') {
            break;
        }
        parser.skip_ws();
        match key.as_str() {
            "title" => {
                if parser.peek_byte() == Some(b'"') {
                    if let Some(value) = parser.parse_string() {
                        title = Some(value);
                    } else {
                        break;
                    }
                } else if !parser.skip_value(0) {
                    break;
                }
            }
            "pages" => {
                if let Some(count) = parser.try_parse_usize() {
                    pages = Some(count);
                } else if !parser.skip_value(0) {
                    break;
                }
            }
            "pages_count" => {
                if let Some(count) = parser.try_parse_usize() {
                    pages_count_fallback = Some(count);
                } else if !parser.skip_value(0) {
                    break;
                }
            }
            _ => {
                if !parser.skip_value(0) {
                    break;
                }
            }
        }
        parser.skip_ws();
        if parser.consume_byte(b',') {
            continue;
        }
        break;
    }

    (title, pages.or(pages_count_fallback))
}

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let b = self.peek_byte()?;
        self.pos += 1;
        Some(b)
    }

    fn consume_byte(&mut self, expected: u8) -> bool {
        if self.peek_byte() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek_byte(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        if !self.consume_byte(b'"') {
            return None;
        }
        let mut out = String::new();
        while let Some(b) = self.next_byte() {
            match b {
                b'"' => return Some(out),
                b'\\' => {
                    let esc = self.next_byte()?;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                // High surrogate: expect \uXXXX low surrogate.
                                if self.consume_byte(b'\\') && self.consume_byte(b'u') {
                                    let low = self.parse_hex4()?;
                                    if (0xDC00..=0xDFFF).contains(&low) {
                                        let combined = 0x10000
                                            + ((u32::from(code) - 0xD800) << 10)
                                            + (u32::from(low) - 0xDC00);
                                        if let Some(ch) = char::from_u32(combined) {
                                            out.push(ch);
                                        }
                                    }
                                }
                            } else if let Some(ch) = char::from_u32(u32::from(code)) {
                                out.push(ch);
                            }
                        }
                        _ => return None,
                    }
                }
                b if b < 0x20 => return None,
                first => {
                    // Decode UTF-8 sequence starting at `self.pos - 1`.
                    let start = self.pos - 1;
                    let width = utf8_char_width(first);
                    if width == 0 || start + width > self.bytes.len() {
                        return None;
                    }
                    let slice = std::str::from_utf8(&self.bytes[start..start + width]).ok()?;
                    out.push_str(slice);
                    self.pos = start + width;
                }
            }
        }
        None
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let mut value: u16 = 0;
        for _ in 0..4 {
            let digit = match self.next_byte()? {
                b @ b'0'..=b'9' => u16::from(b - b'0'),
                b @ b'a'..=b'f' => u16::from(b - b'a') + 10,
                b @ b'A'..=b'F' => u16::from(b - b'A') + 10,
                _ => return None,
            };
            value = (value << 4) | digit;
        }
        Some(value)
    }

    fn try_parse_usize(&mut self) -> Option<usize> {
        let start = self.pos;
        while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        // Reject floats or scientific notation as integer counts.
        if matches!(self.peek_byte(), Some(b'.' | b'e' | b'E')) {
            self.pos = start;
            return None;
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        match text.parse::<usize>() {
            Ok(n) => Some(n),
            Err(_) => {
                self.pos = start;
                None
            }
        }
    }

    fn skip_value(&mut self, depth: usize) -> bool {
        if depth > 64 {
            return false;
        }
        self.skip_ws();
        match self.peek_byte() {
            Some(b'"') => self.parse_string().is_some(),
            Some(b'{') => {
                self.pos += 1;
                self.skip_ws();
                if self.consume_byte(b'}') {
                    return true;
                }
                loop {
                    self.skip_ws();
                    if self.parse_string().is_none() {
                        return false;
                    }
                    self.skip_ws();
                    if !self.consume_byte(b':') || !self.skip_value(depth + 1) {
                        return false;
                    }
                    self.skip_ws();
                    if self.consume_byte(b',') {
                        continue;
                    }
                    return self.consume_byte(b'}');
                }
            }
            Some(b'[') => {
                self.pos += 1;
                self.skip_ws();
                if self.consume_byte(b']') {
                    return true;
                }
                loop {
                    if !self.skip_value(depth + 1) {
                        return false;
                    }
                    self.skip_ws();
                    if self.consume_byte(b',') {
                        continue;
                    }
                    return self.consume_byte(b']');
                }
            }
            Some(b't') => self.consume_literal(b"true"),
            Some(b'f') => self.consume_literal(b"false"),
            Some(b'n') => self.consume_literal(b"null"),
            Some(b'-' | b'0'..=b'9') => {
                if self.peek_byte() == Some(b'-') {
                    self.pos += 1;
                }
                let start = self.pos;
                while matches!(
                    self.peek_byte(),
                    Some(b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
                ) {
                    self.pos += 1;
                }
                self.pos > start
            }
            _ => false,
        }
    }

    fn consume_literal(&mut self, lit: &[u8]) -> bool {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }
}

fn utf8_char_width(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first & 0xE0 == 0xC0 {
        2
    } else if first & 0xF0 == 0xE0 {
        3
    } else if first & 0xF8 == 0xF0 {
        4
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_json_extracts_top_level_title_and_pages_ignoring_nested_papers() {
        let json = r#"{
            "schema": 1,
            "generator": "Pica",
            "title": "我的 \"笔记\" \u4E2D\u6587 \uD83D\uDE42",
            "pages": 17,
            "folders": 2,
            "papers": [
                { "title": "Nested Paper Title", "pages": 999 }
            ]
        }"#;
        let (title, pages) = parse_site_json_fields(json);
        assert_eq!(title.as_deref(), Some("我的 \"笔记\" 中文 🙂"));
        assert_eq!(pages, Some(17));
    }

    #[test]
    fn site_json_supports_pages_count_fallback_and_handles_invalid_json() {
        let (title, pages) = parse_site_json_fields(r#"{"pages_count": 4, "title": "Docs"}"#);
        assert_eq!(title.as_deref(), Some("Docs"));
        assert_eq!(pages, Some(4));

        assert_eq!(parse_site_json_fields("not json"), (None, None));
        assert_eq!(parse_site_json_fields("{}"), (None, None));
    }
}
