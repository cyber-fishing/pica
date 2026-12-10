//! Bounded HTML clipboard fragments to canonical Markdown.
//!
//! HTML is parsed by html5ever, never by a Markdown-looking regular expression.
//! The resulting text is subsequently parsed by the one `pica-markdown` CST.
//! Active elements, event attributes, styles and unsafe URLs are discarded.

use html5ever::parse_document;
use html5ever::tendril::TendrilSink as _;
use markup5ever_rcdom::{Handle, NodeData};
use pica_buffer::LineEnding;
use pica_markdown::is_safe_url;

/// Largest accepted HTML clipboard fragment (4 MiB).
pub const MAX_HTML_BYTES: usize = 4 * 1024 * 1024;
/// Largest generated Markdown fragment (8 MiB).
pub const MAX_MARKDOWN_BYTES: usize = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 128;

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
/// Scripts, styles, comments, embedded documents and unsafe URLs are omitted.
/// Remote `https` image references may be written, but this function performs
/// no network access; the editor's local-only preview will not fetch them.
///
/// # Errors
///
/// Returns [`HtmlPasteError`] when an input, nesting or output budget is exceeded.
pub fn html_to_markdown(html: &str) -> Result<String, HtmlPasteError> {
    if html.len() > MAX_HTML_BYTES {
        return Err(HtmlPasteError::InputTooLarge);
    }
    let dom = parse_document(markup5ever_rcdom::RcDom::default(), Default::default()).one(html);
    let root = dom.document;
    let _drop_guard = DomDropGuard(root.clone());
    let raw = {
        let body = find_element(&root, "body").unwrap_or_else(|| root.clone());
        render_block_children(&body, 0, false)?
    };
    let markdown = limit_output(raw.trim().to_owned())?;
    Ok(markdown)
}

fn limit_output(markdown: String) -> Result<String, HtmlPasteError> {
    if markdown.len() > MAX_MARKDOWN_BYTES {
        Err(HtmlPasteError::OutputTooLarge)
    } else {
        Ok(markdown)
    }
}

fn check_depth(depth: usize) -> Result<(), HtmlPasteError> {
    if depth > MAX_DEPTH {
        Err(HtmlPasteError::TooDeep)
    } else {
        Ok(())
    }
}

fn find_element(node: &Handle, wanted: &str) -> Option<Handle> {
    let mut pending = vec![(node.clone(), 0_usize)];
    while let Some((current, depth)) = pending.pop() {
        if element_name(&current) == Some(wanted) {
            return Some(current);
        }
        if depth > MAX_DEPTH {
            continue;
        }
        pending.extend(
            current
                .children
                .borrow()
                .iter()
                .cloned()
                .map(|child| (child, depth + 1)),
        );
    }
    None
}

fn element_name(node: &Handle) -> Option<&str> {
    match &node.data {
        NodeData::Element { name, .. } => Some(name.local.as_ref()),
        _ => None,
    }
}

fn attribute(node: &Handle, wanted: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else {
        return None;
    };
    attrs
        .borrow()
        .iter()
        .find(|attribute| (attribute.name.local.as_ref() as &str) == wanted)
        .map(|attribute| attribute.value.to_string())
}

fn has_class(node: &Handle, class: &str) -> bool {
    attribute(node, "class").is_some_and(|classes| {
        classes
            .split_ascii_whitespace()
            .any(|candidate| candidate == class)
    })
}

fn ignored(name: &str) -> bool {
    matches!(
        name,
        "head"
            | "script"
            | "style"
            | "template"
            | "noscript"
            | "iframe"
            | "object"
            | "embed"
            | "svg"
            | "canvas"
            | "form"
            | "input"
            | "button"
    )
}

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

fn has_block_child(node: &Handle) -> bool {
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
            )
        })
    })
}

fn render_block_children(
    node: &Handle,
    depth: usize,
    in_cell: bool,
) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let mut blocks = Vec::new();
    for child in node.children.borrow().iter() {
        if let Some(block) = render_block(child, depth + 1, in_cell)? {
            let block = block.trim_matches('\n').trim_end().to_owned();
            if !block.trim().is_empty() {
                blocks.push(block);
            }
        }
    }
    Ok(blocks.join("\n\n"))
}

