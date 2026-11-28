//! Following links: which destinations the workbench opens, and how.
//!
//! The decision is [`link_action`], a function of the destination and the
//! workspace only, so every refusal is unit-testable; the rest of this module
//! carries the decision out.

use gpui::Context;
use pica_buffer::BufferOffset;
use pica_markdown::OutlineItem;
use pica_workspace::{WorkspacePath, WorkspaceSession};

use super::WorkbenchView;
use super::split_zones::{Side, beside_order};

/// What to do with an activated link destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkAction {
    /// Hand the URL to the platform; it has a scheme `is_safe_url` accepts.
    OpenUrl(String),
    /// Open a Markdown file of the workspace in a tab and, when given, move to
    /// the heading with this (decoded) fragment.
    OpenDocument {
        /// The file, checked against the workspace sandbox.
        path: WorkspacePath,
        /// The decoded `#fragment`, if the link has one.
        fragment: Option<String>,
    },
    /// Open a PDF beside the source note and optionally jump to a one-based
    /// page from its PDF Open Parameters fragment.
    OpenPdf {
        /// The file, checked against the workspace sandbox and file tree.
        path: WorkspacePath,
        /// The requested one-based page, if the fragment contained `page=N`.
        page: Option<usize>,
    },
    /// Move to the heading with this (decoded) fragment in the current
    /// document.
    JumpToFragment(String),
    /// Do nothing but tell the user why.
    Refuse(String),
}

/// The destination, trimmed, when it is non-empty, free of control characters
/// and of a kind `is_safe_url` accepts; otherwise the reason it is refused.
fn screened(destination: &str) -> Result<&str, &'static str> {
    let destination = destination.trim();
    if destination.is_empty() {
        return Err("links.reason_empty");
    }
    if destination.chars().any(char::is_control) {
        return Err("links.reason_control");
    }
    if !pica_markdown::is_safe_url(destination, false) {
        return Err("links.reason_kind");
    }
    Ok(destination)
}

/// Decides what a click on the external address `uri` of a PDF link does:
/// the same scheme allowlist as every other link, and no relative targets,
/// since a PDF's own folder is not the workspace.
#[must_use]
pub fn pdf_uri_action(uri: &str) -> LinkAction {
    match screened(uri) {
        Ok(uri) if has_scheme(uri) => LinkAction::OpenUrl(uri.to_owned()),
        Ok(_) => LinkAction::Refuse("links.reason_kind".to_owned()),
        Err(reason) => LinkAction::Refuse(reason.to_owned()),
    }
}

/// Decides what a click on `destination` does. `current` is the document the
/// link is in; relative paths are resolved against its folder (the workspace
/// root when there is none).
///
/// Only `http`, `https`, `mailto` and `tel` URLs leave the application. A
/// relative path must name an existing, listed Markdown file inside the
/// workspace; `.` and `..` are folded lexically and the result goes through
/// the workspace sandbox. Everything else is refused with a reason.
#[must_use]
pub fn link_action(
    destination: &str,
    current: Option<&WorkspacePath>,
    session: &WorkspaceSession,
) -> LinkAction {
    let refuse = |reason: &str| LinkAction::Refuse(reason.to_owned());
    let destination = match screened(destination) {
        Ok(destination) => destination,
        Err(reason) => return refuse(reason),
    };
    if has_scheme(destination) {
        return LinkAction::OpenUrl(destination.to_owned());
    }
    if destination.starts_with("//") {
        return refuse("links.reason_network");
    }
    let (path_part, fragment) = match destination.split_once('#') {
        Some((path, fragment)) => (path, Some(fragment)),
        None => (destination, None),
    };
    let fragment = match fragment.map(percent_decode) {
        Some(None) => return refuse("links.reason_fragment_utf8"),
        Some(Some(fragment)) if !fragment.is_empty() => Some(fragment),
        _ => None,
    };
    if path_part.is_empty() {
        return match fragment {
            Some(fragment) => LinkAction::JumpToFragment(fragment),
            None => refuse("links.reason_empty"),
        };
    }
    if path_part.contains('?') {
        return refuse("links.reason_query");
    }
    let Some(decoded) = percent_decode(path_part) else {
        return refuse("links.reason_path_utf8");
    };
    let Some(target) = target_path(&decoded, current) else {
        return refuse("links.reason_outside");
    };
    let path = match session.resolve(&target) {
        Ok(path) => path,
        Err(error) => return LinkAction::Refuse(error.to_string()),
    };
    if !path.is_markdown() && !path.is_pdf() {
        return refuse("links.reason_markdown_only");
    }
    let page = if path.is_pdf() {
        match pdf_page(fragment.as_deref()) {
            Ok(page) => page,
            Err(reason) => return refuse(reason),
        }
    } else {
        None
    };
    match session.is_listed(&path) {
        Ok(true) => {}
        Ok(false) => return refuse("links.reason_hidden"),
        Err(error) => return LinkAction::Refuse(error.to_string()),
    }
    if !session.absolute(&path).is_file() {
        return refuse("links.reason_missing");
    }
    if path.is_pdf() {
        LinkAction::OpenPdf { path, page }
    } else {
        LinkAction::OpenDocument { path, fragment }
    }
}

