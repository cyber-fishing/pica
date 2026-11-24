//! Sandboxed embedded-language and local-resource diagnostics.
//!
//! The snapshot owns cheap clones of the immutable `Rope` and `SyntaxTree`.
//! Link extraction, sub-language parsing and resource I/O therefore all run
//! together off the UI thread, against exactly the revision being checked.

use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
use pica_markdown::cst::{child_of_kind, has_token, link_target, text_without_prefixes};
use pica_markdown::{
    Diagnostic, DiagnosticCode, DiagnosticSet, RedNode, SyntaxKind, SyntaxTree, TokenKind, unescape,
};

use crate::embedded;

use crate::path::WorkspacePath;
use crate::session::{DocumentId, WorkspaceSession};

#[derive(Clone, Debug)]
struct Target {
    destination: String,
    span: Range<BufferOffset>,
    owning: Range<BufferOffset>,
}

/// An immutable off-thread analysis job for one document revision.
#[derive(Clone, Debug)]
pub struct AnalysisSnapshot {
    root: PathBuf,
    document: WorkspacePath,
    revision: Revision,
    text: Rope,
    syntax: SyntaxTree,
}

/// The result of checking a [`AnalysisSnapshot`].
#[derive(Clone, Debug)]
pub struct AsyncDiagnostics {
    /// The revision whose targets were checked.
    pub revision: Revision,
    /// Missing or unsafe local targets and invalid embedded languages, in
    /// document order.
    pub diagnostics: DiagnosticSet,
}

impl AnalysisSnapshot {
    /// The document revision this job was captured from.
    #[must_use]
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Parses embedded languages and checks local targets. Callers should run
    /// this on a background executor; it never mutates the document or targets.
    #[must_use]
    pub fn check(&self) -> AsyncDiagnostics {
        let diagnostics = embedded::analyse(&self.syntax, &self.text)
            .iter()
            .cloned()
            .chain(
                targets(&self.syntax, &self.text)
                    .iter()
                    .filter_map(|target| check_target(&self.root, &self.document, target)),
            )
            .collect();
        AsyncDiagnostics {
            revision: self.revision,
            diagnostics,
        }
    }
}

impl WorkspaceSession {
    /// Captures an immutable document snapshot. No parsing or I/O is performed.
    #[must_use]
    pub fn analysis_snapshot(&self, id: DocumentId) -> Option<AnalysisSnapshot> {
        let document = self.document(id)?;
        Some(AnalysisSnapshot {
            root: self.root.clone(),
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
        let Some(document) = self.document(id) else {
            return DiagnosticSet::default();
        };
        let local = self.diagnostics(document);
        let Some(snapshot) = self.analysis_snapshot(id) else {
            return local;
        };
        local
            .iter()
            .cloned()
            .chain(snapshot.check().diagnostics.iter().cloned())
            .collect()
    }
}

fn targets(tree: &SyntaxTree, source: &(impl TextSource + ?Sized)) -> Vec<Target> {
    let mut out = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::InlineContent => {
                let resolved = tree.inline(source, &node);
                collect_inline_targets(source, tree, &resolved, &mut out);
            }
            SyntaxKind::LinkReferenceDefinition => {
                if let Some(destination) = child_of_kind(&node, SyntaxKind::Destination) {
                    let raw = text_without_prefixes(source, &destination);
                    let decoded = raw
                        .strip_prefix('<')
                        .and_then(|inner| inner.strip_suffix('>'))
                        .unwrap_or(&raw);
                    push_target(&mut out, &destination, unescape(decoded));
                }
            }
            _ => stack.extend(node.child_nodes()),
        }
    }
    out
}

fn collect_inline_targets(
    source: &(impl TextSource + ?Sized),
    tree: &pica_markdown::SyntaxTree,
    root: &RedNode,
    out: &mut Vec<Target>,
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        if matches!(node.kind(), SyntaxKind::Link | SyntaxKind::Image)
            && has_token(&node, TokenKind::OpenParen)
        {
            if let (Some(destination), Some(target)) = (
                child_of_kind(&node, SyntaxKind::Destination),
                link_target(source, tree, &node),
            ) {
                push_target(out, &destination, target.destination);
            }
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

fn push_target(out: &mut Vec<Target>, destination: &RedNode, decoded: String) {
    if is_local(&decoded) {
        out.push(Target {
            destination: decoded,
            span: destination.range(),
            owning: owning(destination),
        });
    }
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

fn check_target(root: &Path, document: &WorkspacePath, target: &Target) -> Option<Diagnostic> {
    let path = target
        .destination
        .split(['#', '?'])
        .next()
        .unwrap_or_default();
    let Some(decoded) = percent_decode(path) else {
        return Some(resource_diagnostic(
            target,
            format!(
                "Local target has invalid percent-encoding: {}",
                target.destination
            ),
        ));
    };
    let mut parts: Vec<String> = document
        .parent()
        .map(|parent| parent.components().map(str::to_owned).collect())
        .unwrap_or_default();
    for component in Path::new(&decoded).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return Some(resource_diagnostic(
                        target,
                        "Local target is outside the workspace",
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Some(resource_diagnostic(
                    target,
                    "Local encoded target is outside the workspace",
                ));
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    let path = WorkspacePath::from_normalized(parts.join("/"));
    match crate::sandbox::check_real(root, &path, Path::new(path.as_str())) {
        Ok(real) => match std::fs::metadata(real) {
            Ok(_) => None,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Some(resource_diagnostic(
                    target,
                    format!("Local target does not exist: {}", target.destination),
                ))
            }
            Err(error) => Some(resource_diagnostic(
                target,
                format!("Local target cannot be inspected: {error}"),
            )),
        },
        Err(_) => Some(resource_diagnostic(
            target,
            format!(
                "Local target is outside the workspace or unresolvable: {}",
                target.destination
            ),
        )),
    }
}

fn percent_decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        if byte == b'%' {
            let hex = bytes.get(at + 1..at + 3)?;
            let high = char::from(hex[0]).to_digit(16)?;
            let low = char::from(hex[1]).to_digit(16)?;
            out.push(u8::try_from((high << 4) | low).ok()?);
            at += 3;
        } else {
            out.push(byte);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn resource_diagnostic(target: &Target, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(
        DiagnosticCode::Vmd203,
        target.span.clone(),
        target.owning.clone(),
        vec![("target".to_owned(), target.destination.clone())],
        message,
    )
}
