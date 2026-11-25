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
    /// Move to the heading with this (decoded) fragment in the current
    /// document.
    JumpToFragment(String),
    /// Do nothing but tell the user why.
    Refuse(String),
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
    let destination = destination.trim();
    let refuse = |reason: &str| LinkAction::Refuse(reason.to_owned());
    if destination.is_empty() {
        return refuse("links.reason_empty");
    }
    if destination.chars().any(char::is_control) {
        return refuse("links.reason_control");
    }
    if !pica_markdown::is_safe_url(destination, false) {
        return refuse("links.reason_kind");
    }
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
    if !path.is_markdown() {
        return refuse("links.reason_markdown_only");
    }
    match session.is_listed(&path) {
        Ok(true) => {}
        Ok(false) => return refuse("links.reason_hidden"),
        Err(error) => return LinkAction::Refuse(error.to_string()),
    }
    if !session.absolute(&path).is_file() {
        return refuse("links.reason_missing");
    }
    LinkAction::OpenDocument { path, fragment }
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

impl WorkbenchView {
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
            LinkAction::JumpToFragment(fragment) => self.jump_to_fragment(&fragment, window, cx),
            LinkAction::Refuse(reason) => self.report(refusal(destination, &reason), cx),
        }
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

    fn workspace() -> (tempfile::TempDir, WorkspaceSession) {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("notes/deep")).expect("dirs");
        std::fs::create_dir_all(root.join("ignored")).expect("dirs");
        std::fs::write(root.join(".gitignore"), "ignored/\nsecret.md\n").expect("gitignore");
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
