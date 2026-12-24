//! Revision-scoped Markdown diagnostics and sandboxed resource checks.
//!
//! The snapshot owns cheap clones of the immutable `Rope` and `SyntaxTree`.
//! Link extraction, sub-language parsing and resource I/O therefore all run
//! together off the UI thread, against exactly the revision being checked.

use std::collections::HashMap;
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
    /// Builds an immutable analysis job for a trial/in-memory document snapshot
    /// (for example pre-commit write verification gates in `pica-mcp`).
    #[must_use]
    pub fn for_trial(
        root: PathBuf,
        config: WorkspaceConfig,
        document: WorkspacePath,
        revision: Revision,
        text: Rope,
        syntax: SyntaxTree,
    ) -> Self {
        Self::from_parts(root, config, document, revision, text, syntax)
    }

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

    /// Runs only the fast tier (microsecond block-cached structural and lint rules;
    /// zero LaTeX/Mermaid parsing and zero filesystem probing).
    #[must_use]
    pub fn check_fast(&self, lint: &LintConfig) -> AsyncDiagnostics {
        self.check_fast_cancellable(lint, &ScanCancel::new())
            .unwrap_or_else(|| AsyncDiagnostics {
                revision: self.revision,
                diagnostics: DiagnosticSet::default(),
            })
    }

    /// Runs only the fast tier unless `cancel` is set.
    #[must_use]
    pub fn check_fast_cancellable(
        &self,
        lint: &LintConfig,
        cancel: &ScanCancel,
    ) -> Option<AsyncDiagnostics> {
        let diagnostics =
            diagnostics_with_lints_cancellable(&self.syntax, &self.text, lint, || {
                cancel.is_cancelled()
            })?;
        (!cancel.is_cancelled()).then_some(AsyncDiagnostics {
            revision: self.revision,
            diagnostics,
        })
    }

    /// Runs only the slow tier (LaTeX `VMD201`, Mermaid `VMD202`, and local
    /// filesystem probing `VMD203`) unless `cancel` is set.
    #[must_use]
    pub fn check_slow_cancellable(&self, cancel: &ScanCancel) -> Option<AsyncDiagnostics> {
        let diagnostics = self.check_resources(cancel);
        (!cancel.is_cancelled()).then_some(AsyncDiagnostics {
            revision: self.revision,
            diagnostics,
        })
    }

    /// Runs every check unless `cancel` is set. Partial findings are discarded.
    #[must_use]
    pub fn check_cancellable(
        &self,
        lint: &LintConfig,
        cancel: &ScanCancel,
    ) -> Option<AsyncDiagnostics> {
        self.check_cancellable_with_deps(lint, cancel)
            .map(|(report, _)| report)
    }

    /// Runs every check and returns all referenced in-workspace local resource
    /// targets for reverse dependency cache tracking.
    pub(crate) fn check_cancellable_with_deps(
        &self,
        lint: &LintConfig,
        cancel: &ScanCancel,
    ) -> Option<(AsyncDiagnostics, Vec<WorkspacePath>)> {
        let local = diagnostics_with_lints_cancellable(&self.syntax, &self.text, lint, || {
            cancel.is_cancelled()
        })?;
        let (diagnostics, deps) = self.check_resources_with_deps(cancel);
        (!cancel.is_cancelled()).then(|| {
            (
                AsyncDiagnostics {
                    revision: self.revision,
                    diagnostics: local.into_iter().chain(diagnostics).collect(),
                },
                deps,
            )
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
        self.check_resources_with_deps(cancel).0
    }

    fn check_resources_with_deps(
        &self,
        cancel: &ScanCancel,
    ) -> (DiagnosticSet, Vec<WorkspacePath>) {
        let embedded = embedded::analyse(&self.syntax, &self.text, || cancel.is_cancelled());
        // Reuse only within this scan. An embed needs a media probe even
        // when the path was already checked as an ordinary Markdown link.
        let mut links = HashMap::new();
        let mut images = HashMap::new();
        let mut findings = Vec::new();
        let mut deps = std::collections::BTreeSet::new();
        visit_destinations(
            &self.syntax,
            &self.text,
            cancel,
            DestinationScope::Written,
            |node, dest, embed| {
                if !is_local(&dest) {
                    return;
                }
                if let Ok(Some(resolved)) = resolve_target(&self.document, &dest) {
                    deps.insert(resolved);
                }
                let cache = if embed { &mut images } else { &mut links };
                let probe = || check_target(&self.root, &self.config, &self.document, &dest, embed);
                let issue = if let Some(hit) = cache.get(&dest) {
                    hit
                } else if cache.len() < 512 && dest.len() <= 512 {
                    cache.entry(dest.clone()).or_insert_with(probe)
                } else {
                    &probe()
                };
                if let Some((issue, message)) = issue {
                    findings.push(Diagnostic::new(
                        DiagnosticCode::Vmd203,
                        node.range(),
                        owning(node),
                        vec![
                            ("target".to_owned(), dest),
                            ("issue".to_owned(), (*issue).to_owned()),
                        ],
                        message.clone(),
                    ));
                }
            },
        );
        (
            embedded.into_iter().chain(findings).collect(),
            deps.into_iter().collect(),
        )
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DestinationScope {
    /// Local diagnostics and rename planning visit reference definitions
    /// once, with the exact spelling of the destination.
    Written,
    /// Publishing needs all image *uses*, including reference-style images.
    Images,
}

/// Visits destinations without retaining the CST nodes or all the targets.
/// The node is the written destination, or the image for a reference use.
pub(crate) fn visit_destinations(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    cancel: &ScanCancel,
    scope: DestinationScope,
    mut visit: impl FnMut(&RedNode, String, bool),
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
                    visit_inline(source, tree, &resolved, cancel, scope, &mut visit);
                }
            }
            SyntaxKind::LinkReferenceDefinition if scope == DestinationScope::Written => {
                if let Some(destination) = child_of_kind(&node, SyntaxKind::Destination) {
                    let raw = text_without_prefixes(source, &destination);
                    let decoded = raw
                        .strip_prefix('<')
                        .and_then(|inner| inner.strip_suffix('>'))
                        .unwrap_or(&raw);
                    visit(&destination, unescape(decoded), false);
                }
            }
            _ => stack.extend(node.child_nodes()),
        }
    }
}

