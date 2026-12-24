//! Structured export lowerings from Pica's Unified Document & Typesetting IR
//! (`pica_markdown::TypesetDocument`) to Pandoc JSON AST and Typst source
//! (#594 Phase 3 & §7 #6).
//!
//! Security boundary: emits **strictly whitelisted data nodes** and escapes
//! untrusted text — never injects arbitrary `RawBlock` or raw Typst code from
//! workspace `.pica-lang.toml` / `.pica-syntax.toml` configurations.

use pica_markdown::{TypesetBlock, TypesetBlockKind, TypesetDocument, TypesetInline};
use serde_json::{Value, json};

/// Lowers a [`TypesetDocument`] into a Pandoc JSON AST (`pandoc-api-version` `[1, 23, 1]`)
/// ready for `pandoc --from=json` across DOCX / LaTeX / EPUB / PPTX / ODT.
#[must_use]
pub fn lower_ir_to_pandoc_json(doc: &TypesetDocument) -> Value {
    let blocks: Vec<Value> = doc.blocks.iter().map(lower_block_to_pandoc).collect();
    json!({
        "pandoc-api-version": [1, 23, 1],
        "meta": {},
        "blocks": blocks,
    })
}

fn lower_block_to_pandoc(block: &TypesetBlock) -> Value {
    match &block.kind {
        TypesetBlockKind::Heading {
            level,
            slug,
            inlines,
        } => {
            let id = block.label.as_deref().unwrap_or(slug.as_str());
            json!({
                "t": "Header",
                "c": [level, [id, [], []], lower_inlines_to_pandoc(inlines)]
            })
        }
        TypesetBlockKind::Paragraph { inlines } => json!({
            "t": "Para",
            "c": lower_inlines_to_pandoc(inlines)
        }),
        TypesetBlockKind::MathBlock { latex, number } => {
            let mut inlines = vec![json!({
                "t": "Math",
                "c": [{ "t": "DisplayMath" }, latex]
            })];
            if let Some(num) = number {
                inlines.push(json!({ "t": "Space" }));
                inlines.push(json!({ "t": "Str", "c": num }));
            }
            json!({ "t": "Para", "c": inlines })
        }
        TypesetBlockKind::CodeBlock { language, code } => {
            let classes: Vec<&str> = if language.is_empty() {
                Vec::new()
            } else {
                vec![language.as_str()]
            };
            json!({
                "t": "CodeBlock",
                "c": [["", classes, []], code]
            })
        }
        TypesetBlockKind::BlockQuote { body } => json!({
            "t": "BlockQuote",
            "c": [{
                "t": "Para",
                "c": text_to_pandoc_inlines(body)
            }]
        }),
        TypesetBlockKind::List { ordered, items } => {
            let entries: Vec<Value> = items
                .iter()
                .map(|item| {
                    json!([{
                        "t": "Plain",
                        "c": text_to_pandoc_inlines(item)
                    }])
                })
                .collect();
            if *ordered {
                json!({
                    "t": "OrderedList",
                    "c": [[1, { "t": "Decimal" }, { "t": "Period" }], entries]
                })
            } else {
                json!({
                    "t": "BulletList",
                    "c": entries
                })
            }
        }
        TypesetBlockKind::Table { headers, rows } => {
            let col_count = headers
                .len()
                .max(rows.iter().map(Vec::len).max().unwrap_or(0));
            let col_specs: Vec<Value> = (0..col_count)
                .map(|_| json!([{ "t": "AlignDefault" }, { "t": "ColWidthDefault" }]))
                .collect();
            let make_cell = |cell: &str| {
                json!([
                    ["", [], []],
                    { "t": "AlignDefault" },
                    1,
                    1,
                    [{ "t": "Plain", "c": text_to_pandoc_inlines(cell) }]
                ])
            };
            let head_rows = if headers.is_empty() {
                Vec::new()
            } else {
                vec![json!([
                    ["", [], []],
                    headers.iter().map(|h| make_cell(h)).collect::<Vec<_>>()
                ])]
            };
            let body_rows: Vec<Value> = rows
                .iter()
                .map(|r| {
                    json!([
                        ["", [], []],
                        r.iter().map(|c| make_cell(c)).collect::<Vec<_>>()
                    ])
                })
                .collect();
            json!({
                "t": "Table",
                "c": [
                    ["", [], []],
                    [Value::Null, []],
                    col_specs,
                    [["", [], []], head_rows],
                    [[["", [], []], 0, [], body_rows]],
                    [["", [], []], []]
                ]
            })
        }
        TypesetBlockKind::ThematicBreak => json!({ "t": "HorizontalRule" }),
        TypesetBlockKind::Environment {
            fence_type,
            title,
            counter_label,
            qed_symbol,
            body,
            ..
        } => {
            let id = block.label.as_deref().unwrap_or("");
            let mut children = Vec::new();
            let heading_line = match (counter_label.as_deref(), title.is_empty()) {
                (Some(c), false) => Some(format!("{c} ({title})")),
                (Some(c), true) => Some(c.to_owned()),
                (None, false) => Some(title.clone()),
                (None, true) => None,
            };
            if let Some(hdr) = heading_line {
                children.push(json!({
                    "t": "Para",
                    "c": [{ "t": "Strong", "c": text_to_pandoc_inlines(&hdr) }]
                }));
            }
            if !body.is_empty() {
                let mut body_inlines = text_to_pandoc_inlines(body);
                if let Some(qed) = qed_symbol.as_deref().filter(|s| !s.is_empty()) {
                    body_inlines.push(json!({ "t": "Space" }));
                    body_inlines.push(json!({ "t": "Str", "c": qed }));
                }
                children.push(json!({ "t": "Para", "c": body_inlines }));
            }
            json!({
                "t": "Div",
                "c": [[id, [fence_type], []], children]
            })
        }
    }
}