/// Parses the PDF Open Parameters fragment. Only one decimal, one-based
/// `page=N` is meaningful; unrelated parameters such as `zoom` are ignored.
fn pdf_page(fragment: Option<&str>) -> Result<Option<usize>, &'static str> {
    let mut page = None;
    for parameter in fragment.unwrap_or_default().split('&') {
        let Some(value) = parameter.strip_prefix("page=") else {
            continue;
        };
        if page.is_some() || value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("links.reason_pdf_page");
        }
        let parsed = value
            .parse::<usize>()
            .ok()
            .filter(|page| *page > 0)
            .ok_or("links.reason_pdf_page")?;
        page = Some(parsed);
    }
    Ok(page)
}

/// Whether the destination starts with a URI scheme (`name:`).
fn has_scheme(destination: &str) -> bool {
    let Some((scheme, _)) = destination.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// The workspace-relative spelling of a link path: absolute paths stay as
/// they are (the sandbox decides), relative ones are joined to the folder of
/// `current` with `.` and `..` folded. `None` when `..` climbs above the root
/// or nothing is left.
fn target_path(path: &str, current: Option<&WorkspacePath>) -> Option<String> {
    if path.starts_with('/') {
        return Some(path.to_owned());
    }
    let mut parts: Vec<&str> = current
        .and_then(|current| current.as_str().rsplit_once('/'))
        .map(|(folder, _)| folder.split('/').collect())
        .unwrap_or_default();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Decodes `%XX` escapes; a `%` not followed by two hex digits stays as it
/// is. `None` when the decoded bytes are not UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        let escaped = (byte == b'%')
            .then(|| bytes.get(index + 1..index + 3))
            .flatten()
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        match escaped {
            Some(decoded) => {
                out.push(decoded);
                index += 3;
            }
            None => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// The heading a `#fragment` names: its slug matches exactly, or the slug of
/// the fragment itself does (so `#My Heading` finds `my-heading`).
#[must_use]
pub fn heading_for_fragment<'a>(
    items: &'a [OutlineItem],
    fragment: &str,
) -> Option<&'a OutlineItem> {
    items.iter().find(|item| item.slug == fragment).or_else(|| {
        let slug = pica_markdown::slugify(fragment);
        items.iter().find(|item| item.slug == slug)
    })
}

/// Builds the relative Markdown link inserted by the workbench. URL path bytes
/// outside the unreserved set are escaped, including CJK, emoji, spaces, `#`,
/// `%` and Markdown-significant parentheses.
fn relative_pdf_link(
    note: &WorkspacePath,
    pdf: &WorkspacePath,
    page: usize,
    name: &str,
) -> Option<String> {
    if page == 0 {
        return None;
    }
    let folder: Vec<&str> = note
        .as_str()
        .rsplit_once('/')
        .map(|(folder, _)| folder.split('/').collect())
        .unwrap_or_default();
    let target: Vec<&str> = pdf.as_str().split('/').collect();
    let common = folder
        .iter()
        .zip(&target)
        .take_while(|(left, right)| left == right)
        .count();
    let mut parts = vec![".."; folder.len() - common];
    parts.extend_from_slice(&target[common..]);
    if parts.is_empty() {
        return None;
    }
    let path = percent_encode_path(&parts.join("/"));
    let label = crate::i18n::text(
        "pdf.page_link_label",
        &[
            ("name".to_owned(), name.to_owned()),
            ("page".to_owned(), page.to_string()),
        ],
        &format!("{name} · page {page}"),
    );
    let label = label
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]");
    Some(format!("[{label}]({path}#page={page})"))
}

