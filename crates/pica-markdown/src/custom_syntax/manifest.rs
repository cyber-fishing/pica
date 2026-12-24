//! Machine-readable Layer 1 Covered Grammar Manifest and Layer 2 typesetting
//! contract enums (#594 Phase 0 & §3).
//!
//! Declares every standard Markdown, GFM, Math/Media, and Pica-endogenous
//! construct covered by Pica's core front end, the explicit configuration
//! precedence order (`Core < BuiltinEndogenous < PackTheme < Workspace < UserOverride`),
//! and declarative editing/border semantics for Layer 2 extensions.

use serde::{Deserialize, Serialize};

/// Configuration precedence layer (lowest to highest priority, `#594 §3`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigPrecedenceLayer {
    /// Core Layer 1 Markdown / GFM / Math / Media standards.
    Core = 0,
    /// Pica built-in endogenous syntax (`:::fold`, `:::proof`, `<!-- fold -->`, callouts).
    BuiltinEndogenous = 1,
    /// Installed theme / syntax pack rules.
    PackTheme = 2,
    /// Workspace-local `.pica-syntax.toml` or `.pica-lang.toml`.
    Workspace = 3,
    /// Explicit user override (`override_core = true` or user `settings.toml`).
    UserOverride = 4,
}

/// Grammatical sub-layer inside Layer 1's Covered Grammar Manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrammarLayer {
    /// CommonMark 0.31 core block and inline constructs.
    CoreCommonMark,
    /// GitHub Flavored Markdown extensions (tables, task lists, strikethrough, autolinks, footnotes).
    CoreGfm,
    /// Embedded scientific/media constructs (LaTeX math, Mermaid diagrams, YAML frontmatter).
    CoreMathAndMedia,
    /// Pica endogenous extensions (`:::fold`, `:::proof`, `<!-- fold -->`, callouts, `==highlight==`).
    PicaEndogenous,
}

/// Declarative line style for Layer 2 `border_sides` (#594 Phase 3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BorderLineStyle {
    /// Continuous solid rule.
    #[default]
    Solid,
    /// Dashed rule (`---`).
    Dashed,
    /// Dotted rule (`...`).
    Dotted,
}

/// Explicit Live WYSIWYG editing contract required for every compiled syntax rule (#594 §7 #3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditSemantics {
    /// Screen characters map 1:1 bijectively to editable `Rope` bytes.
    #[default]
    InlineEditableSpan,
    /// Non-bijective / generative island edited atomically via Z-axis floating draft editor.
    AtomicIsland,
    /// Read-only synthesized decoration (auto-number, source line number, QED `□`); caret skips it.
    ReadOnlyAdornment,
}

/// One machine-readable entry in Pica's Layer 1 Covered Grammar Manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoveredGrammarEntry {
    /// Stable grammar ID (referenced by `override_target` and conflict diagnostics).
    pub id: &'static str,
    /// Which Layer 1 sub-layer owns this construct.
    pub layer: GrammarLayer,
    /// English display label.
    pub name_en: &'static str,
    /// Simplified Chinese display label.
    pub name_zh: &'static str,
    /// Canonical syntax delimiters / markers belonging to this construct.
    pub delimiters: &'static [&'static str],
    /// Representative valid Markdown sample.
    pub sample: &'static str,
    /// Byte span `[start, end)` of the protected construct inside `sample`.
    pub protected_span: (usize, usize),
    /// Whether Layer 2 rules are blocked from silently hijacking this construct by default.
    pub protected_by_default: bool,
    /// Whether explicit `override_core = true` + `override_target` is permitted.
    pub allow_controlled_override: bool,
}

