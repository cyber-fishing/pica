//! Block-level HTML -> Markdown rendering: headings (anchor stripping),
//! callouts/admonitions, blockquotes, task/ordered/unordered lists, and
//! block-aware GFM tables.

use markup5ever_rcdom::{Handle, NodeData};

use super::{
    HtmlPasteError, attribute, check_depth, class_with_prefix, code_blocks, element_name,
    has_class, ignored_for_render, inlines, math_think, text_content,
};

fn block_container(name: &str) -> bool {
    matches!(
        name,
        "html"
            | "body"
            | "main"
            | "article"
            | "section"
            | "header"
            | "footer"
            | "aside"
            | "nav"
            | "div"
            | "figure"
            | "figcaption"
            | "center"
    )
}

pub(super) fn has_block_child(node: &Handle) -> bool {
    node.children.borrow().iter().any(|child| {
        element_name(child).is_some_and(|name| {
            matches!(
                name,
                "p" | "div"
                    | "section"
                    | "article"
                    | "blockquote"
                    | "pre"
                    | "table"
                    | "ul"
                    | "ol"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "hr"
                    | "details"
                    | "think"
                    | "aside"
            ) || math_think::is_katex_display(child)
                || math_think::is_mathjax_display(child)
                || math_think::is_github_display_math(child)
        })
    })
}

pub(super) fn render_block_children(
    node: &Handle,
    depth: usize,
    in_cell: bool,
) -> Result<String, HtmlPasteError> {
    render_block_children_with_lang(node, depth, in_cell, None)
}

fn render_block_children_with_lang(
    node: &Handle,
    depth: usize,
    in_cell: bool,
    parent_lang: Option<&str>,
) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let mut blocks = Vec::new();
    for child in node.children.borrow().iter() {
        if let Some(block) = render_block_with_lang(child, depth + 1, in_cell, parent_lang)? {
            let block = block.trim_matches('\n').trim_end().to_owned();
            if !block.trim().is_empty() {
                blocks.push(block);
            }
        }
    }
    Ok(blocks.join(if in_cell { "<br>" } else { "\n\n" }))
}

pub(super) fn render_block(
    node: &Handle,
    depth: usize,
    in_cell: bool,
) -> Result<Option<String>, HtmlPasteError> {
    render_block_with_lang(node, depth, in_cell, None)
}

