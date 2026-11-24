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
        let gate = &mut ctx.gate;
        // Only documents the file tree lists are reported, like everywhere
        // else: a hidden or ignored file the host happens to have open is not
        // revealed to the agent.
        let listed: Vec<_> = gate
            .workspace
            .open_documents()
            .filter(|(_, path)| gate.workspace.is_listed(path).unwrap_or(false))
            .map(|(id, path)| (id, path.clone()))
            .collect();
        let mut open = Vec::new();
        for (id, path) in listed {
            let Some(document) = gate.workspace.document(id) else {
                continue;
            };
            let (revision, dirty) = (document.revision(), document.is_dirty());
            open.push(json!({
                "path": path.as_str(),
                "revision": gate.ledger.token(id, revision).get(),
                "dirty": dirty,
            }));
        }
        Ok(json!({
            "root": gate.workspace.root().to_string_lossy(),
            "mode": ctx.mode.as_str(),
            "open_documents": open,
        })
        .to_string())
    }
}
