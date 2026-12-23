//! KaTeX, MathJax v2/v3, GitHub `<math-renderer>`, `<think>` / reasoning
//! `<details>`, math-preserving inline escaping, and plain-text paste
//! normalization (`\[...\]`/`\(...\)` + Codex TUI box-gutter stripping).

use markup5ever_rcdom::Handle;

use super::{
    HtmlPasteError, attribute, blocks, check_depth, element_name, find_element, has_class,
    raw_text_content, sanitize_display_math, text_content,
};

pub(super) fn is_katex_display(node: &Handle) -> bool {
    has_class(node, "katex-display")
}

pub(super) fn is_katex_inline(node: &Handle) -> bool {
    has_class(node, "katex") && !is_katex_display(node)
}

pub(super) fn extract_katex_tex(
    node: &Handle,
    depth: usize,
) -> Result<Option<String>, HtmlPasteError> {
    check_depth(depth)?;
    if let Some(tex) = find_tex_annotation(node, depth)? {
        return Ok(Some(tex));
    }
    Ok(None)
}

pub(super) fn is_mathjax_script(node: &Handle) -> bool {
    element_name(node) == Some("script")
        && attribute(node, "type").is_some_and(|t| t.to_ascii_lowercase().starts_with("math/tex"))
}

pub(super) fn is_mathjax_display_script(node: &Handle) -> bool {
    is_mathjax_script(node)
        && attribute(node, "type").is_some_and(|t| t.to_ascii_lowercase().contains("display"))
}

pub(super) fn is_mathjax_container(node: &Handle) -> bool {
    element_name(node) == Some("mjx-container")
}

pub(super) fn is_mathjax_display(node: &Handle) -> bool {
    is_mathjax_container(node)
        && (attribute(node, "display")
            .is_some_and(|v| v.eq_ignore_ascii_case("true") || v.is_empty())
            || has_class(node, "MJXc-display"))
}

pub(super) fn extract_mathjax_tex(
    node: &Handle,
    depth: usize,
) -> Result<Option<String>, HtmlPasteError> {
    check_depth(depth)?;
    if let Some(tex) = attribute(node, "data-latex").or_else(|| attribute(node, "data-tex")) {
        let t = tex.trim();
        if !t.is_empty() {
            return Ok(Some(t.to_owned()));
        }
    }
    if let Some(tex) = find_tex_annotation(node, depth)? {
        return Ok(Some(tex));
    }
    if let Some(label) = attribute(node, "aria-label") {
        let t = label.trim();
        if !t.is_empty() {
            return Ok(Some(t.to_owned()));
        }
    }
    if let Some(mml) = find_element(node, "mjx-assistive-mml") {
        let txt = raw_text_content(&mml, depth + 1)?;
        let t = txt.trim();
        if !t.is_empty() {
            return Ok(Some(t.to_owned()));
        }
    }
    let raw = raw_text_content(node, depth + 1)?;
    let t = raw.trim();
    Ok((!t.is_empty()).then(|| t.to_owned()))
}

pub(super) fn is_github_math_renderer(node: &Handle) -> bool {
    element_name(node) == Some("math-renderer")
}

pub(super) fn is_github_display_math(node: &Handle) -> bool {
    is_github_math_renderer(node)
        && (has_class(node, "js-display-math")
            || attribute(node, "display").is_some_and(|v| v.eq_ignore_ascii_case("true")))
}

pub(super) fn extract_github_math_tex(
    node: &Handle,
    depth: usize,
) -> Result<Option<String>, HtmlPasteError> {
    check_depth(depth)?;
    if let Some(tex) = find_tex_annotation(node, depth)? {
        return Ok(Some(tex));
    }
    let raw = raw_text_content(node, depth + 1)?;
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("$$")
        .and_then(|s| s.strip_suffix("$$"))
        .or_else(|| trimmed.strip_prefix('$').and_then(|s| s.strip_suffix('$')))
        .unwrap_or(trimmed)
        .trim();
    Ok((!stripped.is_empty()).then(|| stripped.to_owned()))
}