/// Canonical machine-readable Layer 1 Covered Grammar Manifest (#594 §3).
///
/// Kept in sync with `docs/covered-grammar-manifest.zh-CN.md`, `check_syntax_rules`,
/// `lang_compiler`, and `sniper` token extraction.
#[rustfmt::skip]
pub const COVERED_GRAMMAR_MANIFEST: &[CoveredGrammarEntry] = &[
    CoveredGrammarEntry {
        id: "heading",
        layer: GrammarLayer::CoreCommonMark,
        name_en: "ATX / Setext heading (# ...)",
        name_zh: "标题 (# ...)",
        delimiters: &["#", "##", "###"],
        sample: "## Heading Title\n",
        protected_span: (0, 16),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "bold",
        layer: GrammarLayer::CoreCommonMark,
        name_en: "bold (**bold**)",
        name_zh: "粗体 (**bold**)",
        delimiters: &["**", "__"],
        sample: "This has **bold** text.",
        protected_span: (9, 17),
        protected_by_default: true,
        allow_controlled_override: true,
    },
    CoveredGrammarEntry {
        id: "italic",
        layer: GrammarLayer::CoreCommonMark,
        name_en: "italic (*italic*)",
        name_zh: "斜体 (*italic*)",
        delimiters: &["*", "_"],
        sample: "This has *italic* text.",
        protected_span: (9, 17),
        protected_by_default: true,
        allow_controlled_override: true,
    },
    CoveredGrammarEntry {
        id: "inline_code",
        layer: GrammarLayer::CoreCommonMark,
        name_en: "inline code (`code`)",
        name_zh: "行内代码 (`code`)",
        delimiters: &["`"],
        sample: "Run `cargo test` here.",
        protected_span: (4, 16),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "fenced_code",
        layer: GrammarLayer::CoreCommonMark,
        name_en: "fenced code block (``` / ~~~)",
        name_zh: "围栏代码块 (``` / ~~~)",
        delimiters: &["```", "~~~"],
        sample: "```rust\nlet x = 1;\n```\n",
        protected_span: (0, 22),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "blockquote",
        layer: GrammarLayer::CoreCommonMark,
        name_en: "blockquote (> ...)",
        name_zh: "引用块 (> ...)",
        delimiters: &[">"],
        sample: "> Quoted prose.\n",
        protected_span: (0, 15),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "list",
        layer: GrammarLayer::CoreCommonMark,
        name_en: "bullet & ordered lists (- / 1.)",
        name_zh: "无序与有序列表 (- / 1.)",
        delimiters: &["- ", "+ ", "1. "],
        sample: "- First item\n- Second item\n",
        protected_span: (0, 12),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "link",
        layer: GrammarLayer::CoreCommonMark,
        name_en: "link ([link](url))",
        name_zh: "链接 ([link](url))",
        delimiters: &["[", "]", "(", ")"],
        sample: "See [link](https://example.com) now.",
        protected_span: (4, 31),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "image",
        layer: GrammarLayer::CoreCommonMark,
        name_en: "image (![alt](src))",
        name_zh: "图片 (![alt](src))",
        delimiters: &["!["],
        sample: "![diagram](fig.png)",
        protected_span: (0, 19),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "thematic_break",
        layer: GrammarLayer::CoreCommonMark,
        name_en: "thematic break (---)",
        name_zh: "分割线 (---)",
        delimiters: &["---", "***"],
        sample: "---\n",
        protected_span: (0, 3),
        protected_by_default: true,
        allow_controlled_override: true,
    },
    CoveredGrammarEntry {
        id: "table",
        layer: GrammarLayer::CoreGfm,
        name_en: "table (| table | cell |)",
        name_zh: "表格 (| table | cell |)",
        delimiters: &["|"],
        sample: "| table | cell |\n| --- | --- |\n| a | b |",
        protected_span: (0, 16),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "task_list",
        layer: GrammarLayer::CoreGfm,
        name_en: "task list (- [x])",
        name_zh: "任务列表 (- [x])",
        delimiters: &["- [ ]", "- [x]"],
        sample: "- [x] Done task\n",
        protected_span: (0, 15),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "strikethrough",
        layer: GrammarLayer::CoreGfm,
        name_en: "strikethrough (~~del~~)",
        name_zh: "删除线 (~~del~~)",
        delimiters: &["~~"],
        sample: "Remove ~~old~~ text.",
        protected_span: (7, 14),
        protected_by_default: true,
        allow_controlled_override: true,
    },
    CoveredGrammarEntry {
        id: "footnote",
        layer: GrammarLayer::CoreGfm,
        name_en: "footnote ([^1])",
        name_zh: "脚注 ([^1])",
        delimiters: &["[^"],
        sample: "Claim[^1] with note.\n\n[^1]: Footnote body.",
        protected_span: (5, 9),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "inline_math",
        layer: GrammarLayer::CoreMathAndMedia,
        name_en: "inline math ($...$)",
        name_zh: "行内公式 ($...$)",
        delimiters: &["$"],
        sample: "Formula $a^2 + b^2 = c^2$ inline.",
        protected_span: (8, 25),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "display_math",
        layer: GrammarLayer::CoreMathAndMedia,
        name_en: "display math ($$...$$)",
        name_zh: "行间公式 ($$...$$)",
        delimiters: &["$$"],
        sample: "$$\n\\int_0^1 x^2 \\, dx = 1/3\n$$",
        protected_span: (0, 29),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "mermaid",
        layer: GrammarLayer::CoreMathAndMedia,
        name_en: "Mermaid diagram (```mermaid)",
        name_zh: "Mermaid 图表 (```mermaid)",
        delimiters: &["```mermaid"],
        sample: "```mermaid\nflowchart TD\nA --> B\n```\n",
        protected_span: (0, 35),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "frontmatter",
        layer: GrammarLayer::CoreMathAndMedia,
        name_en: "YAML frontmatter (--- ... ---)",
        name_zh: "YAML 前置元数据",
        delimiters: &["---\n"],
        sample: "---\ntitle: Doc\n---\n",
        protected_span: (0, 18),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "highlight",
        layer: GrammarLayer::PicaEndogenous,
        name_en: "highlight (==highlight==)",
        name_zh: "高亮 (==highlight==)",
        delimiters: &["=="],
        sample: "Mark ==highlight== word.",
        protected_span: (5, 18),
        protected_by_default: true,
        allow_controlled_override: true,
    },
    CoveredGrammarEntry {
        id: "callout",
        layer: GrammarLayer::PicaEndogenous,
        name_en: "callout (> [!NOTE])",
        name_zh: "提示块 (> [!NOTE])",
        delimiters: &["> [!"],
        sample: "> [!NOTE] Callout\n> Body line.",
        protected_span: (0, 17),
        protected_by_default: true,
        allow_controlled_override: true,
    },
    CoveredGrammarEntry {
        id: "fold_comment",
        layer: GrammarLayer::PicaEndogenous,
        name_en: "HTML fold comment (<!-- fold -->)",
        name_zh: "HTML 折叠注释 (<!-- fold -->)",
        delimiters: &["<!-- fold", "<!--", "-->"],
        sample: "## Section <!-- fold -->\n\nBody.\n",
        protected_span: (11, 24),
        protected_by_default: true,
        allow_controlled_override: false,
    },
    CoveredGrammarEntry {
        id: "fenced_container",
        layer: GrammarLayer::PicaEndogenous,
        name_en: "Pica fenced container (:::fold / :::proof)",
        name_zh: "Pica 内生围栏块 (:::fold / :::proof)",
        delimiters: &[":::fold", ":::proof", ":::"],
        sample: ":::fold Summary\nDetail body.\n:::\n",
        protected_span: (0, 32),
        protected_by_default: true,
        allow_controlled_override: true,
    },
];

/// Looks up one Layer 1 covered grammar entry by stable `id`.
#[must_use]
pub fn lookup_covered_grammar(id: &str) -> Option<&'static CoveredGrammarEntry> {
    let norm = id.trim();
    COVERED_GRAMMAR_MANIFEST
        .iter()
        .find(|entry| entry.id.eq_ignore_ascii_case(norm))
}

/// Extracts every unique syntax delimiter/marker declared in Layer 1
/// (used by the Adversarial Weakness Sniper token arsenal).
#[must_use]
pub fn extract_manifest_delimiters() -> Vec<&'static str> {
    let mut out = Vec::new();
    for entry in COVERED_GRAMMAR_MANIFEST {
        for &d in entry.delimiters {
            if !out.contains(&d) {
                out.push(d);
            }
        }
    }
    out
}