fn lower_inlines_to_pandoc(inlines: &[TypesetInline]) -> Vec<Value> {
    let mut out = Vec::new();
    for item in inlines {
        match item {
            TypesetInline::Text { text, .. } => out.extend(text_to_pandoc_inlines(text)),
            TypesetInline::Strong { children, .. } => out.push(json!({
                "t": "Strong",
                "c": lower_inlines_to_pandoc(children)
            })),
            TypesetInline::Emphasis { children, .. } => out.push(json!({
                "t": "Emph",
                "c": lower_inlines_to_pandoc(children)
            })),
            TypesetInline::Strikethrough { children, .. } => out.push(json!({
                "t": "Strikeout",
                "c": lower_inlines_to_pandoc(children)
            })),
            TypesetInline::Code { code, .. } => out.push(json!({
                "t": "Code",
                "c": [["", [], []], code]
            })),
            TypesetInline::Math { latex, .. } => out.push(json!({
                "t": "Math",
                "c": [{ "t": "InlineMath" }, latex]
            })),
            TypesetInline::Link {
                children,
                destination,
                ..
            } => out.push(json!({
                "t": "Link",
                "c": [["", [], []], lower_inlines_to_pandoc(children), [destination, ""]]
            })),
            TypesetInline::Image {
                alt, destination, ..
            } => out.push(json!({
                "t": "Image",
                "c": [["", [], []], text_to_pandoc_inlines(alt), [destination, ""]]
            })),
            TypesetInline::CrossRef { resolved_text, .. } => {
                out.extend(text_to_pandoc_inlines(resolved_text));
            }
            TypesetInline::SoftBreak => out.push(json!({ "t": "SoftBreak" })),
        }
    }
    out
}

fn text_to_pandoc_inlines(raw: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !cur.is_empty() {
                out.push(json!({ "t": "Str", "c": std::mem::take(&mut cur) }));
            }
            if !prev_space {
                out.push(json!({ "t": "Space" }));
                prev_space = true;
            }
        } else {
            cur.push(ch);
            prev_space = false;
        }
    }
    if !cur.is_empty() {
        out.push(json!({ "t": "Str", "c": cur }));
    }
    out
}

