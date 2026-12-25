//! Inline HTML -> Markdown rendering: KaTeX/MathJax/GitHub inline math,
//! Google Docs `<b style="font-weight:normal">` unwrapping, CSS style spans,
//! `<mark>` highlights, safe links/images, and heading anchor stripping.

use markup5ever_rcdom::{Handle, NodeData};
use pica_markdown::is_safe_url;

use super::{
    HtmlPasteError, attribute, check_depth, css_style_prop, element_name, has_class,
    ignored_for_render, math_think, raw_text_content, text_content,
};

pub(super) fn render_inline_children(
    node: &Handle,
    depth: usize,
    in_cell: bool,
) -> Result<String, HtmlPasteError> {
    render_inline_children_mode(node, depth, in_cell, false)
}

pub(super) fn render_heading_children(
    node: &Handle,
    depth: usize,
    in_cell: bool,
) -> Result<String, HtmlPasteError> {
    render_inline_children_mode(node, depth, in_cell, true)
}

fn render_inline_children_mode(
    node: &Handle,
    depth: usize,
    in_cell: bool,
    in_heading: bool,
) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let mut output = String::new();
    for child in node.children.borrow().iter() {
        output.push_str(&render_inline(child, depth + 1, in_cell, in_heading)?);
    }
    Ok(output)
}

fn is_heading_anchor_chrome(node: &Handle, in_heading: bool) -> bool {
    if !in_heading {
        return false;
    }
    if has_class(node, "anchor")
        || has_class(node, "headerlink")
        || has_class(node, "mw-editsection")
        || attribute(node, "aria-hidden").is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    false
}

pub(super) fn render_inline(
    node: &Handle,
    depth: usize,
    in_cell: bool,
    in_heading: bool,
) -> Result<String, HtmlPasteError> {
    check_depth(depth)?;
    let NodeData::Text { contents } = &node.data else {
        let Some(name) = element_name(node) else {
            return Ok(String::new());
        };
        if ignored_for_render(node, name) || is_heading_anchor_chrome(node, in_heading) {
            return Ok(String::new());
        }
        // KaTeX / MathJax / GitHub inline math
        if math_think::is_katex_display(node)
            && let Some(tex) = math_think::extract_katex_tex(node, depth + 1)?
        {
            return Ok(if in_cell {
                math_think::format_inline_math(&tex)
            } else {
                math_think::format_display_math(&tex)
            });
        }
        if math_think::is_katex_inline(node)
            && let Some(tex) = math_think::extract_katex_tex(node, depth + 1)?
        {
            return Ok(math_think::format_inline_math(&tex));
        }
        if math_think::is_mathjax_container(node)
            && let Some(tex) = math_think::extract_mathjax_tex(node, depth + 1)?
        {
            return Ok(if math_think::is_mathjax_display(node) && !in_cell {
                math_think::format_display_math(&tex)
            } else {
                math_think::format_inline_math(&tex)
            });
        }
        if math_think::is_mathjax_script(node) {
            let tex = raw_text_content(node, depth + 1)?;
            if !tex.trim().is_empty() {
                return Ok(if math_think::is_mathjax_display_script(node) && !in_cell {
                    math_think::format_display_math(&tex)
                } else {
                    math_think::format_inline_math(&tex)
                });
            }
            return Ok(String::new());
        }
        if math_think::is_github_math_renderer(node)
            && let Some(tex) = math_think::extract_github_math_tex(node, depth + 1)?
        {
            return Ok(if math_think::is_github_display_math(node) && !in_cell {
                math_think::format_display_math(&tex)
            } else {
                math_think::format_inline_math(&tex)
            });
        }

        return match name {
            "br" => Ok(if in_cell {
                "<br>".to_owned()
            } else {
                "  \n".to_owned()
            }),
            "strong" | "b" => {
                // Google Docs wraps copied fragments in `<b style="font-weight:normal;">`!
                if is_explicitly_normal_weight(node) {
                    render_inline_children_mode(node, depth + 1, in_cell, in_heading)
                } else {
                    wrap_inline(node, "**", depth + 1, in_cell, in_heading)
                }
            }
            "em" | "i" | "cite" => wrap_inline(node, "*", depth + 1, in_cell, in_heading),
            "del" | "s" | "strike" => wrap_inline(node, "~~", depth + 1, in_cell, in_heading),
            "mark" => wrap_inline(node, "==", depth + 1, in_cell, in_heading),
            "sup" => wrap_script_inline(node, "^", depth + 1, in_cell, in_heading),
            "sub" => wrap_script_inline(node, "~", depth + 1, in_cell, in_heading),
            "code" | "kbd" | "samp" => Ok(inline_code(&text_content(node, depth + 1)?)),
            "span" if has_class(node, "math") && has_class(node, "inline") => Ok(
                math_think::format_inline_math(&text_content(node, depth + 1)?),
            ),
            "span" => render_styled_span(node, depth + 1, in_cell, in_heading),
            "a" => render_link(node, depth + 1, in_cell, in_heading),
            "img" => Ok(render_image(node)),
            _ => render_inline_children_mode(node, depth + 1, in_cell, in_heading),
        };
    };
    Ok(math_think::inline_text_math_aware(&contents.borrow()))
}

