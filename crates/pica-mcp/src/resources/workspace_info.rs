//! `pica://workspace/info`.

use pica_workspace::WorkspaceSession;
use serde_json::json;

use super::{Resource, ResourceContext, ResourceError};

const URI: &str = "pica://workspace/info";

pub(super) struct WorkspaceInfo;

impl Resource for WorkspaceInfo {
    fn uri(&self) -> &'static str {
        URI
    }

    fn is_template(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "Workspace info"
    }

    fn description(&self) -> &'static str {
        "The workspace root, the write mode and the open documents with their revisions."
    }

    fn mime_type(&self) -> &'static str {
        "application/json"
    }

    fn matches(&self, _workspace: &WorkspaceSession, uri: &str) -> bool {
        uri == URI
    }

    fn read(&self, ctx: &mut ResourceContext<'_>, _uri: &str) -> Result<String, ResourceError> {
        let workspace = &*ctx.workspace;
        let open: Vec<_> = workspace
            .open_documents()
            .filter_map(|(id, path)| {
                let document = workspace.document(id)?;
                Some(json!({
                    "path": path.as_str(),
                    "revision": document.revision().get(),
                    "dirty": document.is_dirty(),
                }))
            })
            .collect();
        Ok(json!({
            "root": workspace.root().to_string_lossy(),
            "mode": ctx.mode.as_str(),
            "open_documents": open,
        })
        .to_string())
    }
}
