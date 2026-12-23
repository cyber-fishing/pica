//! Bounded, Pure Sans-IO HTML & rich plain-text clipboard normalizer.
//!
//! HTML is parsed by `html5ever` (never regexes). The resulting Markdown is
//! subsequently parsed by the single `pica-markdown` CST. Active elements,
//! event attributes, styles, and unsafe URLs are discarded.

mod blocks;
mod code_blocks;
mod inlines;
mod math_think;

use html5ever::parse_document;
use html5ever::tendril::TendrilSink as _;
use markup5ever_rcdom::{Handle, NodeData};
use pica_buffer::LineEnding;

pub use math_think::normalize_plain_paste;

/// Largest accepted HTML clipboard fragment (4 MiB).
pub const MAX_HTML_BYTES: usize = 4 * 1024 * 1024;
/// Largest generated Markdown fragment (8 MiB).
pub const MAX_MARKDOWN_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_DEPTH: usize = 128;

/// Why an HTML clipboard fragment could not be normalized.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HtmlPasteError {
    /// The encoded HTML input exceeds its budget.
    #[error("HTML clipboard content exceeds the {MAX_HTML_BYTES}-byte limit")]
    InputTooLarge,
    /// The HTML element nesting is excessive.
    #[error("HTML clipboard content is nested too deeply")]
    TooDeep,
    /// The generated Markdown exceeds its budget.
    #[error("converted Markdown exceeds the {MAX_MARKDOWN_BYTES}-byte limit")]
    OutputTooLarge,
}

struct DomDropGuard(Handle);

impl Drop for DomDropGuard {
    fn drop(&mut self) {
        let mut stack = vec![self.0.clone()];
        while let Some(node) = stack.pop() {
            if let Ok(mut children) = node.children.try_borrow_mut() {
                stack.append(&mut *children);
            }
        }
    }
}

/// Converts an HTML document or fragment to canonical Pica Markdown.
///
/// Scripts, styles, comments, embedded documents, and unsafe URLs are omitted.
/// Recognizes KaTeX, MathJax v2/v3, GitHub `<math-renderer>`, `<think>` and
/// reasoning `<details>`, GitHub/VS Code code blocks, Google Docs CSS spans,
/// GFM block-rich table cells, task checkboxes, `<mark>`, and callouts.
///
/// # Errors
///
/// Returns [`HtmlPasteError`] when an input, nesting, or output budget is exceeded.
pub fn html_to_markdown(html: &str) -> Result<String, HtmlPasteError> {
    if html.len() > MAX_HTML_BYTES {
        return Err(HtmlPasteError::InputTooLarge);
    }
    let dom = parse_document(markup5ever_rcdom::RcDom::default(), Default::default()).one(html);
    let root = dom.document;
    let _drop_guard = DomDropGuard(root.clone());
    let raw = {
        let body = find_element(&root, "body").unwrap_or_else(|| root.clone());
        blocks::render_block_children(&body, 0, false)?
    };
    let markdown = limit_output(raw.trim().to_owned())?;
    Ok(markdown)
}

pub(super) fn limit_output(markdown: String) -> Result<String, HtmlPasteError> {
    if markdown.len() > MAX_MARKDOWN_BYTES {
        Err(HtmlPasteError::OutputTooLarge)
    } else {
        Ok(markdown)
    }
}

pub(super) fn check_depth(depth: usize) -> Result<(), HtmlPasteError> {
    if depth > MAX_DEPTH {
        Err(HtmlPasteError::TooDeep)
    } else {
        Ok(())
    }
}

pub(super) fn find_element(node: &Handle, wanted: &str) -> Option<Handle> {
    let mut pending = vec![(node.clone(), 0_usize)];
    while let Some((current, depth)) = pending.pop() {
        if element_name(&current) == Some(wanted) {
            return Some(current);
        }
        if depth > MAX_DEPTH {
            continue;
        }
        let children = current.children.borrow();
        for child in children.iter().rev() {
            pending.push((child.clone(), depth + 1));
        }
    }
    None
}

pub(super) fn element_name(node: &Handle) -> Option<&str> {
    match &node.data {
        NodeData::Element { name, .. } => Some(name.local.as_ref()),
        _ => None,
    }
}

pub(super) fn attribute(node: &Handle, wanted: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else {
        return None;
    };
    attrs
        .borrow()
        .iter()
        .find(|attr| (attr.name.local.as_ref() as &str).eq_ignore_ascii_case(wanted))
        .map(|attr| attr.value.to_string())
}

pub(super) fn has_class(node: &Handle, class: &str) -> bool {
    attribute(node, "class").is_some_and(|classes| {
        classes
            .split_ascii_whitespace()
            .any(|candidate| candidate == class)
    })
}

pub(super) fn class_with_prefix(node: &Handle, prefix: &str) -> Option<String> {
    attribute(node, "class").and_then(|classes| {
        classes
            .split_ascii_whitespace()
            .find_map(|c| c.strip_prefix(prefix).map(str::to_owned))
    })
}

/// Extracts a CSS declaration value (`prop: val`) from an inline `style` attribute.
pub(super) fn css_style_prop(node: &Handle, wanted_prop: &str) -> Option<String> {
    let style = attribute(node, "style")?;
    for decl in style.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case(wanted_prop) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

pub(super) fn ignored_for_render(node: &Handle, name: &str) -> bool {
    if name == "script" {
        return !math_think::is_mathjax_script(node);
    }
    if name == "input" {
        return true;
    }
    matches!(
        name,
        "head"
            | "style"
            | "template"
            | "noscript"
            | "iframe"
            | "object"
            | "embed"
            | "svg"
            | "canvas"
            | "form"
            | "button"
    )
}

pub(super) fn text_content(node: &Handle, depth: usize) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    if let Some(name) = element_name(node)
        && ignored_for_render(node, name)
    {
        return Ok(String::new());
    }
    let mut output = String::new();
    if let NodeData::Text { contents } = &node.data {
        output.push_str(&contents.borrow());
    }
    for child in node.children.borrow().iter() {
        output.push_str(&text_content(child, depth + 1)?);
    }
    Ok(output)
}

pub(super) fn raw_text_content(node: &Handle, depth: usize) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let mut output = String::new();
    if let NodeData::Text { contents } = &node.data {
        output.push_str(&contents.borrow());
    }
    for child in node.children.borrow().iter() {
        output.push_str(&raw_text_content(child, depth + 1)?);
    }
    Ok(output)
}

pub(super) fn sanitize_display_math(raw: &str) -> String {
    LineEnding::Lf
        .normalize(raw)
        .trim()
        .lines()
        .map(|line| {
            if line.trim_start().starts_with("$$") {
                line.replace("$$", "\\$\\$")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
#[path = "../html_paste_tests.rs"]
mod tests;