fn render_block(
    node: &Handle,
    depth: usize,
    in_cell: bool,
) -> Result<Option<String>, HtmlPasteError> {
    check_depth(depth)?;
    let Some(name) = element_name(node) else {
        return match &node.data {
            NodeData::Text { contents } => {
                let text = inline_text(&contents.borrow());
                Ok((!text.trim().is_empty()).then_some(text))
            }
            NodeData::Document => render_block_children(node, depth, in_cell).map(Some),
            _ => Ok(None),
        };
    };
    if ignored(name) {
        return Ok(None);
    }
    let output = match name {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = name.as_bytes()[1].saturating_sub(b'0') as usize;
            format!(
                "{} {}",
                "#".repeat(level),
                render_inline_children(node, depth + 1, in_cell)?.trim()
            )
        }
        "p" => render_inline_children(node, depth + 1, in_cell)?
            .trim()
            .to_owned(),
        "br" => "  \n".to_owned(),
        "hr" => "---".to_owned(),
        "pre" => code_block(node, depth + 1)?,
        "blockquote" => {
            let content = if has_block_child(node) {
                render_block_children(node, depth + 1, false)?
            } else {
                render_inline_children(node, depth + 1, false)?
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
        "table" => render_table(node, depth + 1)?,
        "div" if has_class(node, "math") && has_class(node, "display") => {
            format!("$$\n{}\n$$", text_content(node, depth + 1)?.trim())
        }
        "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" | "li" => {
            // These are meaningful inside their parent renderer. Outside it,
            // retain their contents rather than dropping user text.
            if has_block_child(node) {
                render_block_children(node, depth + 1, in_cell)?
            } else {
                render_inline_children(node, depth + 1, in_cell)?
            }
        }
        name if block_container(name) => {
            if has_block_child(node) {
                render_block_children(node, depth + 1, in_cell)?
            } else {
                render_inline_children(node, depth + 1, in_cell)?
            }
        }
        _ => render_inline(node, depth + 1, in_cell)?,
    };
    Ok(Some(output))
}

fn render_inline_children(
    node: &Handle,
    depth: usize,
    in_cell: bool,
) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let mut output = String::new();
    for child in node.children.borrow().iter() {
        output.push_str(&render_inline(child, depth + 1, in_cell)?);
    }
    Ok(output)
}

fn render_inline(node: &Handle, depth: usize, in_cell: bool) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let NodeData::Text { contents } = &node.data else {
        let Some(name) = element_name(node) else {
            return Ok(String::new());
        };
        if ignored(name) {
            return Ok(String::new());
        }
        return match name {
            "br" => Ok(if in_cell {
                "<br>".to_owned()
            } else {
                "  \n".to_owned()
            }),
            "strong" | "b" => wrap_inline(node, "**", depth + 1, in_cell),
            "em" | "i" | "cite" => wrap_inline(node, "*", depth + 1, in_cell),
            "del" | "s" | "strike" => wrap_inline(node, "~~", depth + 1, in_cell),
            "code" | "kbd" | "samp" => Ok(inline_code(&text_content(node, depth + 1)?)),
            "span" if has_class(node, "math") && has_class(node, "inline") => {
                Ok(format!("${}$", text_content(node, depth + 1)?.trim()))
            }
            "a" => render_link(node, depth + 1, in_cell),
            "img" => Ok(render_image(node)),
            _ => render_inline_children(node, depth + 1, in_cell),
        };
    };
    Ok(inline_text(&contents.borrow()))
}

fn wrap_inline(
    node: &Handle,
    marker: &str,
    depth: usize,
    in_cell: bool,
) -> Result<String, HtmlPasteError> {
    let content = render_inline_children(node, depth + 1, in_cell)?;
    if content.trim().is_empty() {
        return Ok(content);
    }
    let leading = if content.chars().next().is_some_and(char::is_whitespace) {
        " "
    } else {
        ""
    };
    let trailing = if content.chars().last().is_some_and(char::is_whitespace) {
        " "
    } else {
        ""
    };
    Ok(format!(
        "{leading}{marker}{}{marker}{trailing}",
        content.trim()
    ))
}

