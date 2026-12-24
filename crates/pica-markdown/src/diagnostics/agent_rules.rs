//! Per-block Agent-pitfall diagnostic rules (`VMD009` inline math boundary
//! whitespace / fullwidth punctuation, `VMD106` host absolute local path leaks).

use pica_buffer::{BufferOffset, TextEdit, TextSource};

use super::facts::Ctx;
use super::{CodeAction, CodeActionKind, Diagnostic, DiagnosticCode};
use crate::cst::{child_of_kind, link_target, text_without_prefixes};
use crate::red::{RedElement, RedNode};
use crate::syntax_kind::{SyntaxKind, TokenKind};
use crate::unescape;

/// Scans literal sibling elements for single-dollar `$ ... $` pairs that failed
/// to parse as `InlineMath` because of leading or trailing whitespace (e.g.
/// `$ x + y $`, `$ x$`, `$x $`). Returns the element indices of any `DollarRun`
/// tokens claimed by a detected spaced-math pair so `VMD004` does not double-report them.
pub(super) fn scan_spaced_inline_math<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    elements: &[RedElement],
    out: &mut Vec<Diagnostic>,
) -> Vec<usize> {
    if !ctx.tree.dialect().math {
        return Vec::new();
    }
    let dollar_indices: Vec<usize> = elements
        .iter()
        .enumerate()
        .filter_map(|(idx, el)| match el {
            RedElement::Token(tok)
                if tok.kind() == TokenKind::DollarRun
                    && BufferOffset::range_len(&tok.range()) == 1 =>
            {
                Some(idx)
            }
            _ => None,
        })
        .collect();
    let mut claimed = Vec::new();
    let mut i = 0usize;
    while i + 1 < dollar_indices.len() {
        let open_idx = dollar_indices[i];
        let close_idx = dollar_indices[i + 1];
        let open_range = elements[open_idx].range();
        let close_range = elements[close_idx].range();
        let body_range = open_range.end..close_range.start;
        let raw_body = ctx.source.slice(body_range.clone()).into_owned();
        if !raw_body.contains('\n') && !raw_body.contains('\r') {
            let has_lead = raw_body.starts_with([' ', '\t']);
            let has_trail = raw_body.ends_with([' ', '\t']);
            let trimmed = raw_body.trim();
            if (has_lead || has_trail) && !trimmed.is_empty() && looks_like_spaced_math(trimmed) {
                let (normalized, had_fullwidth) = normalize_fullwidth_math(trimmed);
                let (kind, message) = if had_fullwidth {
                    (
                        "both",
                        "Inline math has boundary whitespace and fullwidth punctuation",
                    )
                } else {
                    (
                        "boundary_whitespace",
                        "Inline math should not have leading or trailing spaces inside `$...$`",
                    )
                };
                let replacement = if had_fullwidth {
                    normalized
                } else {
                    trimmed.to_owned()
                };
                let mut diag = Diagnostic::new(
                    DiagnosticCode::Vmd009,
                    open_range.start..close_range.end,
                    ctx.owning.clone(),
                    vec![("kind".to_owned(), kind.to_owned())],
                    message,
                );
                if replacement != raw_body {
                    diag.fixes.push(CodeAction {
                        kind: CodeActionKind::NormalizeInlineMath,
                        fallback_title: "Normalize inline math spacing and punctuation".to_owned(),
                        is_preferred: true,
                        edits: vec![TextEdit::replace(body_range, replacement)],
                    });
                }
                out.push(diag);
                claimed.push(open_idx);
                claimed.push(close_idx);
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    claimed
}

fn looks_like_spaced_math(trimmed: &str) -> bool {
    if trimmed.chars().next().is_some_and(|c| c.is_ascii_digit())
        && trimmed.contains(' ')
        && !trimmed.chars().any(|c| {
            matches!(
                c,
                '+' | '-' | '=' | '^' | '_' | '\\' | '<' | '>' | '*' | '/'
            )
        })
    {
        return false;
    }
    trimmed.len() <= 160
        && (trimmed.chars().any(|c| {
            matches!(
                c,
                '+' | '-'
                    | '='
                    | '^'
                    | '_'
                    | '\\'
                    | '<'
                    | '>'
                    | '*'
                    | '/'
                    | '('
                    | ')'
                    | '{'
                    | '}'
                    | '＋'
                    | '－'
                    | '＝'
                    | '（'
                    | '）'
                    | '，'
            )
        }) || (trimmed.chars().count() <= 8
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '\''))))
}

/// Checks `VMD009`: inline math boundary whitespace (`$ x + y $`) and fullwidth
/// punctuation misuse (`$a，b$`, `$（x）$`).
pub(super) fn analyse_inline_math<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    math_node: &RedNode,
    out: &mut Vec<Diagnostic>,
) {
    let Some(body) = child_of_kind(math_node, SyntaxKind::MathBody) else {
        return;
    };
    let raw_body = text_without_prefixes(ctx.source, &body);
    let trimmed = raw_body.trim();
    if trimmed.is_empty() {
        return;
    }
    let has_leading_space = raw_body.starts_with([' ', '\t']);
    let has_trailing_space = raw_body.ends_with([' ', '\t']);
    let single_dollar = math_node
        .children()
        .find_map(|child| match child {
            RedElement::Node(node) if node.kind() == SyntaxKind::OpenMathFence => {
                Some(text_without_prefixes(ctx.source, &node) == "$")
            }
            _ => None,
        })
        .unwrap_or(false);
    let boundary_ws = single_dollar && (has_leading_space || has_trailing_space);

    let (normalized_fullwidth, had_fullwidth) = normalize_fullwidth_math(trimmed);
    if !boundary_ws && !had_fullwidth {
        return;
    }
    let (kind, message) = match (boundary_ws, had_fullwidth) {
        (true, true) => (
            "both",
            "Inline math has boundary whitespace and fullwidth punctuation",
        ),
        (true, false) => (
            "boundary_whitespace",
            "Inline math should not have leading or trailing spaces inside `$...$`",
        ),
        (false, true) => (
            "fullwidth_punctuation",
            "Inline math contains fullwidth punctuation that may break LaTeX rendering",
        ),
        (false, false) => return,
    };
    let mut diagnostic = Diagnostic::new(
        DiagnosticCode::Vmd009,
        math_node.range(),
        ctx.owning.clone(),
        vec![("kind".to_owned(), kind.to_owned())],
        message,
    );
    if ctx.source.slice(body.range()) == raw_body {
        let replacement = if had_fullwidth {
            normalized_fullwidth
        } else {
            trimmed.to_owned()
        };
        if replacement != raw_body {
            diagnostic.fixes.push(CodeAction {
                kind: CodeActionKind::NormalizeInlineMath,
                fallback_title: "Normalize inline math spacing and punctuation".to_owned(),
                is_preferred: true,
                edits: vec![TextEdit::replace(body.range(), replacement)],
            });
        }
    }
    out.push(diagnostic);
}

