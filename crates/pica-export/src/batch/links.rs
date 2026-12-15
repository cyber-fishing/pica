//! Lossless CST reference scanning, workspace-sandboxed path resolution,
//! relative output href calculation, and Pandoc JSON AST cross-note link
//! rewriting for batch and single exports.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use pica_buffer::Rope;
use pica_markdown::cst::{child_of_kind, has_token, link_target, text_without_prefixes};
use pica_markdown::{
    RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind, normalize_label, scan_html_media_attrs,
    unescape,
};
use pica_workspace::link_scan::split_local_destination;
use pica_workspace::uri::{decode_link_component_lossy, encode_markdown_path, encode_path};
use serde_json::Value;

use super::LinkPolicy;
use super::report::{BatchWarning, BatchWarningKind};

/// One link or media occurrence discovered on the lossless CST.
#[derive(Clone, Debug)]
pub(crate) struct CstReference {
    /// Exact byte range of the destination inside `source_text` (excluding `<>`/quotes).
    /// `None` for reference-style links (`[text][ref]`) whose destination lives on a
    /// separate `LinkReferenceDefinition` node.
    pub dest_range: Option<Range<usize>>,
    /// Non-overlapping prefix & suffix byte ranges to delete when downgrading a
    /// Markdown link (`[label](dest)` or `[label][ref]`) to plain text under
    /// `LinkPolicy::Plain`, keeping inner content (such as linked images) intact.
    pub plain_unwrap: Option<(Range<usize>, Range<usize>)>,
    /// Unescaped destination value.
    pub decoded: String,
    /// `true` for Markdown embeds (`![]()`) and HTML media attributes (`<img>`, `<video>`, ...).
    pub is_embed: bool,
}

/// Collects every Markdown (`Image`, `Link`, `LinkReferenceDefinition`) and HTML
/// media reference from `tree`, skipping code blocks and inline code spans.
pub(crate) fn collect_cst_references(
    tree: &SyntaxTree,
    rope: &Rope,
    source_text: &str,
) -> Vec<CstReference> {
    let mut out = Vec::new();
    let mut defs: Vec<RedNode> = Vec::new();
    let mut image_ref_labels: HashSet<String> = HashSet::new();
    let mut link_ref_labels: HashSet<String> = HashSet::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::InlineContent => {
                if has_token(&node, TokenKind::OpenBracket) || has_token(&node, TokenKind::LessThan)
                {
                    let resolved = tree.inline(rope, &node);
                    collect_inline_refs(
                        rope,
                        tree,
                        source_text,
                        &resolved,
                        &mut image_ref_labels,
                        &mut link_ref_labels,
                        &mut out,
                    );
                }
            }
            SyntaxKind::LinkReferenceDefinition => defs.push(node),
            SyntaxKind::HtmlBlock => {
                let r = node.range();
                if let Some(raw) = source_text.get(r.start.get()..r.end.get()) {
                    push_html_refs(raw, r.start.get(), &mut out);
                }
            }
            SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock | SyntaxKind::CodeSpan => {}
            _ => stack.extend(node.child_nodes()),
        }
    }
    for def in defs {
        if let Some(dest) = child_of_kind(&def, SyntaxKind::Destination) {
            let label = child_of_kind(&def, SyntaxKind::RefLabel)
                .map(|l| {
                    let raw = text_without_prefixes(rope, &l);
                    let inner = raw
                        .strip_prefix('[')
                        .and_then(|s| s.strip_suffix(']'))
                        .unwrap_or(&raw);
                    normalize_label(inner)
                })
                .unwrap_or_default();
            let is_embed = !label.is_empty()
                && image_ref_labels.contains(&label)
                && !link_ref_labels.contains(&label);
            let raw = text_without_prefixes(rope, &dest);
            let trimmed = raw
                .strip_prefix('<')
                .and_then(|inner| inner.strip_suffix('>'))
                .unwrap_or(&raw);
            push_md_ref(
                &dest,
                None,
                source_text,
                unescape(trimmed),
                is_embed,
                &mut out,
            );
        }
    }
    out
}

