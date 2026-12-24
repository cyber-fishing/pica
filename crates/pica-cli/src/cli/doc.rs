//! Semantic document inspection and lossless CST editing grammar (`pica doc`).

use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};

use super::ControlConnArgs;

/// Section edit operation for `pica doc edit-section`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SectionOpArg {
    /// Replace the section body (keeping the heading).
    Replace,
    /// Append to the end of the section.
    Append,
    /// Insert immediately after the heading line.
    Prepend,
    /// Insert after the entire section as a sibling.
    InsertAfter,
}

impl SectionOpArg {
    /// Wire value expected by `doc_edit_section`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::Append => "append",
            Self::Prepend => "prepend",
            Self::InsertAfter => "insert_after",
        }
    }
}

/// Shared UTF-8 byte range, 1-based line range, or self-verifying `block_ref`
/// flags (`doc replace`, `doc delete`).
#[derive(Clone, Debug, Args)]
pub struct RangeArgs {
    /// Half-open UTF-8 start byte offset (requires `--end`).
    #[arg(long, requires = "end", conflicts_with_all = ["start_line", "end_line", "block_ref"])]
    pub start: Option<usize>,
    /// Half-open UTF-8 end byte offset (requires `--start`).
    #[arg(long, requires = "start", conflicts_with_all = ["start_line", "end_line", "block_ref"])]
    pub end: Option<usize>,
    /// 1-based start line (requires `--end-line`).
    #[arg(long, requires = "end_line", conflicts_with = "block_ref")]
    pub start_line: Option<u64>,
    /// 1-based end line (exclusive end line or inclusive line start; requires `--start-line`).
    #[arg(long, requires = "start_line", conflicts_with = "block_ref")]
    pub end_line: Option<u64>,
    /// Self-verifying CST block reference (`#<path>~<4char>`, e.g. `#3~k7f2`).
    #[arg(long, value_name = "REF")]
    pub block_ref: Option<String>,
}

/// Shared inline / file / stdin text payload flags (`doc insert`, `doc replace`).
#[derive(Clone, Debug, Args)]
pub struct TextPayloadArgs {
    /// Inline Markdown/text payload.
    #[arg(long, conflicts_with_all = ["text_file", "stdin"])]
    pub text: Option<String>,
    /// Read payload from a file.
    #[arg(long, value_name = "FILE", conflicts_with = "stdin")]
    pub text_file: Option<PathBuf>,
    /// Read payload from standard input.
    #[arg(long)]
    pub stdin: bool,
}

/// Arguments of `pica doc`.
#[derive(Debug, Args)]
pub struct DocArgs {
    /// Shared connection and output flags.
    #[command(flatten)]
    pub conn: ControlConnArgs,
    /// Document command to run.
    #[command(subcommand)]
    pub action: DocAction,
}

/// Arguments of `pica doc metadata`.
#[derive(Debug, Args)]
pub struct MetadataArgs {
    /// Metadata action to run.
    #[command(subcommand)]
    pub action: MetadataAction,
}

/// Metadata inspection and suggestion subcommands (`pica doc metadata ...`).
#[derive(Debug, Subcommand)]
pub enum MetadataAction {
    /// Inspect frontmatter and suggest canonical title, summary, slug, and workspace tags via CST.
    Suggest {
        /// Workspace-relative Markdown path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Maximum number of tags to suggest (default: 6).
        #[arg(long)]
        max_tags: Option<usize>,
    },
    /// Read leading YAML/TOML frontmatter as structured JSON.
    Get {
        /// Workspace-relative Markdown path.
        #[arg(value_name = "PATH")]
        path: String,
    },
}