fn find_tex_annotation(node: &Handle, depth: usize) -> Result<Option<String>, HtmlPasteError> {
    check_depth(depth)?;
    if element_name(node) == Some("annotation") {
        let enc = attribute(node, "encoding").unwrap_or_default();
        if enc.is_empty() || enc.to_ascii_lowercase().contains("tex") {
            let txt = raw_text_content(node, depth + 1)?;
            let trimmed = txt.trim();
            if !trimmed.is_empty() {
                return Ok(Some(trimmed.to_owned()));
            }
        }
    }
    for child in node.children.borrow().iter() {
        if let Some(found) = find_tex_annotation(child, depth + 1)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

pub(super) fn format_display_math(tex: &str) -> String {
    let body = sanitize_display_math(tex);
    format!("$$\n{body}\n$$")
}

pub(super) fn format_inline_math(tex: &str) -> String {
    let single = tex.trim().replace(['\r', '\n'], " ");
    format!("${single}$")
}

/// Renders `<think>` or reasoning `<details>` as collapsed `> [!THINK]- <Title>`
/// callouts, and ordinary `<details>` cleanly as structured Markdown blocks.
pub(super) fn render_think_or_details(
    node: &Handle,
    name: &str,
    depth: usize,
) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    if name == "think" {
        let body = blocks::render_block_children(node, depth + 1, false)?;
        return Ok(format_callout("THINK", Some("Thinking"), true, &body));
    }
    let mut summary_text = String::new();
    let mut body_parts = Vec::new();
    for child in node.children.borrow().iter() {
        if element_name(child) == Some("summary") {
            summary_text = text_content(child, depth + 1)?.trim().to_owned();
        } else if let Some(b) = blocks::render_block(child, depth + 1, false)? {
            let t = b.trim();
            if !t.is_empty() {
                body_parts.push(t.to_owned());
            }
        }
    }
    let body = body_parts.join("\n\n");
    if is_reasoning_title(&summary_text) {
        let title = if summary_text.is_empty() {
            "Thinking"
        } else {
            summary_text.as_str()
        };
        return Ok(format_callout("THINK", Some(title), true, &body));
    }
    if summary_text.is_empty() {
        Ok(body)
    } else if body.is_empty() {
        Ok(format!("**{summary_text}**"))
    } else {
        Ok(format_callout("NOTE", Some(&summary_text), true, &body))
    }
}

fn is_reasoning_title(title: &str) -> bool {
    let lower = title.to_ascii_lowercase();
    lower.contains("thought")
        || lower.contains("thinking")
        || lower.contains("reasoning")
        || title.contains("思考")
        || title.contains("推理")
}

pub(super) fn format_callout(
    kind: &str,
    title: Option<&str>,
    collapsed: bool,
    body: &str,
) -> String {
    let fold = if collapsed { "-" } else { "" };
    let header = match title.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => format!("> [!{kind}]{fold} {t}"),
        None => format!("> [!{kind}]{fold}"),
    };
    let mut out = header;
    for line in body.trim().lines() {
        out.push('\n');
        if line.is_empty() {
            out.push('>');
        } else {
            out.push_str("> ");
            out.push_str(line);
        }
    }
    out
}

/// Normalizes plain-text clipboard input before pasting into Markdown prose:
/// 1. Strips uniform Codex / terminal TUI left box gutters (`│ `, `┃ `, `╎ `)
///    when >= 2 consecutive non-empty lines share the same prefix.
/// 2. Converts LaTeX `\[ ... \]` -> `$$\n...\n$$` and `\( ... \)` -> `$...$`
///    outside fenced code blocks and inline code spans.
#[must_use]
pub fn normalize_plain_paste(raw: &str) -> String {
    let unguttered = strip_tui_gutters(raw);
    convert_latex_brackets_outside_code(&unguttered)
}

