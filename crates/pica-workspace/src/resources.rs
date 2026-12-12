//! Revision-scoped Markdown diagnostics and sandboxed resource checks.
//!
//! The snapshot owns cheap clones of the immutable `Rope` and `SyntaxTree`.
//! Link extraction, sub-language parsing and resource I/O therefore all run
//! together off the UI thread, against exactly the revision being checked.

use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
use pica_markdown::cst::{child_of_kind, has_token, link_target, text_without_prefixes};
use pica_markdown::{
    Diagnostic, DiagnosticCode, DiagnosticSet, LintConfig, RedNode, SyntaxKind, SyntaxTree,
    TokenKind, decode_reference, diagnostics_with_lints_cancellable, unescape,
};

use crate::embedded;

use crate::media::{MediaProbeError, MediaProber};
use crate::path::WorkspacePath;
use crate::scan::ScanCancel;
use crate::session::{DocumentId, WorkspaceConfig, WorkspaceSession};

#[derive(Clone, Debug)]
pub(crate) struct Target {
    /// Markdown-unescaped destination, before URI percent decoding.
    pub(crate) destination: String,
    /// The exact destination contents, excluding optional `<...>` wrappers.
    pub(crate) raw: String,
    /// Exact source bytes of the query/fragment, including its leading token.
    pub(crate) raw_suffix: String,
    pub(crate) span: Range<BufferOffset>,
    /// The destination contents, excluding optional `<...>` wrappers.
    pub(crate) edit_span: Range<BufferOffset>,
    pub(crate) owning: Range<BufferOffset>,
    /// The target of an `![]()` embed, whose content must be media.
    pub(crate) embed: bool,
}