/// Lowers a [`TypesetDocument`] into sandbox-safe Typst source markup (#594 Phase 3).
///
/// Escapes all user text and environment payloads so untrusted `.pica-lang.toml`
/// or document content cannot inject raw `#read(...)` or arbitrary Typst code.
#[must_use]
pub fn lower_ir_to_typst(doc: &TypesetDocument) -> String {
    let mut out = String::new();
    for block in &doc.blocks {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        match &block.kind {
            TypesetBlockKind::Heading { level, inlines, .. } => {
                for _ in 0..(*level).clamp(1, 6) {
                    out.push('=');
                }
                out.push(' ');
                out.push_str(&lower_inlines_to_typst(inlines));
                if let Some(ref lbl) = block.label {
                    out.push_str(&format!(" <{}>", sanitize_typst_label(lbl)));
                }
            }
            TypesetBlockKind::Paragraph { inlines } => {
                out.push_str(&lower_inlines_to_typst(inlines));
            }
            TypesetBlockKind::MathBlock { latex, number } => {
                out.push_str("$ ");
                out.push_str(&escape_typst_math(latex));
                out.push_str(" $");
                if let Some(num) = number {
                    out.push_str(&format!(" // {}", escape_typst_text(num)));
                }
            }
            TypesetBlockKind::CodeBlock { language, code } => {
                let lang = sanitize_typst_ident(language);
                let fence = code_fence_for(code);
                out.push_str(&fence);
                out.push_str(&lang);
                out.push('\n');
                out.push_str(code.trim_end_matches('\n'));
                out.push('\n');
                out.push_str(&fence);
            }
            TypesetBlockKind::BlockQuote { body } => {
                out.push_str("#quote(block: true)[");
                out.push_str(&escape_typst_text(body));
                out.push(']');
            }
            TypesetBlockKind::List { ordered, items } => {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push('\n');
                    }
                    out.push_str(if *ordered { "+ " } else { "- " });
                    out.push_str(&escape_typst_text(item));
                }
            }
            TypesetBlockKind::Table { headers, rows } => {
                let cols = headers
                    .len()
                    .max(rows.iter().map(Vec::len).max().unwrap_or(0))
                    .max(1);
                out.push_str(&format!("#table(\n  columns: {cols},\n"));
                for h in headers {
                    out.push_str(&format!("  [*{}*],\n", escape_typst_text(h)));
                }
                for row in rows {
                    for c in row {
                        out.push_str(&format!("  [{}],\n", escape_typst_text(c)));
                    }
                }
                out.push(')');
            }
            TypesetBlockKind::ThematicBreak => {
                out.push_str("#line(length: 100%)");
            }
            TypesetBlockKind::Environment {
                title,
                counter_label,
                qed_symbol,
                body,
                ..
            } => {
                out.push_str("#block(inset: 10pt, radius: 4pt, stroke: 0.5pt)[");
                let hdr = match (counter_label.as_deref(), title.is_empty()) {
                    (Some(c), false) => Some(format!("{c} ({title})")),
                    (Some(c), true) => Some(c.to_owned()),
                    (None, false) => Some(title.clone()),
                    (None, true) => None,
                };
                if let Some(h) = hdr {
                    out.push_str(&format!("*{}*", escape_typst_text(&h)));
                    if !body.is_empty() {
                        out.push_str("\\\n");
                    }
                }
                out.push_str(&escape_typst_text(body));
                if let Some(qed) = qed_symbol.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!(" #h(1fr) {}", escape_typst_text(qed)));
                }
                out.push(']');
                if let Some(ref lbl) = block.label {
                    out.push_str(&format!(" <{}>", sanitize_typst_label(lbl)));
                }
            }
        }
    }
    out.push('\n');
    out
}

