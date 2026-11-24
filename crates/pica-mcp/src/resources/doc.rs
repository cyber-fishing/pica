//! The `pica://doc/{path}` template.

use pica_workspace::{WorkspaceError, WorkspaceSession};

use super::{Resource, ResourceContext, ResourceError};
use crate::convert::percent_decode;

const PREFIX: &str = "pica://doc/";

pub(super) struct Doc;

impl Resource for Doc {
    fn uri(&self) -> &'static str {
        "pica://doc/{path}"
    }

    fn is_template(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "Document"
    }

    fn description(&self) -> &'static str {
        "The current in-memory text of a document; {path} is workspace-relative and percent-encoded."
    }

    fn mime_type(&self) -> &'static str {
        "text/markdown"
    }

    fn matches(&self, _workspace: &WorkspaceSession, uri: &str) -> bool {
        uri.starts_with(PREFIX)
    }

    fn read(&self, ctx: &mut ResourceContext<'_>, uri: &str) -> Result<String, ResourceError> {
        let encoded = uri.strip_prefix(PREFIX).unwrap_or(uri);
        let decoded = percent_decode(encoded).map_err(ResourceError::InvalidParams)?;
        let open = |workspace: &mut WorkspaceSession| {
            let path = workspace.resolve(&decoded)?;
            workspace.open_document(&path)
        };
        let id = open(ctx.workspace).map_err(|error| match error {
            WorkspaceError::NotFound { .. } => ResourceError::NotFound,
            other => ResourceError::InvalidParams(other.to_string()),
        })?;
        ctx.workspace
            .document(id)
            .map(|document| document.text().to_string())
            .ok_or(ResourceError::NotFound)
    }
}