fn normalize_fullwidth_math(input: &str) -> (String, bool) {
    let mut out = String::with_capacity(input.len());
    let mut changed = false;
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let mut i = 0usize;
    let mut text_brace_depth = 0usize;
    let mut expect_text_brace = false;

    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        if ch == '\\' {
            out.push(ch);
            i += 1;
            let cmd_start = i;
            while i < chars.len() && chars[i].1.is_ascii_alphabetic() {
                out.push(chars[i].1);
                i += 1;
            }
            if i > cmd_start {
                let cmd_end = if i < chars.len() {
                    chars[i].0
                } else {
                    input.len()
                };
                let cmd = &input[byte_idx + 1..cmd_end];
                if matches!(
                    cmd,
                    "text" | "textrm" | "textbf" | "textit" | "mbox" | "hbox"
                ) {
                    expect_text_brace = true;
                }
            }
            continue;
        }
        if expect_text_brace {
            if ch == '{' {
                text_brace_depth += 1;
                expect_text_brace = false;
            } else if !ch.is_whitespace() {
                expect_text_brace = false;
            }
            out.push(ch);
            i += 1;
            continue;
        }
        if text_brace_depth > 0 {
            if ch == '{' {
                text_brace_depth += 1;
            } else if ch == '}' {
                text_brace_depth -= 1;
            }
            out.push(ch);
            i += 1;
            continue;
        }
        if let Some(ascii) = fullwidth_math_replacement(ch) {
            out.push_str(ascii);
            changed = true;
        } else {
            out.push(ch);
        }
        i += 1;
    }
    (out, changed)
}

const fn fullwidth_math_replacement(ch: char) -> Option<&'static str> {
    match ch {
        '，' => Some(","),
        '；' => Some(";"),
        '：' => Some(":"),
        '（' => Some("("),
        '）' => Some(")"),
        '［' => Some("["),
        '］' => Some("]"),
        '｛' => Some("\\{"),
        '｝' => Some("\\}"),
        '＋' => Some("+"),
        '－' => Some("-"),
        '＝' => Some("="),
        '＜' => Some("<"),
        '＞' => Some(">"),
        '！' => Some("!"),
        '？' => Some("?"),
        _ => None,
    }
}