/// Semantic document subcommands (`pica doc ...`).
#[derive(Debug, Subcommand)]
pub enum DocAction {
    /// List files and folders inside the workspace (or one subdirectory).
    List {
        /// Optional workspace-relative subdirectory.
        #[arg(value_name = "DIR")]
        dir: Option<String>,
    },
    /// List workspace frontmatter and inline `#tag`s with usage frequencies via CST.
    Tags {
        /// Optional maximum number of tags to return.
        #[arg(long)]
        limit: Option<usize>,
        /// Optional case-insensitive tag prefix filter (e.g. `area/`).
        #[arg(long)]
        prefix: Option<String>,
    },
    /// Output the active section, surrounding context, and referenced local images in exact CST reading order.
    Context {
        /// Workspace-relative path (optional when live desktop has an active document).
        #[arg(value_name = "PATH")]
        path: Option<String>,
        /// Target heading slug from `pica doc outline`.
        #[arg(long, conflicts_with = "line")]
        section: Option<String>,
        /// Target 1-based line number to resolve enclosing section.
        #[arg(long)]
        line: Option<u64>,
        /// Number of surrounding top-level blocks before and after the active section (default: 2).
        #[arg(long)]
        window: Option<usize>,
        /// Base64-encode local in-workspace images inside multimodal segments.
        #[arg(long)]
        embed_images: bool,
    },
    /// Inspect or suggest frontmatter metadata reusing workspace tags.
    Metadata(MetadataArgs),
    /// Read a Markdown document with its opaque revision token.
    Read {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Read only one heading section by slug.
        #[arg(long, conflicts_with = "block_ref")]
        section: Option<String>,
        /// Read only one CST block by self-verifying reference (`#<path>~<4char>`).
        #[arg(
            long,
            value_name = "REF",
            conflicts_with_all = ["start_line", "end_line", "multimodal", "embed_images"]
        )]
        block_ref: Option<String>,
        /// 1-based inclusive start line (requires `--end-line`).
        #[arg(long, requires = "end_line")]
        start_line: Option<u64>,
        /// 1-based inclusive end line (requires `--start-line`).
        #[arg(long, requires = "start_line")]
        end_line: Option<u64>,
        /// Return strict document-order multimodal segments (`text`, `image`, `math`, `table`).
        #[arg(long)]
        multimodal: bool,
        /// Base64-encode local in-workspace images (implies `--multimodal`).
        #[arg(long)]
        embed_images: bool,
    },
    /// Search Markdown documents with structured heading breadcrumbs, section slugs, and section images.
    Search {
        /// Plain text or regex pattern to search for.
        #[arg(value_name = "QUERY")]
        query: String,
        /// Treat `QUERY` as a regular expression.
        #[arg(long)]
        regex: bool,
        /// Enable case-sensitive matching.
        #[arg(long)]
        case_sensitive: bool,
        /// Match whole words only.
        #[arg(long)]
        whole_word: bool,
        /// Maximum number of matches to return (1..=200).
        #[arg(long)]
        limit: Option<u64>,
    },
    /// List headings, slugs, levels, and byte ranges from the lossless CST.
    Outline {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// Return the Pandoc JSON AST (API 1.23.1) built from Pica's CST.
    Ast {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// Read leading YAML/TOML frontmatter as structured JSON.
    Frontmatter {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// List incoming links pointing to a document across the workspace.
    Backlinks {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// List structural, semantic, and lint diagnostics plus available quick fixes.
    Diagnostics {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// Create (or overwrite) a Markdown document.
    Create {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Inline Markdown content.
        #[arg(long, conflicts_with_all = ["content_file", "stdin"])]
        content: Option<String>,
        /// Read Markdown content from a file.
        #[arg(long, value_name = "FILE", conflicts_with = "stdin")]
        content_file: Option<PathBuf>,
        /// Read Markdown content from standard input.
        #[arg(long)]
        stdin: bool,
        /// Allow overwriting an existing file.
        #[arg(long)]
        overwrite: bool,
        /// Expected revision when overwriting an existing file.
        #[arg(long)]
        revision: Option<u64>,
        /// Preview the planned change without writing to disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Apply structured range or `block_ref` edits atomically, with optional
    /// touched-block formatting (`--format-touched`) and write-time verification (`--verify`).
    Apply {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` (required in live mode unless all edits use `block_ref`).
        #[arg(long)]
        revision: Option<u64>,
        /// JSON array of `{ "range" | "block_ref", "replacement": ... }` edits.
        #[arg(long, value_name = "JSON", conflicts_with_all = ["edits_file", "stdin"])]
        edits_json: Option<String>,
        /// Read JSON edits array from a file.
        #[arg(long, value_name = "FILE", conflicts_with = "stdin")]
        edits_file: Option<PathBuf>,
        /// Read JSON edits array from standard input.
        #[arg(long)]
        stdin: bool,
        /// Format only the CST blocks touched by these edits before committing.
        #[arg(long)]
        format_touched: bool,
        /// Formatting level for `--format-touched` (`1` = strict, `2` = constructive; default `1`).
        #[arg(long, value_name = "1|2", default_value_t = 1)]
        format_level: u8,
        /// Reject the write if it introduces any new Error, broken local link, or malformed table.
        #[arg(long)]
        verify: bool,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Apply one or more structured range edits atomically.
    Edit {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` (required in live mode).
        #[arg(long)]
        revision: Option<u64>,
        /// JSON array of `{ "range": ..., "replacement": ... }` edits.
        #[arg(long, value_name = "JSON")]
        edits_json: String,
        /// Format only the CST blocks touched by these edits before committing.
        #[arg(long)]
        format_touched: bool,
        /// Formatting level for `--format-touched` (`1` = strict, `2` = constructive; default `1`).
        #[arg(long, value_name = "1|2", default_value_t = 1)]
        format_level: u8,
        /// Reject the write if it introduces any new Error, broken local link, or malformed table.
        #[arg(long)]
        verify: bool,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Insert Markdown text at a UTF-8 byte offset or 1-based line number.
    Insert {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` (required in live mode).
        #[arg(long)]
        revision: Option<u64>,
        /// UTF-8 byte offset at which to insert.
        #[arg(long, conflicts_with_all = ["line", "block_ref"])]
        offset: Option<usize>,
        /// 1-based line number (column 0) at which to insert.
        #[arg(long, conflicts_with = "block_ref")]
        line: Option<u64>,
        /// Self-verifying CST block reference (`#<path>~<4char>`) to insert after (or before with `--before`).
        #[arg(long, value_name = "REF")]
        block_ref: Option<String>,
        /// Insert immediately before `--block-ref` instead of after it.
        #[arg(long, requires = "block_ref")]
        before: bool,
        /// Inline, file, or stdin payload.
        #[command(flatten)]
        payload: TextPayloadArgs,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Replace a UTF-8 byte range or 1-based line range atomically.
    Replace {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` (required in live mode).
        #[arg(long)]
        revision: Option<u64>,
        /// Target byte or line range.
        #[command(flatten)]
        range: RangeArgs,
        /// Inline, file, or stdin replacement text.
        #[command(flatten)]
        payload: TextPayloadArgs,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Delete a UTF-8 byte range or 1-based line range atomically.
    Delete {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` (required in live mode).
        #[arg(long)]
        revision: Option<u64>,
        /// Target byte or line range.
        #[command(flatten)]
        range: RangeArgs,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Edit a heading section atomically (`replace`, `append`, `prepend`, `insert-after`).
    EditSection {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` (required in live mode; optional in one-shot headless mode).
        #[arg(long)]
        revision: Option<u64>,
        /// Heading slug returned by `pica doc outline`.
        #[arg(long, conflicts_with = "block_ref")]
        section: Option<String>,
        /// Heading `block_ref` returned by `pica doc outline` (`#<path>~<4char>`).
        #[arg(long, value_name = "REF")]
        block_ref: Option<String>,
        /// Section edit operation.
        #[arg(long, value_enum, default_value = "replace")]
        op: SectionOpArg,
        /// Inline Markdown payload.
        #[arg(long, conflicts_with_all = ["markdown_file", "stdin"])]
        markdown: Option<String>,
        /// Read Markdown payload from a file.
        #[arg(long, value_name = "FILE", conflicts_with = "stdin")]
        markdown_file: Option<PathBuf>,
        /// Read Markdown payload from standard input.
        #[arg(long)]
        stdin: bool,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Patch or remove YAML/TOML frontmatter fields atomically.
    SetFrontmatter {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` or `pica doc frontmatter` (required in live mode).
        #[arg(long)]
        revision: Option<u64>,
        /// Set frontmatter `title`.
        #[arg(long)]
        title: Option<String>,
        /// Set frontmatter `summary`.
        #[arg(long)]
        summary: Option<String>,
        /// Set frontmatter `slug`.
        #[arg(long)]
        slug: Option<String>,
        /// Set frontmatter `tags` (repeatable or comma-separated).
        #[arg(long = "tags", value_delimiter = ',')]
        tags: Vec<String>,
        /// JSON object of key/value pairs to set or update.
        #[arg(long, value_name = "JSON")]
        patch_json: Option<String>,
        /// Frontmatter keys to remove (repeatable).
        #[arg(long = "remove", value_name = "KEY")]
        remove_keys: Vec<String>,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Apply all safe VML lint fixes to a document atomically.
    Fix {
        /// Workspace-relative path.
        #[arg(value_name = "PATH")]
        path: String,
        /// Revision token returned by `pica doc read` or `pica doc diagnostics` (required in live mode).
        #[arg(long)]
        revision: Option<u64>,
        /// Preview the exact diff without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
    /// Rename or move a Markdown document and rewrite workspace references via CST.
    #[command(visible_alias = "move")]
    Rename {
        /// Current workspace-relative path.
        #[arg(value_name = "FROM")]
        from: String,
        /// Destination workspace-relative path.
        #[arg(value_name = "TO")]
        to: String,
        /// Move the file without rewriting incoming/outgoing Markdown links.
        #[arg(long)]
        no_update_links: bool,
        /// Proceed even if some workspace Markdown files cannot be read.
        #[arg(long)]
        allow_incomplete: bool,
        /// Preview the rename and link updates without mutating disk or live buffers.
        #[arg(long)]
        dry_run: bool,
    },
}
