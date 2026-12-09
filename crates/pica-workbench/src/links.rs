//! Safe workspace and external link resolution shared by UI hosts.

use pica_markdown::{OutlineItem, uri_scheme};
use pica_workspace::uri::{decode_link_component, encode_path};
use pica_workspace::{WorkspacePath, WorkspaceSession};

/// What to do with an activated link destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkAction {
    /// Hand the URL to the platform; its scheme passes `is_safe_url`.
    OpenUrl(String),
    /// Open a Markdown file in the workspace and optionally jump to a heading.
    OpenDocument {
        /// Workspace-sandboxed path.
        path: WorkspacePath,
        /// Decoded `#fragment`, if present.
        fragment: Option<String>,
    },
    /// Open a PDF beside the source note and optionally jump to a 1-based page.
    OpenPdf {
        /// Workspace-sandboxed path.
        path: WorkspacePath,
        /// 1-based page parsed from `#page=N`, if present.
        page: Option<usize>,
    },
    /// Open a non-Markdown, non-PDF workspace file through the resource router.
    OpenResource {
        /// Workspace-sandboxed path.
        path: WorkspacePath,
    },
    /// Jump to a heading with this decoded fragment in the current document.
    JumpToFragment(String),
    /// Refuse the destination with an i18n reason key or error text.
    Refuse(String),
}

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

/// Decides what an external URI inside a PDF link does.
#[must_use]
pub fn pdf_uri_action(uri: &str) -> LinkAction {
    match screened(uri) {
        Ok(uri) if uri_scheme(uri).is_some() => LinkAction::OpenUrl(uri.to_owned()),
        Ok(_) => LinkAction::Refuse("links.reason_kind".to_owned()),
        Err(reason) => LinkAction::Refuse(reason.to_owned()),
    }
}

/// Decides what activating `destination` from `current` does inside `session`.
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
    if uri_scheme(destination).is_some() {
        return LinkAction::OpenUrl(destination.to_owned());
    }
    if destination.starts_with("//") {
        return refuse("links.reason_network");
    }
    let (path_part, fragment) = match destination.split_once('#') {
        Some((path, fragment)) => (path, Some(fragment)),
        None => (destination, None),
    };
    let fragment = match fragment.map(decode_link_component) {
        Some(Err(_)) => return refuse("links.reason_fragment_utf8"),
        Some(Ok(fragment)) if !fragment.is_empty() => Some(fragment),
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
    let Ok(decoded) = decode_link_component(path_part) else {
        return refuse("links.reason_path_utf8");
    };
    let Some(target) = target_path(&decoded, current) else {
        return refuse("links.reason_outside");
    };
    let path = match session.resolve(&target) {
        Ok(path) => path,
        Err(error) => return LinkAction::Refuse(error.to_string()),
    };
    let page = if path.is_pdf() {
        match pdf_page(fragment.as_deref()) {
            Ok(page) => page,
            Err(reason) => return refuse(reason),
        }
    } else {
        None
    };
    if !session.absolute(&path).is_file() {
        return refuse("links.reason_missing");
    }
    match session.is_explicit_open_target(&path) {
        Ok(true) => {}
        Ok(false) => return refuse("links.reason_hidden"),
        Err(error) => return LinkAction::Refuse(error.to_string()),
    }
    if path.is_pdf() {
        LinkAction::OpenPdf { path, page }
    } else if path.is_markdown() {
        LinkAction::OpenDocument { path, fragment }
    } else {
        LinkAction::OpenResource { path }
    }
}

/// Parses a one-based `page=N` PDF Open Parameters fragment.
pub fn pdf_page(fragment: Option<&str>) -> Result<Option<usize>, &'static str> {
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

/// Finds the heading matching `#fragment` directly or via `slugify(fragment)`.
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

/// Builds a Markdown link from `note` to `pdf` at 1-based `page`.
#[must_use]
pub fn relative_pdf_link(
    note: &WorkspacePath,
    pdf: &WorkspacePath,
    page: usize,
    name: &str,
) -> Option<String> {
    if page == 0 {
        return None;
    }
    let relative = note.relative_path_to(Some(pdf));
    if relative.is_empty() {
        return None;
    }
    let path = encode_path(&relative);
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

/// Pane indices adjacent to `source` among `count`, right-first then left.
#[must_use]
pub fn beside_order(source: usize, count: usize) -> Vec<usize> {
    (source + 1..count)
        .chain((0..source.min(count)).rev())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_safe_and_unsafe_pdf_uris() {
        assert_eq!(
            pdf_uri_action("https://example.com/a"),
            LinkAction::OpenUrl("https://example.com/a".to_owned())
        );
        assert!(matches!(
            pdf_uri_action("javascript:alert(1)"),
            LinkAction::Refuse(_)
        ));
        assert!(matches!(
            pdf_uri_action("relative/doc.md"),
            LinkAction::Refuse(_)
        ));
    }

    #[test]
    fn parses_pdf_page_parameters_and_pane_order() {
        assert_eq!(pdf_page(Some("zoom=100&page=12")), Ok(Some(12)));
        assert_eq!(pdf_page(Some("page=0")), Err("links.reason_pdf_page"));
        assert_eq!(beside_order(1, 4), vec![2, 3, 0]);
    }
}