fn tui_gutter_prefix(line: &str) -> Option<(&'static str, &str)> {
    for prefix in ["│ ", "┃ ", "╎ ", "│", "┃", "╎"] {
        if let Some(rest) = line.strip_prefix(prefix) {
            return Some((prefix, rest));
        }
    }
    None
}

fn strip_tui_gutters(raw: &str) -> String {
    let lines: Vec<&str> = raw.split('\n').collect();
    if lines.len() < 2 {
        return raw.to_owned();
    }
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0usize;
    let mut in_fence = false;
    while i < lines.len() {
        let trimmed = lines[i].trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            out.push(lines[i].to_owned());
            i += 1;
            continue;
        }
        if !in_fence && tui_gutter_prefix(lines[i]).is_some() {
            let start = i;
            while i < lines.len() && tui_gutter_prefix(lines[i]).is_some() {
                i += 1;
            }
            if i - start >= 2 {
                for line in &lines[start..i] {
                    let (_, rest) = tui_gutter_prefix(line).unwrap_or(("", *line));
                    let clean = rest
                        .strip_suffix(" │")
                        .or_else(|| rest.strip_suffix(" ┃"))
                        .unwrap_or(rest);
                    out.push(clean.to_owned());
                }
            } else {
                for line in &lines[start..i] {
                    out.push((*line).to_owned());
                }
            }
        } else {
            out.push(lines[i].to_owned());
            i += 1;
        }
    }
    out.join("\n")
}

fn convert_latex_brackets_outside_code(input: &str) -> String {
    if !input.contains("\\(") && !input.contains("\\[") {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len() + 8);
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut at_line_start = true;
    let mut in_fence = false;
    let mut in_code_ticks = 0usize;

    while i < len {
        if at_line_start && in_code_ticks == 0 {
            let rest = &input[i..];
            let trimmed = rest.trim_start_matches([' ', '\t']);
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                in_fence = !in_fence;
                let nl = rest.find('\n').map_or(len, |p| i + p + 1);
                out.push_str(&input[i..nl]);
                i = nl;
                at_line_start = true;
                continue;
            }
        }
        if in_fence {
            let Some(ch) = input[i..].chars().next() else {
                break;
            };
            out.push(ch);
            at_line_start = ch == '\n';
            i += ch.len_utf8();
            continue;
        }
        if bytes[i] == b'`' {
            let start = i;
            while i < len && bytes[i] == b'`' {
                i += 1;
            }
            let count = i - start;
            if in_code_ticks == 0 {
                in_code_ticks = count;
            } else if in_code_ticks == count {
                in_code_ticks = 0;
            }
            out.push_str(&input[start..i]);
            at_line_start = false;
            continue;
        }
        if in_code_ticks == 0 && i + 1 < len && bytes[i] == b'\\' {
            if bytes[i + 1] == b'['
                && let Some(rel_end) = input[i + 2..].find("\\]")
            {
                let inner = input[i + 2..i + 2 + rel_end].trim();
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("$$\n");
                out.push_str(inner);
                out.push_str("\n$$");
                i = i + 2 + rel_end + 2;
                at_line_start = false;
                continue;
            }
            if bytes[i + 1] == b'('
                && let Some(rel_end) = input[i + 2..].find("\\)")
            {
                let inner = input[i + 2..i + 2 + rel_end].trim();
                if !inner.is_empty() && !inner.contains('\n') {
                    out.push('$');
                    out.push_str(inner);
                    out.push('$');
                    i = i + 2 + rel_end + 2;
                    at_line_start = false;
                    continue;
                }
            }
        }
        let Some(ch) = input[i..].chars().next() else {
            break;
        };
        out.push(ch);
        at_line_start = ch == '\n';
        i += ch.len_utf8();
    }
    out
}