pub(crate) fn percent_encode_path(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for &byte in path.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            encoded.push(char::from(byte));
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    encoded
}

impl WorkbenchView {
    /// Opens the external address of a clicked PDF link, or says why not.
    pub(super) fn open_pdf_uri(&mut self, uri: &str, cx: &mut Context<Self>) {
        match pdf_uri_action(uri) {
            LinkAction::OpenUrl(url) => cx.open_url(&url),
            LinkAction::Refuse(reason) => self.report(refusal(uri, &reason), cx),
            _ => {}
        }
    }

    /// Follows a link activated in the editor: see [`link_action`]. A refusal
    /// is shown as a notice naming the destination; nothing is opened.
    pub fn open_link(
        &mut self,
        destination: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let model = open.model.read(cx);
        let current = open
            .active_document()
            .and_then(|doc| model.session().document_path(doc));
        match link_action(destination, current, model.session()) {
            LinkAction::OpenUrl(url) => cx.open_url(&url),
            LinkAction::OpenDocument { path, fragment } => {
                match self.open_file(&path, None, window, cx) {
                    Ok(_) => {
                        if let Some(fragment) = fragment {
                            self.jump_to_fragment(&fragment, window, cx);
                        }
                    }
                    Err(error) => self.report(refusal(destination, &error.to_string()), cx),
                }
            }
            LinkAction::OpenPdf { path, page } => {
                if let Err(error) = self.open_pdf_link(&path, page, window, cx) {
                    self.report(refusal(destination, &error.to_string()), cx);
                }
            }
            LinkAction::JumpToFragment(fragment) => self.jump_to_fragment(&fragment, window, cx),
            LinkAction::Refuse(reason) => self.report(refusal(destination, &reason), cx),
        }
    }