fn collect_inline_refs(
    rope: &Rope,
    tree: &SyntaxTree,
    source_text: &str,
    root: &RedNode,
    image_ref_labels: &mut HashSet<String>,
    link_ref_labels: &mut HashSet<String>,
    out: &mut Vec<CstReference>,
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::Image | SyntaxKind::Link if has_token(&node, TokenKind::OpenParen) => {
                if let (Some(dest), Some(target)) = (
                    child_of_kind(&node, SyntaxKind::Destination),
                    link_target(rope, tree, &node),
                ) {
                    let is_embed = node.kind() == SyntaxKind::Image;
                    let plain_unwrap = if is_embed {
                        None
                    } else {
                        extract_link_unwrap_ranges(source_text, &node)
                    };
                    push_md_ref(
                        &dest,
                        plain_unwrap,
                        source_text,
                        target.destination,
                        is_embed,
                        out,
                    );
                }
            }
            SyntaxKind::Image | SyntaxKind::Link => {
                let is_embed = node.kind() == SyntaxKind::Image;
                if let Some(label) = reference_link_label(rope, &node) {
                    if is_embed {
                        image_ref_labels.insert(label);
                    } else {
                        link_ref_labels.insert(label);
                    }
                }
                if !is_embed
                    && let Some(target) = link_target(rope, tree, &node)
                    && let Some(plain_unwrap) = extract_link_unwrap_ranges(source_text, &node)
                {
                    out.push(CstReference {
                        dest_range: None,
                        plain_unwrap: Some(plain_unwrap),
                        decoded: target.destination,
                        is_embed: false,
                    });
                }
            }
            SyntaxKind::InlineHtml => {
                let r = node.range();
                if let Some(raw) = source_text.get(r.start.get()..r.end.get()) {
                    push_html_refs(raw, r.start.get(), out);
                }
            }
            SyntaxKind::CodeSpan | SyntaxKind::Destination | SyntaxKind::Title => continue,
            _ => {}
        }
        stack.extend(node.child_nodes().filter(|child| {
            !matches!(
                child.kind(),
                SyntaxKind::Destination | SyntaxKind::Title | SyntaxKind::CodeSpan
            )
        }));
    }
}

fn reference_link_label(rope: &Rope, node: &RedNode) -> Option<String> {
    let label_node = child_of_kind(node, SyntaxKind::RefLabel)
        .filter(|l| {
            let raw = text_without_prefixes(rope, l);
            raw.len() > 2
        })
        .or_else(|| child_of_kind(node, SyntaxKind::LinkText))?;
    let raw = text_without_prefixes(rope, &label_node);
    let inner = raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&raw);
    let norm = normalize_label(inner);
    (!norm.is_empty()).then_some(norm)
}

fn extract_link_unwrap_ranges(
    source_text: &str,
    link_node: &RedNode,
) -> Option<(Range<usize>, Range<usize>)> {
    let r = link_node.range();
    let start = r.start.get();
    let end = r.end.get();
    if let Some(text_node) = child_of_kind(link_node, SyntaxKind::LinkText) {
        let tr = text_node.range();
        let ts = tr.start.get();
        let te = tr.end.get();
        if source_text.get(ts..ts + 1) == Some("[")
            && te > ts + 1
            && source_text.get(te - 1..te) == Some("]")
            && te <= end
        {
            return Some((start..ts + 1, (te - 1)..end));
        }
    }
    let slice = source_text.get(start..end)?;
    let _ = slice.strip_prefix('[')?;
    let open_paren = link_node
        .children()
        .filter_map(|el| match el {
            RedElement::Token(tok) if tok.kind() == TokenKind::OpenParen => {
                Some(tok.range().start.get())
            }
            _ => None,
        })
        .last()?;
    if open_paren > start + 1 && source_text.get(open_paren - 1..open_paren) == Some("]") {
        Some((start..start + 1, (open_paren - 1)..end))
    } else {
        None
    }
}

fn push_md_ref(
    dest: &RedNode,
    plain_unwrap: Option<(Range<usize>, Range<usize>)>,
    source_text: &str,
    decoded: String,
    is_embed: bool,
    out: &mut Vec<CstReference>,
) {
    let r = dest.range();
    let mut start = r.start.get();
    let mut end = r.end.get();
    if let Some(slice) = source_text.get(start..end)
        && slice.starts_with('<')
        && slice.ends_with('>')
        && end - start >= 2
    {
        start += 1;
        end -= 1;
    }
    out.push(CstReference {
        dest_range: Some(start..end),
        plain_unwrap,
        decoded,
        is_embed,
    });
}