/// Escapes Markdown syntax in plain HTML text runs while preserving already
/// delimited `$...$`, `$$...$$`, `\(...\)`, and `\[...\]` LaTeX expressions
/// verbatim so `_`, `*`, and `\` inside formulas are never corrupted.
pub(super) fn inline_text_math_aware(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut whitespace = false;

    let flush_ws = |out: &mut String, ws: &mut bool| {
        if *ws && (out.is_empty() || !out.ends_with(char::is_whitespace)) {
            out.push(' ');
        }
        *ws = false;
    };

    while i < len {
        // Check `$$...$$`
        if i + 1 < len
            && bytes[i] == b'$'
            && bytes[i + 1] == b'$'
            && let Some(rel) = text[i + 2..].find("$$")
        {
            let inner = text[i + 2..i + 2 + rel].trim();
            if !inner.is_empty() {
                flush_ws(&mut out, &mut whitespace);
                out.push_str("$$");
                out.push_str(inner);
                out.push_str("$$");
                i += 2 + rel + 2;
                continue;
            }
        }
        // Check `$...$` (inline math: non-space after opening `$`, non-space before closing `$`, not currency `$5`)
        if bytes[i] == b'$'
            && i + 1 < len
            && !bytes[i + 1].is_ascii_whitespace()
            && bytes[i + 1] != b'$'
            && let Some(rel) = find_closing_single_dollar(&text[i + 1..])
        {
            let inner = &text[i + 1..i + 1 + rel];
            if looks_like_inline_math(inner) {
                flush_ws(&mut out, &mut whitespace);
                out.push('$');
                out.push_str(inner);
                out.push('$');
                i += 1 + rel + 1;
                continue;
            }
        }
        // Check `\[...\]` and `\(...\)`
        if bytes[i] == b'\\' && i + 1 < len {
            if bytes[i + 1] == b'['
                && let Some(rel) = text[i + 2..].find("\\]")
            {
                let inner = text[i + 2..i + 2 + rel].trim();
                flush_ws(&mut out, &mut whitespace);
                out.push_str("$$\n");
                out.push_str(inner);
                out.push_str("\n$$");
                i += 2 + rel + 2;
                continue;
            }
            if bytes[i + 1] == b'('
                && let Some(rel) = text[i + 2..].find("\\)")
            {
                let inner = text[i + 2..i + 2 + rel].trim();
                if !inner.is_empty() {
                    flush_ws(&mut out, &mut whitespace);
                    out.push('$');
                    out.push_str(inner);
                    out.push('$');
                    i += 2 + rel + 2;
                    continue;
                }
            }
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        i += ch.len_utf8();
        if ch.is_whitespace() {
            whitespace = true;
            continue;
        }
        flush_ws(&mut out, &mut whitespace);
        match ch {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' => {
                out.push('\\');
                out.push(ch);
            }
            '|' => out.push_str("\\|"),
            _ => out.push(ch),
        }
    }
    if whitespace {
        out.push(' ');
    }
    out
}

fn find_closing_single_dollar(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut j = 0usize;
    while j < bytes.len() {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            j += 2;
            continue;
        }
        if bytes[j] == b'\n' {
            return None;
        }
        if bytes[j] == b'$' {
            if j > 0 && !bytes[j - 1].is_ascii_whitespace() {
                return Some(j);
            }
            return None;
        }
        j += 1;
    }
    None
}

fn looks_like_inline_math(inner: &str) -> bool {
    if inner.is_empty() {
        return false;
    }
    // Reject obvious currency ranges like "$5 and $10" (starts with digit + space).
    if inner.as_bytes()[0].is_ascii_digit() && inner.contains(' ') {
        return false;
    }
    inner.contains('\\')
        || inner.contains('_')
        || inner.contains('^')
        || inner.contains('=')
        || inner.contains('+')
        || inner.contains('-')
        || inner.len() <= 24
}