    /// Opens a PDF in the pane that already shows it, else in the pane beside
    /// the source (right first, then left), else in a new pane to the left of
    /// a single source note. The note stays active in its own pane even when
    /// the same PDF already has a tab there.
    fn open_pdf_link(
        &mut self,
        path: &WorkspacePath,
        page: Option<usize>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Result<(), super::ShellError> {
        let (source, existing) = {
            let open = self.open.as_ref().ok_or(super::ShellError::NoWorkspace)?;
            let source = open.active_pane;
            let id = open.pdf_paths.get(path).copied();
            let beside = beside_order(source, open.panes.len());
            let showing = id.and_then(|id| {
                beside
                    .iter()
                    .copied()
                    .find(|&index| open.panes[index].pdfs.contains_key(&id))
            });
            (source, showing.or_else(|| beside.first().copied()))
        };
        let (target, create) = match existing {
            Some(target) => (target, false),
            None => (
                self.insert_pane(source, Side::Left, cx)
                    .ok_or(super::ShellError::NoWorkspace)?,
                true,
            ),
        };
        let result = self.open_pdf_in_pane(target, path, page, window, cx);
        if result.is_err() && create {
            self.discard_pane(target, cx);
        }
        result
    }

    /// Inserts a normal, undoable Markdown link to the current page of the PDF
    /// visible in another pane. Returns `false` when there is no such target or
    /// the editor cannot accept text (for example during IME composition).
    pub fn insert_pdf_page_link(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((editor, link)) = self.open.as_ref().and_then(|open| {
            let source = open.active_pane;
            let document = open.active_document()?;
            let note_path = open
                .model
                .read(cx)
                .session()
                .document_path(document)?
                .clone();
            let pdf = beside_order(source, open.panes.len())
                .into_iter()
                .find_map(|index| {
                    let pane = &open.panes[index];
                    let super::PaneTab::Pdf(id) = pane.all_tabs.active()? else {
                        return None;
                    };
                    pane.pdfs.get(&id)
                })?;
            let pdf = pdf.read(cx);
            let page = pdf.current_page()?;
            let name = pdf.path().file_name().to_owned();
            let link = relative_pdf_link(&note_path, pdf.path(), page, &name)?;
            Some((open.active_editor()?.clone(), link))
        }) else {
            self.report(crate::i18n::tr("pdf.no_page_link_target"), cx);
            return false;
        };
        let inserted = editor.update(cx, |editor, cx| editor.insert_text(&link, cx));
        if !inserted {
            self.report(crate::i18n::tr("pdf.link_insert_failed"), cx);
        }
        inserted
    }

    /// Moves the caret of the active editor to the heading named by
    /// `fragment` and scrolls it into view; a notice when there is none.
    fn jump_to_fragment(
        &mut self,
        fragment: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let target: Option<Option<BufferOffset>> = open
            .active_document()
            .and_then(|doc| open.model.read(cx).document(doc))
            .map(|document| {
                let items = pica_markdown::outline(document.syntax(), document.text());
                heading_for_fragment(&items, fragment).map(|item| item.title_range.start)
            });
        match target {
            Some(Some(offset)) => self.select_in_active(offset..offset, window, cx),
            Some(None) => self.report(
                crate::i18n::text(
                    "links.no_heading",
                    &[("fragment".to_owned(), fragment.to_owned())],
                    &format!("No heading #{fragment} in this document."),
                )
                .to_string(),
                cx,
            ),
            None => {}
        }
    }
}

/// The notice for a link that was not followed. A reason is either a key in
/// the language pack or, for an operating-system error, the message itself.
fn refusal(destination: &str, reason: &str) -> String {
    let reason = crate::i18n::text(reason, &[], reason);
    crate::i18n::text(
        "links.not_opened",
        &[
            ("destination".to_owned(), destination.to_owned()),
            ("reason".to_owned(), reason.to_string()),
        ],
        &format!("Link not opened: {destination} ({reason})"),
    )
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_workspace::WorkspaceConfig;

    #[test]
    fn a_pdf_uri_opens_only_through_the_editor_allowlist() {
        for uri in [
            "https://example.com/页面?q=1",
            " http://example.com ",
            "mailto:me@example.com",
        ] {
            assert_eq!(
                pdf_uri_action(uri),
                LinkAction::OpenUrl(uri.trim().to_owned()),
                "{uri}"
            );
        }
        for uri in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<b>x</b>",
            "vbscript:x",
            "notes/other.md",
            "//example.com",
            "",
            "https://example.com/\nx",
        ] {
            assert!(
                matches!(pdf_uri_action(uri), LinkAction::Refuse(_)),
                "{uri}"
            );
        }
    }