fn inline_text(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut whitespace = false;
    for character in text.chars() {
        if character.is_whitespace() {
            whitespace = true;
            continue;
        }
        if whitespace && (output.is_empty() || !output.ends_with(char::is_whitespace)) {
            output.push(' ');
        }
        whitespace = false;
        match character {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' => {
                output.push('\\');
                output.push(character);
            }
            '|' => output.push_str("\\|"),
            _ => output.push(character),
        }
    }
    if whitespace {
        output.push(' ');
    }
    output
}

fn inline_code(code: &str) -> String {
    let code = code.replace(['\r', '\n'], " ");
    // Count actual runs so a code span always parses back unambiguously.
    let mut run = 0;
    let mut max_run = 0;
    for character in code.chars() {
        if character == '`' {
            run += 1;
            max_run = max_run.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat((max_run + 1).max(1));
    let padding = if code.starts_with('`') || code.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{padding}{code}{padding}{fence}")
}

fn render_link(node: &Handle, depth: usize, in_cell: bool) -> Result<String, HtmlPasteError> {
    let label = render_inline_children(node, depth + 1, in_cell)?;
    let Some(destination) = attribute(node, "href").filter(|url| is_safe_url(url, false)) else {
        return Ok(label);
    };
    if label.trim().is_empty() {
        return Ok(String::new());
    }
    Ok(format!(
        "[{}]({})",
        label.trim(),
        encode_destination(&destination)
    ))
}

fn render_image(node: &Handle) -> String {
    let alt = attribute(node, "alt").unwrap_or_default();
    let escaped_alt = alt
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]");
    let Some(source) = attribute(node, "src").filter(|url| is_safe_url(url, false)) else {
        return escaped_alt;
    };
    format!("![{escaped_alt}]({})", encode_destination(&source))
}

fn encode_destination(destination: &str) -> String {
    let mut output = String::with_capacity(destination.len());
    for character in destination.chars() {
        if !character.is_ascii()
            || character.is_ascii_alphanumeric()
            || matches!(
                character,
                '/' | ':'
                    | '-'
                    | '.'
                    | '_'
                    | '~'
                    | '#'
                    | '?'
                    | '&'
                    | '='
                    | '+'
                    | '%'
                    | '@'
                    | ';'
                    | ','
            )
        {
            output.push(character);
        } else {
            let mut bytes = [0; 4];
            for byte in character.encode_utf8(&mut bytes).as_bytes() {
                output.push('%');
                output.push(char::from(b"0123456789ABCDEF"[(byte >> 4) as usize]));
                output.push(char::from(b"0123456789ABCDEF"[(byte & 15) as usize]));
            }
        }
    }
    output
}

fn text_content(node: &Handle, depth: usize) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    if element_name(node).is_some_and(ignored) {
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

fn code_block(node: &Handle, depth: usize) -> Result<String, HtmlPasteError> {
    let code = node
        .children
        .borrow()
        .iter()
        .find(|child| element_name(child) == Some("code"))
        .cloned();
    let body = LineEnding::Lf.normalize(&text_content(code.as_ref().unwrap_or(node), depth + 1)?);
    let body = body.strip_prefix('\n').unwrap_or(&body);
    let body = body.strip_suffix('\n').unwrap_or(body);
    let language = code
        .as_ref()
        .and_then(|code| attribute(code, "class"))
        .and_then(|classes| {
            classes
                .split_ascii_whitespace()
                .find_map(|class| class.strip_prefix("language-").map(str::to_owned))
        })
        .unwrap_or_default();
    let mut run = 0;
    let mut max_run = 0;
    for character in body.chars() {
        if character == '`' {
            run += 1;
            max_run = max_run.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat((max_run + 1).max(3));
    Ok(format!("{fence}{language}\n{body}\n{fence}"))
}

fn render_list(node: &Handle, ordered: bool, depth: usize) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let start = attribute(node, "start")
        .and_then(|start| start.parse::<usize>().ok())
        .unwrap_or(1);
    let mut items = Vec::new();
    for (index, child) in node
        .children
        .borrow()
        .iter()
        .filter(|child| element_name(child) == Some("li"))
        .enumerate()
    {
        let marker = if ordered {
            format!("{}.", start.saturating_add(index))
        } else {
            "-".to_owned()
        };
        let body = render_list_item(child, depth + 1)?;
        let indent = " ".repeat(marker.len() + 1);
        let mut lines = body.trim().lines();
        let first = lines.next().unwrap_or_default();
        let mut item = format!("{marker} {first}");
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

/// Renders a list item without inserting a paragraph-sized gap before a nested
/// list. Ordinary sibling blocks still retain their blank-line separation.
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
                | "h6" | "hr",
            ) => {
                flush(&mut inline, &mut parts);
                if let Some(block) = render_block(child, depth + 1, false)? {
                    parts.push(Part::Block(block));
                }
            }
            _ => inline.push_str(&render_inline(child, depth + 1, false)?),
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
            Part::Block(text) | Part::NestedList(text) => output.push_str(text.trim()),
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
        .map(|cell| match attribute(cell, "align").as_deref() {
            Some("left") => Alignment::Left,
            Some("center") => Alignment::Center,
            Some("right") => Alignment::Right,
            _ => Alignment::None,
        })
        .collect();
    let mut rendered = Vec::new();
    for row in &rows {
        let mut cells = Vec::new();
        for index in 0..columns {
            let content = match row.get(index) {
                Some(cell) => render_inline_children(cell, depth + 1, true)?,
                None => String::new(),
            };
            cells.push(content.trim().replace(['\r', '\n'], "<br>"));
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

#[cfg(test)]
mod tests {
    use pica_markdown::{DialectFlags, HtmlOptions, SyntaxTree, render_html};

    use super::*;

    fn render(markdown: &str) -> String {
        let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
        render_html(&tree, markdown, HtmlOptions::default())
    }

    #[test]
    fn cjk_emoji_tables_links_and_math_survive_an_html_round_trip() {
        let source = concat!(
            "## 标题 🙂\n\n",
            "一段 **粗体**、*强调*、`代码` 与 $x+y$。\n\n",
            "[链接](https://example.com/a%20b)\n\n",
            "| 名称 | 数量 |\n",
            "| :--- | ---: |\n",
            "| 茶 🍵 | **两杯** |\n\n",
            "$$\nx_1 + x_2\n$$\n",
        );
        let html = render(source);
        let markdown = html_to_markdown(&html).expect("Markdown");
        assert_eq!(render(&markdown), html, "{markdown}");
    }

    #[test]
    fn lists_code_and_escapes_are_canonical_markdown() {
        let html = concat!(
            "<ul><li>一 🙂</li><li>two<ul><li>nested</li></ul></li></ul>",
            "<ol start='3'><li>third</li></ol>",
            "<pre><code class='language-rust'>fn main() {\n  println!(\"界\");\n}</code></pre>",
            "<p>a | b &lt;script&gt; [x]</p>",
        );
        let markdown = html_to_markdown(html).expect("Markdown");
        assert!(
            markdown.contains("- 一 🙂\n- two\n  - nested"),
            "{markdown}"
        );
        assert!(markdown.contains("3. third"), "{markdown}");
        assert!(markdown.contains("```rust\nfn main()"), "{markdown}");
        assert!(
            markdown.contains("a \\| b \\<script\\> \\[x\\]"),
            "{markdown}"
        );
    }

    #[test]
    fn active_content_and_unsafe_urls_do_not_reach_markdown() {
        let markdown = html_to_markdown(concat!(
            "<script>alert(1)</script><style>body{}</style>",
            "<p onclick='alert(1)'>safe <a href='javascript:alert(1)'>label</a> ",
            "<img src='file:///etc/passwd' alt='secret'></p>",
        ))
        .expect("Markdown");
        assert_eq!(markdown, "safe label secret");
    }

    #[test]
    fn excessive_input_nesting_and_output_are_rejected() {
        assert_eq!(
            html_to_markdown(&"x".repeat(MAX_HTML_BYTES + 1)),
            Err(HtmlPasteError::InputTooLarge)
        );
        let nested = format!(
            "{}{}",
            "<div>".repeat(MAX_DEPTH + 2),
            "</div>".repeat(MAX_DEPTH + 2)
        );
        assert_eq!(html_to_markdown(&nested), Err(HtmlPasteError::TooDeep));
        let extreme_nested = format!("{}{}", "<div>".repeat(15_000), "</div>".repeat(15_000));
        assert_eq!(
            html_to_markdown(&extreme_nested),
            Err(HtmlPasteError::TooDeep)
        );
        assert_eq!(
            limit_output("x".repeat(MAX_MARKDOWN_BYTES + 1)),
            Err(HtmlPasteError::OutputTooLarge)
        );
    }
}