/// Checks `VMD106`: non-portable host absolute local paths on a `Link` or `Image` node.
pub(super) fn analyse_link_or_image_destination<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    node: &RedNode,
    out: &mut Vec<Diagnostic>,
) {
    let Some(destination) = child_of_kind(node, SyntaxKind::Destination) else {
        return;
    };
    let Some(target) = link_target(ctx.source, ctx.tree, node) else {
        return;
    };
    check_absolute_destination(ctx, &destination, &target.destination, out);
}

/// Checks `VMD106` on a `LinkReferenceDefinition` destination.
pub(super) fn analyse_link_def_destination<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    def: &RedNode,
    out: &mut Vec<Diagnostic>,
) {
    let Some(destination) = child_of_kind(def, SyntaxKind::Destination) else {
        return;
    };
    let raw = text_without_prefixes(ctx.source, &destination);
    let decoded = raw
        .strip_prefix('<')
        .and_then(|inner| inner.strip_suffix('>'))
        .unwrap_or(&raw);
    let unescaped = unescape(decoded);
    check_absolute_destination(ctx, &destination, &unescaped, out);
}

fn check_absolute_destination<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    destination: &RedNode,
    decoded: &str,
    out: &mut Vec<Diagnostic>,
) {
    let Some(kind) = classify_host_absolute_path(decoded) else {
        return;
    };
    let mut diagnostic = Diagnostic::new(
        DiagnosticCode::Vmd106,
        destination.range(),
        ctx.owning.clone(),
        vec![
            ("kind".to_owned(), kind.to_owned()),
            ("target".to_owned(), decoded.to_owned()),
        ],
        format!("Non-portable host absolute path `{decoded}`; use a workspace-relative path"),
    );
    if let Some(suggested) = suggest_relative_path(decoded) {
        let raw_span = destination.range();
        let raw_text = ctx.source.slice(raw_span.clone());
        let replacement = if raw_text.starts_with('<') && raw_text.ends_with('>') {
            format!("<{suggested}>")
        } else {
            suggested
        };
        diagnostic.fixes.push(CodeAction {
            kind: CodeActionKind::RewriteRelativePath,
            fallback_title: format!("Replace with relative path `{replacement}`"),
            is_preferred: false,
            edits: vec![TextEdit::replace(raw_span, replacement)],
        });
    }
    out.push(diagnostic);
}

/// Classifies a destination as a non-portable host filesystem path, while
/// leaving normal web URLs (`https://...`) and site-root paths (`/docs/...`) alone.
#[must_use]
pub(super) fn classify_host_absolute_path(destination: &str) -> Option<&'static str> {
    let trimmed = destination.trim();
    let path = trimmed.split(['#', '?']).next().unwrap_or("");
    if path.is_empty() {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    if lower.starts_with("file://") {
        return Some("file_uri");
    }
    if path.starts_with("\\\\") {
        return Some("unc_path");
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        return Some("windows_drive");
    }
    if path.starts_with("~/") || path.starts_with("~\\") {
        return Some("unix_home");
    }
    if path.starts_with("/Users/") || path.starts_with("/home/") {
        return Some("unix_home");
    }
    const SYSTEM_ROOTS: &[&str] = &[
        "/Volumes/",
        "/private/",
        "/var/folders/",
        "/tmp/",
        "/root/",
        "/mnt/",
        "/media/",
        "/opt/",
        "/etc/",
        "/System/",
        "/Library/",
        "/Applications/",
    ];
    if SYSTEM_ROOTS.iter().any(|prefix| path.starts_with(prefix)) {
        return Some("unix_system");
    }
    None
}

fn suggest_relative_path(destination: &str) -> Option<String> {
    let split_at = destination.find(['#', '?']).unwrap_or(destination.len());
    let (path_part, suffix) = destination.split_at(split_at);
    let stripped = path_part
        .strip_prefix("file://")
        .or_else(|| path_part.strip_prefix("FILE://"))
        .unwrap_or(path_part);
    let basename = stripped
        .rsplit(['/', '\\'])
        .find(|segment| !segment.is_empty())?;
    if basename.contains(char::is_whitespace) {
        return None;
    }
    Some(format!("./{basename}{suffix}"))
}