    fn workspace() -> (tempfile::TempDir, WorkspaceSession) {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("notes/deep")).expect("dirs");
        std::fs::create_dir_all(root.join("slides")).expect("slides");
        std::fs::create_dir_all(root.join("ignored")).expect("dirs");
        std::fs::write(root.join(".gitignore"), "ignored/\nsecret.md\nsecret.pdf\n")
            .expect("gitignore");
        for file in [
            "a.md",
            "other.md",
            "notes/b.md",
            "notes/deep/c.md",
            "笔记 一.md",
            "ignored/x.md",
            "secret.md",
            ".hidden.md",
            "image.png",
        ] {
            std::fs::write(root.join(file), "# x\n").expect("file");
        }
        std::fs::create_dir_all(root.join(".git")).expect("git dir");
        for file in [
            "slides/lec 3.pdf",
            "slides/课件 🙂.pdf",
            "ignored/x.pdf",
            "secret.pdf",
            ".hidden.pdf",
        ] {
            std::fs::write(root.join(file), b"%PDF-1.4\n").expect("pdf");
        }
        let session = WorkspaceSession::open(root, WorkspaceConfig::default()).expect("workspace");
        (dir, session)
    }

    fn act(destination: &str, current: &str) -> LinkAction {
        let (_dir, session) = workspace();
        let current = session.resolve(current).expect("current");
        link_action(destination, Some(&current), &session)
    }

    fn opens(destination: &str, current: &str) -> (String, Option<String>) {
        match act(destination, current) {
            LinkAction::OpenDocument { path, fragment } => (path.as_str().to_owned(), fragment),
            other => panic!("expected a document, got {other:?}"),
        }
    }

    fn pdf_opens(destination: &str, current: &str) -> (String, Option<usize>) {
        match act(destination, current) {
            LinkAction::OpenPdf { path, page } => (path.as_str().to_owned(), page),
            other => panic!("expected a PDF, got {other:?}"),
        }
    }

    fn refused(destination: &str, current: &str) {
        let action = act(destination, current);
        assert!(
            matches!(action, LinkAction::Refuse(_)),
            "{destination:?} gave {action:?}"
        );
    }

    #[test]
    fn safe_schemes_are_opened_by_the_platform() {
        for url in [
            "https://example.com",
            "http://example.com/a?b=c#d",
            "mailto:me@example.com",
            "tel:+123",
        ] {
            assert_eq!(act(url, "a.md"), LinkAction::OpenUrl(url.to_owned()));
        }
    }

    #[test]
    fn dangerous_or_unknown_schemes_are_refused() {
        for url in [
            "javascript:alert(1)",
            " JavaScript:alert(1)",
            "java&#x73;cript:alert(1)",
            "data:text/html,hi",
            "file:///etc/passwd",
            "vbscript:x",
            "ftp://example.com/x",
            "//evil.example/x.md",
            "",
            "   ",
            "https://exa\nmple.com",
        ] {
            refused(url, "a.md");
        }
    }

    #[test]
    fn relative_paths_resolve_against_the_current_folder() {
        assert_eq!(opens("other.md", "a.md"), ("other.md".to_owned(), None));
        assert_eq!(opens("./other.md", "a.md"), ("other.md".to_owned(), None));
        assert_eq!(opens("b.md", "notes/x.md"), ("notes/b.md".to_owned(), None));
        assert_eq!(
            opens("../other.md", "notes/b.md"),
            ("other.md".to_owned(), None)
        );
        assert_eq!(
            opens("deep/c.md", "notes/b.md"),
            ("notes/deep/c.md".to_owned(), None)
        );
        assert_eq!(
            opens("../../a.md", "notes/deep/c.md"),
            ("a.md".to_owned(), None)
        );
    }

    #[test]
    fn fragments_are_split_off_and_decoded() {
        assert_eq!(
            opens("other.md#section", "a.md"),
            ("other.md".to_owned(), Some("section".to_owned()))
        );
        assert_eq!(
            opens("other.md#", "a.md"),
            ("other.md".to_owned(), None),
            "an empty fragment is no fragment"
        );
        assert_eq!(
            opens("other.md#%E4%BA%8C%E7%BA%A7", "a.md").1.as_deref(),
            Some("二级")
        );
        assert_eq!(
            act("#section", "a.md"),
            LinkAction::JumpToFragment("section".into())
        );
        assert_eq!(
            act("#二级", "a.md"),
            LinkAction::JumpToFragment("二级".into())
        );
        refused("#", "a.md");
        refused("#%FF", "a.md");
    }

    #[test]
    fn cjk_and_percent_encoded_names_open() {
        assert_eq!(opens("笔记 一.md", "a.md").0, "笔记 一.md");
        assert_eq!(
            opens("%E7%AC%94%E8%AE%B0%20%E4%B8%80.md", "a.md").0,
            "笔记 一.md"
        );
        refused("%FF.md", "a.md");
    }

    #[test]
    fn paths_leaving_the_workspace_are_refused() {
        refused("../outside.md", "a.md");
        refused("../../outside.md", "notes/b.md");
        refused("notes/../../outside.md", "a.md");
        refused("/etc/passwd", "a.md");
        refused("/etc/passwd.md", "a.md");
        refused("%2E%2E/outside.md", "a.md");
    }

    #[test]
    fn missing_ignored_hidden_and_non_markdown_files_are_refused() {
        refused("missing.md", "a.md");
        refused("notes/missing.md", "a.md");
        refused("ignored/x.md", "a.md");
        refused("secret.md", "a.md");
        refused(".hidden.md", "a.md");
        refused(".git/config", "a.md");
        refused("image.png", "a.md");
        refused("notes", "a.md");
        refused("a.md?plain=1", "a.md");
        refused(".", "a.md");
    }

    #[test]
    fn a_link_in_the_root_without_a_document_resolves_from_the_root() {
        let (_dir, session) = workspace();
        let action = link_action("notes/b.md", None, &session);
        assert!(
            matches!(action, LinkAction::OpenDocument { .. }),
            "{action:?}"
        );
    }

    #[test]
    fn pdf_links_resolve_pages_and_unrelated_open_parameters() {
        for (destination, current, path, page) in [
            (
                "slides/lec%203.pdf#page=3",
                "a.md",
                "slides/lec 3.pdf",
                Some(3),
            ),
            (
                "slides/lec 3.pdf#page=3&zoom=50",
                "a.md",
                "slides/lec 3.pdf",
                Some(3),
            ),
            (
                "lec 3.pdf#zoom=fit&page=2",
                "slides/note.md",
                "slides/lec 3.pdf",
                Some(2),
            ),
            (
                "../slides/lec 3.pdf#page=1",
                "notes/b.md",
                "slides/lec 3.pdf",
                Some(1),
            ),
            (
                "slides/lec 3.pdf#zoom=fit",
                "a.md",
                "slides/lec 3.pdf",
                None,
            ),
            ("slides/lec 3.pdf", "a.md", "slides/lec 3.pdf", None),
        ] {
            assert_eq!(
                pdf_opens(destination, current),
                (path.to_owned(), page),
                "{destination}"
            );
        }
        let encoded = "slides/%E8%AF%BE%E4%BB%B6%20%F0%9F%99%82.pdf#page=9";
        assert_eq!(
            pdf_opens(encoded, "a.md"),
            ("slides/课件 🙂.pdf".to_owned(), Some(9))
        );
    }

    #[test]
    fn malformed_pdf_pages_hidden_and_outside_files_are_refused() {
        for destination in [
            "slides/lec 3.pdf#page=0",
            "slides/lec 3.pdf#page=",
            "slides/lec 3.pdf#page=-1",
            "slides/lec 3.pdf#page=+1",
            "slides/lec 3.pdf#page=1.5",
            "slides/lec 3.pdf#page=two",
            "slides/lec 3.pdf#page=1&page=2",
            "slides/lec 3.pdf#page=999999999999999999999999999999999999",
            "ignored/x.pdf#page=1",
            "secret.pdf#page=1",
            ".hidden.pdf#page=1",
            "../outside.pdf#page=1",
            "%2E%2E/outside.pdf#page=1",
            "slides/missing.pdf#page=1",
        ] {
            refused(destination, "a.md");
        }
    }

    #[test]
    fn inserted_pdf_links_are_relative_encoded_and_markdown_safe() {
        let (_dir, session) = workspace();
        let note = session.resolve("notes/deep/c.md").expect("note");
        let pdf = session.resolve("slides/课件 🙂.pdf").expect("pdf");
        let link = relative_pdf_link(&note, &pdf, 3, "课]件 🙂.pdf").expect("link");
        assert!(link.starts_with("[课\\]件 🙂.pdf · "), "{link}");
        assert!(
            link.contains("../../slides/%E8%AF%BE%E4%BB%B6%20%F0%9F%99%82.pdf#page=3"),
            "{link}"
        );
        assert!(relative_pdf_link(&note, &pdf, 0, "x").is_none());
    }

    #[test]
    fn percent_decoding_is_lenient_about_stray_percent_signs() {
        assert_eq!(percent_decode("100%").as_deref(), Some("100%"));
        assert_eq!(percent_decode("a%2").as_deref(), Some("a%2"));
        assert_eq!(percent_decode("%zz").as_deref(), Some("%zz"));
        assert_eq!(percent_decode("%F0%9F%98%80").as_deref(), Some("😀"));
        assert_eq!(percent_decode("%C3"), None);
    }

    #[test]
    fn fragments_find_headings_by_slug_or_by_title() {
        let text = pica_buffer::Rope::from("# Intro\n\n## 二级 标题\n\n## Intro\n");
        let tree = pica_markdown::SyntaxTree::parse(&text, pica_markdown::DialectFlags::pica());
        let items = pica_markdown::outline(&tree, &text);
        let title =
            |fragment: &str| heading_for_fragment(&items, fragment).map(|item| item.title.clone());
        assert_eq!(title("intro").as_deref(), Some("Intro"));
        assert_eq!(title("intro-1").as_deref(), Some("Intro"));
        assert_eq!(title("二级-标题").as_deref(), Some("二级 标题"));
        assert_eq!(title("二级 标题").as_deref(), Some("二级 标题"));
        assert_eq!(title("nope"), None);
    }
}
