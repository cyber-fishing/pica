//! Deep `<pre>` code-block extraction, GitHub `blob-num`/`blob-code` table
//! stripping, and VS Code / Monaco `white-space: pre` clipboard block recovery.

use markup5ever_rcdom::{Handle, NodeData};
use pica_buffer::LineEnding;

use super::{
    HtmlPasteError, attribute, check_depth, class_with_prefix, css_style_prop, element_name,
    find_element, has_class, text_content,
};

/// Formats `body` into a fenced Markdown code block with a fence longer than
/// any backtick run inside `body`.
pub(super) fn format_fenced_code(language: &str, body: &str) -> String {
    let clean_lang: String = language
        .trim()
        .chars()
        .filter(|ch| !ch.is_control() && !ch.is_whitespace() && *ch != '`' && *ch != '~')
        .collect();
    let norm = LineEnding::Lf.normalize(body);
    let body = norm.strip_prefix('\n').unwrap_or(&norm);
    let body = body.strip_suffix('\n').unwrap_or(body);
    let mut run = 0usize;
    let mut max_run = 0usize;
    for ch in body.chars() {
        if ch == '`' {
            run += 1;
            max_run = max_run.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat((max_run + 1).max(3));
    format!("{fence}{clean_lang}\n{body}\n{fence}")
}

/// Detects language from `language-*`, `lang-*`, `highlight-source-*`,
/// `data-lang`, or `data-language` attributes on `node`.
pub(super) fn detect_language(node: &Handle) -> Option<String> {
    if let Some(lang) = attribute(node, "data-lang")
        .or_else(|| attribute(node, "data-language"))
        .or_else(|| attribute(node, "data-code-language"))
    {
        let t = lang.trim();
        if !t.is_empty() {
            return Some(t.to_owned());
        }
    }
    for prefix in ["language-", "lang-", "highlight-source-", "brush:"] {
        if let Some(found) = class_with_prefix(node, prefix)
            && !found.is_empty()
        {
            return Some(found);
        }
    }
    None
}

/// Extracts a fenced code block from `<pre>` (including deeply nested wrappers
/// such as `<pre><div><code class="language-rs">...</code></div></pre>`).
pub(super) fn render_pre_code_block(
    node: &Handle,
    parent_lang: Option<&str>,
    depth: usize,
) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let code = find_element(node, "code");
    let target = code.as_ref().unwrap_or(node);
    let body = extract_code_text_with_breaks(target, depth + 1)?;
    let lang = code
        .as_ref()
        .and_then(detect_language)
        .or_else(|| detect_language(node))
        .or_else(|| parent_lang.map(str::to_owned))
        .unwrap_or_default();
    Ok(format_fenced_code(&lang, &body))
}

fn extract_code_text_with_breaks(node: &Handle, depth: usize) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    if let NodeData::Text { contents } = &node.data {
        return Ok(contents.borrow().to_string());
    }
    let name = element_name(node);
    if name == Some("br") {
        return Ok("\n".to_owned());
    }
    let mut out = String::new();
    let children = node.children.borrow();
    for (idx, child) in children.iter().enumerate() {
        let is_line_div = element_name(child) == Some("div");
        if is_line_div && idx > 0 && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&extract_code_text_with_breaks(child, depth + 1)?);
    }
    Ok(out)
}

/// Returns `true` when `<table>` is a GitHub / GitLab diff/blob code table
/// containing `.blob-code` or `.js-file-line` cells alongside `.blob-num` gutters.
pub(super) fn is_github_code_table(node: &Handle, depth: usize) -> Result<bool, HtmlPasteError> {
    check_depth(depth)?;
    let mut found = false;
    scan_for_blob_code(node, depth, &mut found)?;
    Ok(found)
}

fn scan_for_blob_code(node: &Handle, depth: usize, found: &mut bool) -> Result<(), HtmlPasteError> {
    check_depth(depth)?;
    if *found {
        return Ok(());
    }
    if element_name(node) == Some("td")
        && (has_class(node, "blob-code")
            || has_class(node, "blob-code-inner")
            || has_class(node, "js-file-line"))
    {
        *found = true;
        return Ok(());
    }
    for child in node.children.borrow().iter() {
        if element_name(child) != Some("table") {
            scan_for_blob_code(child, depth + 1, found)?;
        }
    }
    Ok(())
}

pub(super) fn render_github_code_table(
    node: &Handle,
    parent_lang: Option<&str>,
    depth: usize,
) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let mut lines = Vec::new();
    collect_github_code_lines(node, depth + 1, &mut lines)?;
    let lang = detect_language(node)
        .or_else(|| parent_lang.map(str::to_owned))
        .unwrap_or_default();
    Ok(format_fenced_code(&lang, &lines.join("\n")))
}

fn collect_github_code_lines(
    node: &Handle,
    depth: usize,
    lines: &mut Vec<String>,
) -> Result<(), HtmlPasteError> {
    check_depth(depth)?;
    for child in node.children.borrow().iter() {
        match element_name(child) {
            Some("table") => {}
            Some("tr") => {
                let mut line_buf = String::new();
                for cell in child.children.borrow().iter() {
                    if element_name(cell) == Some("td") && !has_class(cell, "blob-num") {
                        line_buf.push_str(&text_content(cell, depth + 1)?);
                    }
                }
                let trimmed_eol = line_buf.trim_end_matches(['\r', '\n']);
                lines.push(trimmed_eol.to_owned());
            }
            _ => collect_github_code_lines(child, depth + 1, lines)?,
        }
    }
    Ok(())
}

/// Returns `true` for VS Code / Monaco HTML clipboard roots (`<div style="...white-space: pre...">`).
pub(super) fn is_vscode_pre_div(node: &Handle) -> bool {
    if element_name(node) != Some("div") {
        return false;
    }
    let Some(ws) = css_style_prop(node, "white-space") else {
        return false;
    };
    if !ws.to_ascii_lowercase().starts_with("pre") {
        return false;
    }
    css_style_prop(node, "font-family").is_some_and(|ff| {
        let lower = ff.to_ascii_lowercase();
        lower.contains("mono")
            || lower.contains("consolas")
            || lower.contains("menlo")
            || lower.contains("courier")
            || lower.contains("fira")
            || lower.contains("jetbrains")
            || lower.contains("sf mono")
    })
}

pub(super) fn render_vscode_pre_div(node: &Handle, depth: usize) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let mut lines = Vec::new();
    let mut saw_div_child = false;
    for child in node.children.borrow().iter() {
        if element_name(child) == Some("div") {
            saw_div_child = true;
            let raw = extract_code_text_with_breaks(child, depth + 1)?;
            lines.push(raw.trim_end_matches(['\r', '\n']).replace('\u{00A0}', " "));
        }
    }
    let body = if saw_div_child {
        lines.join("\n")
    } else {
        extract_code_text_with_breaks(node, depth + 1)?.replace('\u{00A0}', " ")
    };
    let lang = detect_language(node).unwrap_or_default();
    Ok(format_fenced_code(&lang, &body))
}