fn is_explicitly_normal_weight(node: &Handle) -> bool {
    css_style_prop(node, "font-weight").is_some_and(|w| {
        let lower = w.to_ascii_lowercase();
        lower == "normal" || lower.parse::<u32>().is_ok_and(|n| n <= 400)
    })
}

fn render_styled_span(
    node: &Handle,
    depth: usize,
    in_cell: bool,
    in_heading: bool,
) -> Result<String, HtmlPasteError> {
    let is_mono = css_style_prop(node, "font-family").is_some_and(|ff| {
        let l = ff.to_ascii_lowercase();
        l.contains("monospace")
            || l.contains("consolas")
            || l.contains("menlo")
            || l.contains("courier")
    });
    if is_mono {
        let txt = text_content(node, depth + 1)?;
        if !txt.trim().is_empty() {
            return Ok(inline_code(&txt));
        }
    }
    let mut content = render_inline_children_mode(node, depth + 1, in_cell, in_heading)?;
    if content.trim().is_empty() {
        return Ok(content);
    }
    let is_bold = css_style_prop(node, "font-weight").is_some_and(|w| {
        let l = w.to_ascii_lowercase();
        l == "bold" || l == "bolder" || l.parse::<u32>().is_ok_and(|n| n >= 600)
    });
    let is_italic = css_style_prop(node, "font-style")
        .is_some_and(|s| s.eq_ignore_ascii_case("italic") || s.eq_ignore_ascii_case("oblique"));
    let is_strike = css_style_prop(node, "text-decoration")
        .or_else(|| css_style_prop(node, "text-decoration-line"))
        .is_some_and(|d| d.to_ascii_lowercase().contains("line-through"));

    if is_strike {
        content = wrap_text(&content, "~~");
    }
    if is_italic {
        content = wrap_text(&content, "*");
    }
    if is_bold {
        content = wrap_text(&content, "**");
    }
    Ok(content)
}

fn wrap_inline(
    node: &Handle,
    marker: &str,
    depth: usize,
    in_cell: bool,
    in_heading: bool,
) -> Result<String, HtmlPasteError> {
    let content = render_inline_children_mode(node, depth + 1, in_cell, in_heading)?;
    if content.trim().is_empty() {
        return Ok(content);
    }
    Ok(wrap_text(&content, marker))
}

fn wrap_script_inline(
    node: &Handle,
    marker: &str,
    depth: usize,
    in_cell: bool,
    in_heading: bool,
) -> Result<String, HtmlPasteError> {
    let content = render_inline_children_mode(node, depth + 1, in_cell, in_heading)?;
    let trimmed = content.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) || trimmed.contains(marker) {
        return Ok(content);
    }
    Ok(wrap_text(&content, marker))
}

fn wrap_text(content: &str, marker: &str) -> String {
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
    format!("{leading}{marker}{}{marker}{trailing}", content.trim())
}

pub(super) fn inline_code(code: &str) -> String {
    let code = code.replace(['\r', '\n'], " ");
    let mut run = 0usize;
    let mut max_run = 0usize;
    for ch in code.chars() {
        if ch == '`' {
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

fn render_link(
    node: &Handle,
    depth: usize,
    in_cell: bool,
    in_heading: bool,
) -> Result<String, HtmlPasteError> {
    let label = render_inline_children_mode(node, depth + 1, in_cell, in_heading)?;
    if in_heading && matches!(label.trim(), "#" | "¶" | "§" | "") {
        return Ok(String::new());
    }
    let Some(destination) = attribute(node, "href")
        .map(|url| url.trim().to_owned())
        .filter(|url| is_safe_url(url, false))
    else {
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
    let escaped_alt = escape_alt_text(&alt);
    let Some(source) = attribute(node, "src")
        .map(|url| url.trim().to_owned())
        .filter(|url| is_safe_url(url, false))
    else {
        return escaped_alt;
    };
    format!("![{escaped_alt}]({})", encode_destination(&source))
}

fn escape_alt_text(alt: &str) -> String {
    let mut out = String::with_capacity(alt.len());
    let mut saw_ws = false;
    for ch in alt.chars() {
        if ch.is_whitespace() || ch.is_control() {
            saw_ws = !out.is_empty();
            continue;
        }
        if saw_ws {
            out.push(' ');
            saw_ws = false;
        }
        match ch {
            '\\' | '[' | ']' | '<' | '>' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn encode_destination(destination: &str) -> String {
    let mut output = String::with_capacity(destination.len());
    for ch in destination.chars() {
        if (!ch.is_ascii() && !ch.is_whitespace() && !ch.is_control())
            || ch.is_ascii_alphanumeric()
            || matches!(
                ch,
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
            output.push(ch);
        } else {
            let mut bytes = [0; 4];
            for byte in ch.encode_utf8(&mut bytes).as_bytes() {
                output.push('%');
                output.push(char::from(b"0123456789ABCDEF"[(byte >> 4) as usize]));
                output.push(char::from(b"0123456789ABCDEF"[(byte & 15) as usize]));
            }
        }
    }
    output
}
