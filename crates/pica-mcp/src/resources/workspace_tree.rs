//! `pica://workspace/tree`.

use pica_workspace::WorkspaceSession;
use serde_json::json;

use super::{Resource, ResourceContext, ResourceError};

const URI: &str = "pica://workspace/tree";

pub(super) struct WorkspaceTree;

impl Resource for WorkspaceTree {
    fn uri(&self) -> &'static str {
        URI
    }

    fn is_template(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "Workspace tree"
    }

    fn description(&self) -> &'static str {
        "Every Markdown file in the workspace, honouring .gitignore."
    }

    fn mime_type(&self) -> &'static str {
        "application/json"
    }

    fn matches(&self, _workspace: &WorkspaceSession, uri: &str) -> bool {
        uri == URI
    }

    fn read(&self, ctx: &mut ResourceContext<'_>, _uri: &str) -> Result<String, ResourceError> {
        let files = ctx
            .gate
            .workspace
            .markdown_files()
            .map_err(|error| ResourceError::InvalidParams(error.to_string()))?;
        let files: Vec<&str> = files.iter().map(|path| path.as_str()).collect();
        Ok(json!({ "markdown_files": files }).to_string())
    }
}