fn push_html_refs(html: &str, base_offset: usize, out: &mut Vec<CstReference>) {
    for attr in scan_html_media_attrs(html) {
        out.push(CstReference {
            dest_range: Some(
                (base_offset + attr.value_range.start)..(base_offset + attr.value_range.end),
            ),
            plain_unwrap: None,
            decoded: attr.value,
            is_embed: true,
        });
    }
}

/// Resolution of a local destination relative to a note inside `workspace_root`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedLocal {
    /// Lexically or via symlink escapes `workspace_root`.
    SandboxEscape,
    /// Stays inside `workspace_root`; `real` is `Some` when it resolves to an
    /// existing regular file inside the sandbox.
    Inside {
        normalized_rel: String,
        real: Option<PathBuf>,
    },
}

/// Resolves a raw local path component against `note_source_rel` and
/// `canonical_workspace`.
#[must_use]
pub(crate) fn resolve_local_in_workspace(
    canonical_workspace: &Path,
    note_source_rel: &str,
    raw_path: &str,
) -> ResolvedLocal {
    let decoded = decode_link_component_lossy(raw_path);
    let (mut parts, rel) = if let Some(from_root) = decoded.strip_prefix('/') {
        (Vec::new(), from_root)
    } else {
        let base: Vec<String> = note_source_rel
            .rsplit_once('/')
            .map(|(dir, _)| {
                dir.split('/')
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        (base, decoded.as_str())
    };

    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => {
                let Some(s) = seg.to_str() else {
                    return ResolvedLocal::SandboxEscape;
                };
                parts.push(s.to_owned());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return ResolvedLocal::SandboxEscape;
                }
            }
            Component::RootDir | Component::Prefix(_) => return ResolvedLocal::SandboxEscape,
        }
    }
    if parts.is_empty() {
        return ResolvedLocal::SandboxEscape;
    }

    let normalized_rel = parts.join("/");
    let candidate = parts
        .iter()
        .fold(canonical_workspace.to_path_buf(), |acc, p| acc.join(p));
    match candidate.canonicalize() {
        Ok(real) => {
            if !real.starts_with(canonical_workspace) {
                return ResolvedLocal::SandboxEscape;
            }
            let file = real.is_file().then_some(real);
            ResolvedLocal::Inside {
                normalized_rel,
                real: file,
            }
        }
        Err(_) => ResolvedLocal::Inside {
            normalized_rel,
            real: None,
        },
    }
}

/// Looks up a target workspace-relative path in `target_map`, falling back to a
/// unique case-insensitive match when no exact match exists.
#[must_use]
pub(crate) fn lookup_batch_target<'a>(
    target_map: &'a BTreeMap<String, String>,
    folded: &HashMap<String, Vec<String>>,
    normalized_rel: &str,
) -> Option<&'a str> {
    if let Some(out) = target_map.get(normalized_rel) {
        return Some(out.as_str());
    }
    let matches = folded.get(&normalized_rel.to_lowercase())?;
    if matches.len() == 1 {
        return target_map.get(&matches[0]).map(String::as_str);
    }
    None
}

/// Builds a case-folded lookup table for [`lookup_batch_target`].
#[must_use]
pub(crate) fn build_folded_map(
    target_map: &BTreeMap<String, String>,
) -> HashMap<String, Vec<String>> {
    let mut folded: HashMap<String, Vec<String>> = HashMap::new();
    for source in target_map.keys() {
        folded
            .entry(source.to_lowercase())
            .or_default()
            .push(source.clone());
    }
    folded
}

