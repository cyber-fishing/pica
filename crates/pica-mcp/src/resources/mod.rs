//! The resource registry. A resource is one file implementing [`Resource`] plus
//! one line in [`registry`].

use pica_workspace::WorkspaceSession;
use serde_json::{Value, json};

use crate::error::{ErrorCode, ToolFailure};
use crate::gate::DocGate;
use crate::server::WriteMode;

mod doc;
pub(crate) mod doc_metadata;
mod doc_outline;
mod editor;
mod workspace_info;
mod workspace_tree;

/// What a resource may read.
pub(crate) struct ResourceContext<'a> {
    pub(crate) gate: DocGate<'a>,
    pub(crate) mode: WriteMode,
    /// Live-only active pane snapshot.
    pub(crate) editor_context: &'a Option<Value>,
}

/// Why a resource could not be read.
#[derive(Debug)]
pub(crate) enum ResourceError {
    /// The URI matches but nothing exists behind it.
    NotFound,
    /// The URI is malformed: a JSON-RPC `-32602`.
    InvalidParams(String),
    /// The document cannot be served because it changed on disk while the
    /// editor holds unsaved changes (`DISK_CONFLICT`).
    DiskConflict(String),
}

/// The one mapping of a document gate failure to a resource error.
impl From<ToolFailure> for ResourceError {
    fn from(failure: ToolFailure) -> Self {
        match failure.code {
            ErrorCode::NotFound => Self::NotFound,
            ErrorCode::DiskConflict => Self::DiskConflict(failure.message),
            _ => Self::InvalidParams(failure.message),
        }
    }
}

/// One static resource or one URI template.
pub(crate) trait Resource {
    /// The URI, or the URI template when [`Resource::is_template`].
    fn uri(&self) -> &'static str;
    /// Whether [`Resource::uri`] is a template.
    fn is_template(&self) -> bool;
    /// A short name.
    fn name(&self) -> &'static str;
    /// A description for the model.
    fn description(&self) -> &'static str;
    /// The MIME type of the contents.
    fn mime_type(&self) -> &'static str;
    /// Whether only a Live desktop advertises and serves this resource.
    fn live_only(&self) -> bool {
        false
    }
    /// Whether this resource serves `uri`. The workspace is readable because
    /// some URIs are ambiguous until it says what exists.
    fn matches(&self, workspace: &WorkspaceSession, uri: &str) -> bool;
    /// The text behind `uri`.
    fn read(&self, ctx: &mut ResourceContext<'_>, uri: &str) -> Result<String, ResourceError>;

    /// The `resources/list` or `resources/templates/list` entry.
    fn descriptor(&self) -> Value {
        let key = if self.is_template() {
            "uriTemplate"
        } else {
            "uri"
        };
        json!({
            key: self.uri(),
            "name": self.name(),
            "description": self.description(),
            "mimeType": self.mime_type(),
        })
    }
}

/// Every resource, in listing order. Adding one is one line here.
pub(crate) fn registry() -> Vec<Box<dyn Resource>> {
    vec![
        Box::new(workspace_info::WorkspaceInfo),
        Box::new(workspace_tree::WorkspaceTree),
        Box::new(editor::EditorActive),
        Box::new(doc_outline::DocOutline),
        Box::new(doc_metadata::DocFrontmatterResource),
        Box::new(doc_metadata::DocAstResource),
        Box::new(doc_metadata::DocBacklinksResource),
        Box::new(doc::Doc),
    ]
}