fn visit_inline(
    source: &(impl TextSource + ?Sized),
    tree: &SyntaxTree,
    root: &RedNode,
    cancel: &ScanCancel,
    scope: DestinationScope,
    visit: &mut impl FnMut(&RedNode, String, bool),
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop().filter(|_| !cancel.is_cancelled()) {
        let is_image = node.kind() == SyntaxKind::Image;
        if scope == DestinationScope::Images {
            if is_image && let Some(target) = link_target(source, tree, &node) {
                visit(&node, target.destination, true);
            }
        } else if (is_image || node.kind() == SyntaxKind::Link)
            && has_token(&node, TokenKind::OpenParen)
            && let (Some(destination), Some(target)) = (
                child_of_kind(&node, SyntaxKind::Destination),
                link_target(source, tree, &node),
            )
        {
            visit(&destination, target.destination, is_image);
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

impl Target {
    pub(crate) fn written(
        source: &(impl TextSource + ?Sized),
        destination: &RedNode,
        decoded: String,
    ) -> Self {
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
        Self {
            destination: decoded,
            raw,
            raw_suffix,
            span,
            edit_span,
        }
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

pub(crate) fn is_local(destination: &str) -> bool {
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
    destination: &str,
) -> Result<Option<WorkspacePath>, TargetPathError> {
    let path = destination.split(['#', '?']).next().unwrap_or_default();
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
    destination: &str,
    embed: bool,
) -> Option<(&'static str, String)> {
    let path = match resolve_target(document, destination) {
        Ok(Some(path)) => path,
        Ok(None) => return None,
        Err(TargetPathError::InvalidEncoding) => {
            return Some((
                "percent_encoding",
                format!("Local target has invalid percent-encoding: {destination}"),
            ));
        }
        Err(TargetPathError::OutsideWorkspace) => {
            return Some((
                "outside",
                "Local target is outside the workspace".to_owned(),
            ));
        }
    };
    let Ok(real) = crate::sandbox::check_real(root, &path, Path::new(path.as_str())) else {
        return Some((
            "unresolvable",
            format!("Local target is outside the workspace or unresolvable: {destination}"),
        ));
    };
    match std::fs::metadata(&real) {
        Ok(metadata) if embed && metadata.is_file() => {
            // Hidden and unreadable embeds display their own island state.
            let prober = MediaProber::new(root.to_path_buf(), *config);
            matches!(prober.probe(&path), Err(MediaProbeError::Unrecognised)).then(|| {
                (
                    "media_mismatch",
                    format!(
                        "Embedded file is not a recognised image, audio or video: {destination}"
                    ),
                )
            })
        }
        Ok(_) => None,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some((
            "missing",
            format!("Local target does not exist: {destination}"),
        )),
        Err(error) => Some((
            "uninspectable",
            format!("Local target cannot be inspected: {error}"),
        )),
    }
}