fn render_block_with_lang(
    node: &Handle,
    depth: usize,
    in_cell: bool,
    parent_lang: Option<&str>,
) -> Result<Option<String>, HtmlPasteError> {
    check_depth(depth)?;
    let Some(name) = element_name(node) else {
        return match &node.data {
            NodeData::Text { contents } => {
                let txt = math_think::inline_text_math_aware(&contents.borrow());
                Ok((!txt.trim().is_empty()).then_some(txt))
            }
            NodeData::Document => {
                render_block_children_with_lang(node, depth, in_cell, parent_lang).map(Some)
            }
            _ => Ok(None),
        };
    };
    if ignored_for_render(node, name) {
        return Ok(None);
    }

    // Math blocks first (KaTeX display, MathJax v2/v3 display, GitHub display math)
    if math_think::is_katex_display(node)
        && let Some(tex) = math_think::extract_katex_tex(node, depth + 1)?
    {
        return Ok(Some(math_think::format_display_math(&tex)));
    }
    if math_think::is_mathjax_display(node)
        && let Some(tex) = math_think::extract_mathjax_tex(node, depth + 1)?
    {
        return Ok(Some(math_think::format_display_math(&tex)));
    }
    if math_think::is_mathjax_display_script(node) {
        let tex = super::raw_text_content(node, depth + 1)?;
        if !tex.trim().is_empty() {
            return Ok(Some(math_think::format_display_math(&tex)));
        }
        return Ok(None);
    }
    if math_think::is_github_display_math(node)
        && let Some(tex) = math_think::extract_github_math_tex(node, depth + 1)?
    {
        return Ok(Some(math_think::format_display_math(&tex)));
    }

    if code_blocks::is_vscode_pre_div(node) {
        return Ok(Some(code_blocks::render_vscode_pre_div(node, depth + 1)?));
    }
    if let Some(callout) = try_render_callout(node, name, depth)? {
        return Ok(Some(callout));
    }

    let own_lang = code_blocks::detect_language(node);
    let eff_lang = own_lang.as_deref().or(parent_lang);

    let output = match name {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = name.as_bytes()[1].saturating_sub(b'0') as usize;
            let inner = inlines::render_heading_children(node, depth + 1, in_cell)?;
            let trimmed = inner.trim();
            if trimmed.is_empty() {
                String::new()
            } else {
                format!("{} {trimmed}", "#".repeat(level))
            }
        }
        "p" => inlines::render_inline_children(node, depth + 1, in_cell)?
            .trim()
            .to_owned(),
        "br" => {
            if in_cell {
                "<br>".to_owned()
            } else {
                "  \n".to_owned()
            }
        }
        "hr" => "---".to_owned(),
        "pre" => code_blocks::render_pre_code_block(node, eff_lang, depth + 1)?,
        "think" | "details" => math_think::render_think_or_details(node, name, depth + 1)?,
        "blockquote" => {
            let content = if has_block_child(node) {
                render_block_children(node, depth + 1, false)?
            } else {
                inlines::render_inline_children(node, depth + 1, false)?
            };
            content
                .lines()
                .map(|line| {
                    if line.is_empty() {
                        ">".to_owned()
                    } else {
                        format!("> {line}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        "ul" => render_list(node, false, depth + 1)?,
        "ol" => render_list(node, true, depth + 1)?,
        "table" => {
            if code_blocks::is_github_code_table(node, depth + 1)? {
                code_blocks::render_github_code_table(node, eff_lang, depth + 1)?
            } else {
                render_table(node, depth + 1)?
            }
        }
        "div" if has_class(node, "math") && has_class(node, "display") => {
            math_think::format_display_math(&text_content(node, depth + 1)?)
        }
        "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" | "li" => {
            if has_block_child(node) {
                render_block_children_with_lang(node, depth + 1, in_cell, eff_lang)?
            } else {
                inlines::render_inline_children(node, depth + 1, in_cell)?
            }
        }
        n if block_container(n) => {
            if has_block_child(node) {
                render_block_children_with_lang(node, depth + 1, in_cell, eff_lang)?
            } else {
                inlines::render_inline_children(node, depth + 1, in_cell)?
            }
        }
        _ => inlines::render_inline(node, depth + 1, in_cell, false)?,
    };
    Ok(Some(output))
}

fn try_render_callout(
    node: &Handle,
    name: &str,
    depth: usize,
) -> Result<Option<String>, HtmlPasteError> {
    if !matches!(name, "div" | "blockquote" | "aside") {
        return Ok(None);
    }
    let kind_raw = attribute(node, "data-callout")
        .or_else(|| class_with_prefix(node, "markdown-alert-"))
        .or_else(|| class_with_prefix(node, "admonition-"))
        .or_else(|| (name == "aside" && has_class(node, "callout")).then(|| "note".to_owned()));
    let Some(raw) = kind_raw else {
        return Ok(None);
    };
    let kind = raw.trim().to_ascii_uppercase();
    if kind.is_empty() {
        return Ok(None);
    }
    let mut title = None;
    let mut body_parts = Vec::new();
    for child in node.children.borrow().iter() {
        if has_class(child, "markdown-alert-title") || has_class(child, "callout-title") {
            let t = text_content(child, depth + 1)?.trim().to_owned();
            if !t.is_empty() && !t.eq_ignore_ascii_case(&kind) {
                title = Some(t);
            }
            continue;
        }
        if let Some(b) = render_block(child, depth + 1, false)? {
            let t = b.trim();
            if !t.is_empty() {
                body_parts.push(t.to_owned());
            }
        }
    }
    Ok(Some(math_think::format_callout(
        &kind,
        title.as_deref(),
        false,
        &body_parts.join("\n\n"),
    )))
}

fn detect_task_checkbox(li: &Handle) -> Option<bool> {
    for child in li.children.borrow().iter() {
        match element_name(child) {
            Some("input")
                if attribute(child, "type").is_some_and(|t| t.eq_ignore_ascii_case("checkbox")) =>
            {
                return Some(attribute(child, "checked").is_some());
            }
            Some("p" | "label" | "span") => {
                if let Some(found) = detect_task_checkbox(child) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

fn render_list(node: &Handle, ordered: bool, depth: usize) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let start = attribute(node, "start")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1);
    let mut items = Vec::new();
    for (index, child) in node
        .children
        .borrow()
        .iter()
        .filter(|c| element_name(c) == Some("li"))
        .enumerate()
    {
        let marker = if ordered {
            format!("{}.", start.saturating_add(index))
        } else {
            "-".to_owned()
        };
        let task_prefix =
            detect_task_checkbox(child).map(|checked| if checked { "[x] " } else { "[ ] " });
        let body = render_list_item(child, depth + 1)?;
        let indent = " ".repeat(marker.len() + 1);
        let mut lines = body.trim().lines();
        let first = lines.next().unwrap_or_default();
        let mut item = format!("{marker} {}{first}", task_prefix.unwrap_or(""));
        for line in lines {
            item.push('\n');
            if !line.is_empty() {
                item.push_str(&indent);
            }
            item.push_str(line);
        }
        items.push(item);
    }
    Ok(items.join("\n"))
}

fn render_list_item(node: &Handle, depth: usize) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    enum Part {
        Block(String),
        NestedList(String),
    }
    let mut parts = Vec::new();
    let mut inline = String::new();
    let flush = |inline: &mut String, parts: &mut Vec<Part>| {
        if !inline.trim().is_empty() {
            parts.push(Part::Block(std::mem::take(inline)));
        }
    };
    for child in node.children.borrow().iter() {
        match element_name(child) {
            Some("ul") => {
                flush(&mut inline, &mut parts);
                parts.push(Part::NestedList(render_list(child, false, depth + 1)?));
            }
            Some("ol") => {
                flush(&mut inline, &mut parts);
                parts.push(Part::NestedList(render_list(child, true, depth + 1)?));
            }
            Some(
                "p" | "div" | "blockquote" | "pre" | "table" | "h1" | "h2" | "h3" | "h4" | "h5"
                | "h6" | "hr" | "details" | "think",
            ) => {
                flush(&mut inline, &mut parts);
                if let Some(block) = render_block(child, depth + 1, false)? {
                    parts.push(Part::Block(block));
                }
            }
            _ => inline.push_str(&inlines::render_inline(child, depth + 1, false, false)?),
        }
    }
    flush(&mut inline, &mut parts);
    let mut output = String::new();
    for (index, part) in parts.into_iter().enumerate() {
        if index > 0 {
            output.push('\n');
            if !matches!(&part, Part::NestedList(_)) {
                output.push('\n');
            }
        }
        match part {
            Part::Block(t) | Part::NestedList(t) => output.push_str(t.trim()),
        }
    }
    Ok(output)
}

#[derive(Clone, Copy, Default)]
enum Alignment {
    #[default]
    None,
    Left,
    Center,
    Right,
}

fn render_table(node: &Handle, depth: usize) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let mut rows = Vec::new();
    collect_rows(node, depth + 1, &mut rows)?;
    if rows.is_empty() {
        return Ok(String::new());
    }
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return Ok(String::new());
    }
    let alignments: Vec<Alignment> = rows
        .first()
        .into_iter()
        .flat_map(|row| row.iter())
        .map(|cell| {
            let align =
                attribute(cell, "align").or_else(|| super::css_style_prop(cell, "text-align"));
            match align.as_deref().map(str::trim) {
                Some(s) if s.eq_ignore_ascii_case("left") => Alignment::Left,
                Some(s) if s.eq_ignore_ascii_case("center") => Alignment::Center,
                Some(s) if s.eq_ignore_ascii_case("right") => Alignment::Right,
                _ => Alignment::None,
            }
        })
        .collect();
    let mut rendered = Vec::new();
    for row in &rows {
        let mut cells = Vec::new();
        for index in 0..columns {
            let content = match row.get(index) {
                Some(cell) if has_block_child(cell) => {
                    render_block_children(cell, depth + 1, true)?
                }
                Some(cell) => inlines::render_inline_children(cell, depth + 1, true)?,
                None => String::new(),
            };
            let cleaned = content
                .trim()
                .replace("\r\n", "<br>")
                .replace(['\r', '\n'], "<br>");
            cells.push(cleaned);
        }
        rendered.push(format!("| {} |", cells.join(" | ")));
    }
    let delimiters = (0..columns)
        .map(
            |index| match alignments.get(index).unwrap_or(&Alignment::None) {
                Alignment::None => "---",
                Alignment::Left => ":---",
                Alignment::Center => ":---:",
                Alignment::Right => "---:",
            },
        )
        .collect::<Vec<_>>()
        .join(" | ");
    rendered.insert(1, format!("| {delimiters} |"));
    Ok(rendered.join("\n"))
}

fn collect_rows(
    node: &Handle,
    depth: usize,
    rows: &mut Vec<Vec<Handle>>,
) -> Result<(), HtmlPasteError> {
    check_depth(depth)?;
    for child in node.children.borrow().iter() {
        match element_name(child) {
            Some("table") => {}
            Some("tr") => {
                let cells = child
                    .children
                    .borrow()
                    .iter()
                    .filter(|cell| matches!(element_name(cell), Some("td" | "th")))
                    .cloned()
                    .collect();
                rows.push(cells);
            }
            _ => collect_rows(child, depth + 1, rows)?,
        }
    }
    Ok(())
}