impl Target {
    /// The query/fragment, including its leading `?` or `#`.
    pub(crate) fn suffix(&self) -> &str {
        let path_len = self
            .destination
            .find(['#', '?'])
            .unwrap_or(self.destination.len());
        &self.destination[path_len..]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TargetPathError {
    InvalidEncoding,
    OutsideWorkspace,
}

/// An immutable off-thread analysis job for one document revision.
#[derive(Clone, Debug)]
pub struct AnalysisSnapshot {
    root: PathBuf,
    config: WorkspaceConfig,
    document: WorkspacePath,
    revision: Revision,
    text: Rope,
    syntax: SyntaxTree,
}

/// The result of checking a [`AnalysisSnapshot`].
#[derive(Clone, Debug)]
pub struct AsyncDiagnostics {
    /// The revision that was checked.
    pub revision: Revision,
    /// The findings in document order.
    pub diagnostics: DiagnosticSet,
}

impl AnalysisSnapshot {
    /// Builds the same immutable job from a detached whole-workspace scan.
    pub(crate) fn from_parts(
        root: PathBuf,
        config: WorkspaceConfig,
        document: WorkspacePath,
        revision: Revision,
        text: Rope,
        syntax: SyntaxTree,
    ) -> Self {
        Self {
            root,
            config,
            document,
            revision,
            text,
            syntax,
        }
    }

    /// The document revision this job was captured from.
    #[must_use]
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Checks Markdown, configured lints, embedded languages and local targets
    /// against the same revision. Run this on a background executor in the UI.
    #[must_use]
    pub fn check_with_lints(&self, lint: &LintConfig) -> AsyncDiagnostics {
        self.check_cancellable(lint, &ScanCancel::new())
            .unwrap_or_else(|| AsyncDiagnostics {
                revision: self.revision,
                diagnostics: DiagnosticSet::default(),
            })
    }

    /// Runs every check unless `cancel` is set. Partial findings are discarded.
    #[must_use]
    pub fn check_cancellable(
        &self,
        lint: &LintConfig,
        cancel: &ScanCancel,
    ) -> Option<AsyncDiagnostics> {
        let local = diagnostics_with_lints_cancellable(&self.syntax, &self.text, lint, || {
            cancel.is_cancelled()
        })?;
        let diagnostics = self.check_resources(cancel);
        (!cancel.is_cancelled()).then(|| AsyncDiagnostics {
            revision: self.revision,
            diagnostics: local.into_iter().chain(diagnostics).collect(),
        })
    }

    /// Parses embedded languages and checks local targets. Callers should run
    /// this on a background executor; it never mutates the document or targets.
    #[must_use]
    pub fn check(&self) -> AsyncDiagnostics {
        AsyncDiagnostics {
            revision: self.revision,
            diagnostics: self.check_resources(&ScanCancel::new()),
        }
    }

    fn check_resources(&self, cancel: &ScanCancel) -> DiagnosticSet {
        let embedded = embedded::analyse(&self.syntax, &self.text, || cancel.is_cancelled());
        let mut targets = Vec::new();
        collect_targets_cancellable(&self.syntax, &self.text, &mut targets, cancel);
        embedded
            .into_iter()
            .chain(
                targets
                    .iter()
                    .take_while(|_| !cancel.is_cancelled())
                    .filter_map(|target| {
                        check_target(&self.root, &self.config, &self.document, target)
                    }),
            )
            .collect()
    }
}

impl WorkspaceSession {
    /// Captures an immutable document snapshot. No parsing or I/O is performed.
    #[must_use]
    pub fn analysis_snapshot(&self, id: DocumentId) -> Option<AnalysisSnapshot> {
        let document = self.document(id)?;
        Some(AnalysisSnapshot {
            root: self.root.clone(),
            config: *self.config(),
            document: self.document_path(id)?.clone(),
            revision: document.revision(),
            text: document.text().clone(),
            syntax: document.syntax().clone(),
        })
    }

    /// Includes synchronous embedded-language and resource checks. Intended
    /// for CLI/MCP callers; the UI uses [`WorkspaceSession::analysis_snapshot`]
    /// on a background executor.
    #[must_use]
    pub fn diagnostics_with_resources(&self, id: DocumentId) -> DiagnosticSet {
        self.analysis_snapshot(id)
            .map_or_else(DiagnosticSet::default, |snapshot| {
                snapshot.check_with_lints(self.lint_config()).diagnostics
            })
    }
}

pub(crate) fn collect_targets_cancellable(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    out: &mut Vec<Target>,
    cancel: &ScanCancel,
) {
    let root = tree.root();
    let mut blocks = root.child_nodes();
    let mut stack = Vec::new();
    while let Some(node) = stack
        .pop()
        .or_else(|| blocks.next())
        .filter(|_| !cancel.is_cancelled())
    {
        match node.kind() {
            SyntaxKind::InlineContent => {
                // Relative inline links and images need an opening bracket.
                // References are checked at their definition below.
                if has_token(&node, TokenKind::OpenBracket) {
                    let resolved = tree.inline(source, &node);
                    collect_inline_targets(source, tree, &resolved, out, cancel);
                }
            }
            SyntaxKind::LinkReferenceDefinition => {
                if let Some(destination) = child_of_kind(&node, SyntaxKind::Destination) {
                    let raw = text_without_prefixes(source, &destination);
                    let decoded = raw
                        .strip_prefix('<')
                        .and_then(|inner| inner.strip_suffix('>'))
                        .unwrap_or(&raw);
                    push_target(out, source, &destination, unescape(decoded), false);
                }
            }
            _ => stack.extend(node.child_nodes()),
        }
    }
}

fn collect_inline_targets(
    source: &(impl TextSource + ?Sized),
    tree: &pica_markdown::SyntaxTree,
    root: &RedNode,
    out: &mut Vec<Target>,
    cancel: &ScanCancel,
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop().filter(|_| !cancel.is_cancelled()) {
        if matches!(node.kind(), SyntaxKind::Link | SyntaxKind::Image)
            && has_token(&node, TokenKind::OpenParen)
            && let (Some(destination), Some(target)) = (
                child_of_kind(&node, SyntaxKind::Destination),
                link_target(source, tree, &node),
            )
        {
            push_target(
                out,
                source,
                &destination,
                target.destination,
                node.kind() == SyntaxKind::Image,
            );
        }
        // Destinations and titles are atomic; descending into them cannot
        // reveal another link. LinkText and emphasis can.
        stack.extend(
            node.child_nodes().filter(|child| {
                !matches!(child.kind(), SyntaxKind::Destination | SyntaxKind::Title)
            }),
        );
    }
}

fn push_target(
    out: &mut Vec<Target>,
    source: &(impl TextSource + ?Sized),
    destination: &RedNode,
    decoded: String,
    embed: bool,
) {
    if is_local(&decoded) {
        let span = destination.range();
        let written = source.slice(span.clone()).into_owned();
        let wrapped = written.starts_with('<') && written.ends_with('>') && written.len() >= 2;
        let (raw, edit_span) = if wrapped {
            (
                written[1..written.len() - 1].to_owned(),
                BufferOffset::new(span.start.get() + 1)..BufferOffset::new(span.end.get() - 1),
            )
        } else {
            (written, span.clone())
        };
        let raw_suffix = raw_suffix(&raw).to_owned();
        out.push(Target {
            destination: decoded,
            raw,
            raw_suffix,
            span,
            edit_span,
            owning: owning(destination),
            embed,
        });
    }
}

/// Finds the source token that decodes to the first query/fragment delimiter.
/// Keeping that token verbatim preserves backslash escapes and entities such as
/// `&#35;` without confusing the `#` inside the entity spelling for a delimiter.
fn raw_suffix(raw: &str) -> &str {
    let mut at = 0;
    while let Some(character) = raw.get(at..).and_then(|rest| rest.chars().next()) {
        let start = at;
        let is_delimiter = match character {
            '\\' if raw
                .as_bytes()
                .get(at + 1)
                .is_some_and(u8::is_ascii_punctuation) =>
            {
                let next = raw.as_bytes()[at + 1];
                at += 2;
                matches!(next, b'#' | b'?')
            }
            '&' => {
                let reference = raw[at..]
                    .bytes()
                    .take(40)
                    .position(|byte| byte == b';')
                    .and_then(|offset| {
                        let end = at + offset + 1;
                        decode_reference(&raw[at..end]).map(|decoded| (end, decoded))
                    });
                if let Some((end, decoded)) = reference {
                    at = end;
                    decoded.starts_with(['#', '?'])
                } else {
                    at += 1;
                    false
                }
            }
            _ => {
                at += character.len_utf8();
                matches!(character, '#' | '?')
            }
        };
        if is_delimiter {
            return &raw[start..];
        }
    }
    ""
}

fn owning(node: &RedNode) -> Range<BufferOffset> {
    node.ancestors()
        .find(|node| {
            node.parent()
                .is_some_and(|parent| parent.parent().is_none())
        })
        .unwrap_or_else(|| node.clone())
        .range()
}

fn is_local(destination: &str) -> bool {
    let path = destination.split(['#', '?']).next().unwrap_or_default();
    if path.is_empty() || path.starts_with(['/', '\\']) {
        return false;
    }
    let mut chars = path.chars();
    let scheme = chars.next().is_some_and(char::is_alphabetic)
        && chars.as_str().split_once(':').is_some_and(|(tail, _)| {
            tail.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        });
    !scheme
}

pub(crate) fn resolve_target(
    document: &WorkspacePath,
    target: &Target,
) -> Result<Option<WorkspacePath>, TargetPathError> {
    let path = target
        .destination
        .split(['#', '?'])
        .next()
        .unwrap_or_default();
    let decoded =
        crate::uri::decode_component(path).map_err(|_| TargetPathError::InvalidEncoding)?;
    let mut parts: Vec<String> = document
        .parent()
        .map(|parent| parent.components().map(str::to_owned).collect())
        .unwrap_or_default();
    for component in Path::new(&decoded).components() {
        match component {
            Component::Normal(part) => {
                let Some(part) = part.to_str() else {
                    return Err(TargetPathError::InvalidEncoding);
                };
                parts.push(part.to_owned());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err(TargetPathError::OutsideWorkspace);
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(TargetPathError::OutsideWorkspace);
            }
        }
    }
    Ok((!parts.is_empty()).then(|| WorkspacePath::from_normalized(parts.join("/"))))
}

fn check_target(
    root: &Path,
    config: &WorkspaceConfig,
    document: &WorkspacePath,
    target: &Target,
) -> Option<Diagnostic> {
    let path = match resolve_target(document, target) {
        Ok(Some(path)) => path,
        Ok(None) => return None,
        Err(TargetPathError::InvalidEncoding) => {
            return Some(resource_diagnostic(
                target,
                "percent_encoding",
                format!(
                    "Local target has invalid percent-encoding: {}",
                    target.destination
                ),
            ));
        }
        Err(TargetPathError::OutsideWorkspace) => {
            return Some(resource_diagnostic(
                target,
                "outside",
                "Local target is outside the workspace",
            ));
        }
    };
    match crate::sandbox::check_real(root, &path, Path::new(path.as_str())) {
        Ok(real) => match std::fs::metadata(&real) {
            Ok(metadata) if target.embed && metadata.is_file() => {
                check_embed(root, config, &path, target)
            }
            Ok(_) => None,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Some(resource_diagnostic(
                    target,
                    "missing",
                    format!("Local target does not exist: {}", target.destination),
                ))
            }
            Err(error) => Some(resource_diagnostic(
                target,
                "uninspectable",
                format!("Local target cannot be inspected: {error}"),
            )),
        },
        Err(_) => Some(resource_diagnostic(
            target,
            "unresolvable",
            format!(
                "Local target is outside the workspace or unresolvable: {}",
                target.destination
            ),
        )),
    }
}

/// An embed whose existing target is not an image, audio or video is the one
/// `media_mismatch` diagnostic of that target. Files that are
/// hidden, unreadable or recognised stay quiet: the island shows its own state.
fn check_embed(
    root: &Path,
    config: &WorkspaceConfig,
    path: &WorkspacePath,
    target: &Target,
) -> Option<Diagnostic> {
    let prober = MediaProber::new(root.to_path_buf(), *config);
    match prober.probe(path) {
        Err(MediaProbeError::Unrecognised) => Some(resource_diagnostic(
            target,
            "media_mismatch",
            format!(
                "Embedded file is not a recognised image, audio or video: {}",
                target.destination
            ),
        )),
        _ => None,
    }
}

fn resource_diagnostic(
    target: &Target,
    issue: &'static str,
    message: impl Into<String>,
) -> Diagnostic {
    Diagnostic::new(
        DiagnosticCode::Vmd203,
        target.span.clone(),
        target.owning.clone(),
        vec![
            ("target".to_owned(), target.destination.clone()),
            ("issue".to_owned(), issue.to_owned()),
        ],
        message,
    )
}