fn lower_inlines_to_typst(inlines: &[TypesetInline]) -> String {
    let mut out = String::new();
    for item in inlines {
        match item {
            TypesetInline::Text { text, .. } => out.push_str(&escape_typst_text(text)),
            TypesetInline::Strong { children, .. } => {
                out.push('*');
                out.push_str(&lower_inlines_to_typst(children));
                out.push('*');
            }
            TypesetInline::Emphasis { children, .. } => {
                out.push('_');
                out.push_str(&lower_inlines_to_typst(children));
                out.push('_');
            }
            TypesetInline::Strikethrough { children, .. } => {
                out.push_str("#strike[");
                out.push_str(&lower_inlines_to_typst(children));
                out.push(']');
            }
            TypesetInline::Code { code, .. } => {
                let tick = if code.contains('`') { "``" } else { "`" };
                out.push_str(tick);
                out.push_str(code);
                out.push_str(tick);
            }
            TypesetInline::Math { latex, .. } => {
                out.push('$');
                out.push_str(&escape_typst_math(latex));
                out.push('$');
            }
            TypesetInline::Link {
                children,
                destination,
                ..
            } => {
                out.push_str(&format!(
                    "#link({})[{}]",
                    serde_json::to_string(destination).unwrap_or_else(|_| "\"\"".to_owned()),
                    lower_inlines_to_typst(children)
                ));
            }
            TypesetInline::Image { alt, .. } => {
                out.push_str(&format!("[{}]", escape_typst_text(alt)));
            }
            TypesetInline::CrossRef { resolved_text, .. } => {
                out.push_str(&escape_typst_text(resolved_text));
            }
            TypesetInline::SoftBreak => out.push(' '),
        }
    }
    out
}

fn escape_typst_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(
            ch,
            '\\' | '#' | '$' | '*' | '_' | '`' | '<' | '>' | '[' | ']' | '@' | '~'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn escape_typst_math(raw: &str) -> String {
    raw.replace('$', "\\$")
}

fn sanitize_typst_label(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
        .collect()
}

fn sanitize_typst_ident(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+'))
        .collect()
}

fn code_fence_for(code: &str) -> String {
    let mut max_run = 0usize;
    let mut cur = 0usize;
    for b in code.bytes() {
        if b == b'`' {
            cur += 1;
            max_run = max_run.max(cur);
        } else {
            cur = 0;
        }
    }
    "`".repeat((max_run + 1).max(3))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_markdown::{
        CustomBlockRule, CustomSyntaxRuleSet, DialectFlags, SyntaxTree, lower_to_typeset_ir,
    };

    #[test]
    fn ir_lowers_counters_cross_refs_math_table_and_escapes_typst_injection() {
        let mut rules = CustomSyntaxRuleSet::default();
        rules.block.push(CustomBlockRule {
            id: "thm".to_owned(),
            name: "Theorem".to_owned(),
            fence_type: "thm".to_owned(),
            counter: Some("theorem".to_owned()),
            counter_reset_on: Some(1),
            qed_symbol: Some("□".to_owned()),
            ..CustomBlockRule::preset_card()
        });
        let md = "# Chapter 1\n\n:::thm Main Result {#thm:main}\nEvery prime #read(\"/etc/passwd\") holds.\n:::\n\nSee @thm:main and $a + b$.\n\n| A | B |\n| - | - |\n| 1 | 2 |\n";
        let tree = SyntaxTree::parse(md, DialectFlags::pica());
        let ir = lower_to_typeset_ir(&tree, md, &rules);

        let pandoc = lower_ir_to_pandoc_json(&ir);
        assert_eq!(pandoc["pandoc-api-version"], json!([1, 23, 1]));
        let p_str = pandoc.to_string();
        assert!(
            p_str.contains("\"c\":\"Theorem\"") && p_str.contains("\"c\":\"1.1\""),
            "{p_str}"
        );
        assert!(p_str.contains("□"), "{p_str}");
        assert!(
            p_str.contains(
                "{\"c\":\"See\",\"t\":\"Str\"},{\"t\":\"Space\"},{\"c\":\"Theorem\",\"t\":\"Str\"}"
            ),
            "{p_str}"
        );
        assert!(
            !p_str.contains("\"t\":\"RawBlock\""),
            "no RawBlock injection allowed"
        );

        let typst = lower_ir_to_typst(&ir);
        assert!(typst.contains("*Theorem 1.1 (Main Result)*"), "{typst}");
        assert!(typst.contains("See Theorem 1.1"), "{typst}");
        assert!(
            typst.contains("\\#read"),
            "untrusted `#read(...)` must be escaped cleanly: {typst}"
        );
        assert!(typst.contains("#table("), "{typst}");
    }
}
