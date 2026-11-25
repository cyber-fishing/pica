//! `pica://editor/active`: the Live desktop's active pane snapshot.

use crate::live::ACTIVE_URI;
use crate::resources::{Resource, ResourceContext, ResourceError};

pub(crate) struct EditorActive;

impl Resource for EditorActive {
    fn uri(&self) -> &'static str {
        ACTIVE_URI
    }

    fn is_template(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "Active editor"
    }

    fn description(&self) -> &'static str {
        "The Live active path, revision, selection, selected Markdown, section and visible lines."
    }

    fn mime_type(&self) -> &'static str {
        "application/json"
    }

    fn live_only(&self) -> bool {
        true
    }

    fn matches(&self, _workspace: &pica_workspace::WorkspaceSession, uri: &str) -> bool {
        uri == ACTIVE_URI
    }

    fn read(&self, ctx: &mut ResourceContext<'_>, _uri: &str) -> Result<String, ResourceError> {
        let value = ctx.editor_context.as_ref().ok_or(ResourceError::NotFound)?;
        serde_json::to_string(value)
            .map_err(|error| ResourceError::InvalidParams(error.to_string()))
    }
}
