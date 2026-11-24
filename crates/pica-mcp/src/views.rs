//! JSON representations shared by MCP tools and resources.

use pica_editor::DocumentSession;
use pica_export::{AstOptions, to_pandoc};
use pica_workspace::{WorkspaceIndex, WorkspaceLink, WorkspacePath};
use serde_json::{Value, json};

use crate::revision::RevisionToken;

/// The safe, local-only Pandoc AST of the current in-memory document.
pub(crate) fn ast_value(
    path: &WorkspacePath,
    revision: RevisionToken,
    document: &DocumentSession,
) -> Value {
    let ast = to_pandoc(document.syntax(), document.text(), &AstOptions::default());
    json!({
        "path": path.as_str(),
        "revision": revision.get(),
        "ast": ast.as_value(),
    })
}

/// Incoming and outgoing local links from one immutable workspace index.
pub(crate) fn backlinks_value(
    path: &WorkspacePath,
    revision: RevisionToken,
    index: &WorkspaceIndex,
) -> Value {
    let incoming: Vec<Value> = index.backlinks(path).into_iter().map(link_value).collect();
    let outgoing: Vec<Value> = index
        .document(path)
        .map(|document| document.links().iter().map(link_value).collect())
        .unwrap_or_default();
    json!({
        "path": path.as_str(),
        "revision": revision.get(),
        "incoming": incoming,
        "outgoing": outgoing,
        "skipped": index.skipped.iter().map(|path| path.as_str()).collect::<Vec<_>>(),
    })
}

fn link_value(link: &WorkspaceLink) -> Value {
    json!({
        "source": link.source.as_str(),
        "destination": link.destination,
        "raw": link.raw,
        "span": { "start": link.span.start.get(), "end": link.span.end.get() },
        "edit_span": { "start": link.edit_span.start.get(), "end": link.edit_span.end.get() },
        "suffix": link.suffix,
        "target": link.target.as_ref().map(WorkspacePath::as_str),
        "status": match link.status {
            pica_workspace::LinkStatus::Valid => "valid",
            pica_workspace::LinkStatus::Missing => "missing",
            pica_workspace::LinkStatus::Invalid => "invalid",
        },
    })
}