/// Computes the relative path from `from_output` to `to_output` (both `/`-separated
/// batch-relative output paths). Uses `encode_markdown_path` when `markdown_uri`
/// is true (keeps readable UTF-8), or full URI percent-encoding otherwise.
#[must_use]
pub(crate) fn relative_output_href(
    from_output: &str,
    to_output: &str,
    markdown_uri: bool,
) -> String {
    let from_parts: Vec<&str> = from_output.split('/').collect();
    let from_dirs = &from_parts[..from_parts.len().saturating_sub(1)];
    let to_parts: Vec<&str> = to_output.split('/').collect();
    let to_dirs = &to_parts[..to_parts.len().saturating_sub(1)];
    let common = from_dirs
        .iter()
        .zip(to_dirs.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let up = "../".repeat(from_dirs.len() - common);
    let tail = to_parts[common..].join("/");
    let encoded = if markdown_uri {
        encode_markdown_path(&tail)
    } else {
        encode_path(&tail)
    };
    format!("{up}{encoded}")
}

/// Returns `true` if `path` has a `.md` or `.markdown` extension (ASCII case-insensitive).
#[must_use]
pub(crate) fn is_markdown_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

/// Rewrites cross-note links on a Pandoc JSON AST in place according to `policy`.
pub(crate) fn rewrite_pandoc_batch_links(
    value: &mut Value,
    canonical_workspace: &Path,
    source_rel: &str,
    output_rel: &str,
    target_map: &BTreeMap<String, String>,
    folded: &HashMap<String, Vec<String>>,
    policy: LinkPolicy,
) -> Vec<BatchWarning> {
    let mut ctx = AstLinkCtx {
        canonical_workspace,
        source_rel,
        output_rel,
        target_map,
        folded,
        policy,
        warnings: Vec::new(),
    };
    ctx.walk(value);
    ctx.warnings
}

struct AstLinkCtx<'a> {
    canonical_workspace: &'a Path,
    source_rel: &'a str,
    output_rel: &'a str,
    target_map: &'a BTreeMap<String, String>,
    folded: &'a HashMap<String, Vec<String>>,
    policy: LinkPolicy,
    warnings: Vec<BatchWarning>,
}

impl AstLinkCtx<'_> {
    fn walk(&mut self, value: &mut Value) {
        match value {
            Value::Object(map) => {
                if matches!(
                    map.get("t").and_then(Value::as_str),
                    Some("RawBlock" | "RawInline")
                ) {
                    return;
                }
                for child in map.values_mut() {
                    self.walk(child);
                }
            }
            Value::Array(items) => {
                let mut rewritten = Vec::with_capacity(items.len());
                for mut item in std::mem::take(items) {
                    if item.get("t").and_then(Value::as_str) == Some("Link") {
                        if self.rewrite_link(&mut item) {
                            rewritten.push(item);
                        } else if let Some(Value::Array(inlines)) =
                            item.pointer_mut("/c/1").map(Value::take)
                        {
                            rewritten.extend(inlines);
                        }
                    } else {
                        self.walk(&mut item);
                        rewritten.push(item);
                    }
                }
                *items = rewritten;
            }
            _ => {}
        }
    }

    fn rewrite_link(&mut self, link: &mut Value) -> bool {
        let Some(content) = link.get_mut("c") else {
            return true;
        };
        if let Some(text) = content.get_mut(1) {
            self.walk(text);
        }
        let url = content
            .pointer("/2/0")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let Some((path_part, suffix_part)) = split_local_destination(&url) else {
            return true;
        };
        match resolve_local_in_workspace(self.canonical_workspace, self.source_rel, path_part) {
            ResolvedLocal::SandboxEscape => {
                self.warnings.push(BatchWarning {
                    kind: BatchWarningKind::SandboxEscape,
                    source: self.source_rel.to_owned(),
                    target: url,
                    message: "link target escapes workspace sandbox".to_owned(),
                });
                self.policy != LinkPolicy::Plain
            }
            ResolvedLocal::Inside {
                normalized_rel,
                real,
            } => {
                if let Some(target_out) =
                    lookup_batch_target(self.target_map, self.folded, &normalized_rel)
                {
                    if self.policy == LinkPolicy::Plain {
                        return false;
                    }
                    let new_url = format!(
                        "{}{suffix_part}",
                        relative_output_href(self.output_rel, target_out, false)
                    );
                    if let Some(slot) = content.pointer_mut("/2/0") {
                        *slot = Value::String(new_url);
                    }
                    return true;
                }
                if real.is_some() {
                    if is_markdown_path(&normalized_rel) {
                        self.warnings.push(BatchWarning {
                            kind: BatchWarningKind::OutOfBatchLink,
                            source: self.source_rel.to_owned(),
                            target: url,
                            message: format!(
                                "link points to note outside this batch ({normalized_rel})"
                            ),
                        });
                        return self.policy != LinkPolicy::Plain;
                    }
                    true
                } else {
                    self.warnings.push(BatchWarning {
                        kind: BatchWarningKind::BrokenLink,
                        source: self.source_rel.to_owned(),
                        target: url,
                        message: format!("broken local link ({normalized_rel})"),
                    });
                    self.policy != LinkPolicy::Plain
                }
            }
        }
    }
}
