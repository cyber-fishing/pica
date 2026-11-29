//! The `pica://doc/{path}` template.

use pica_workspace::WorkspaceSession;
use pica_workspace::uri::decode_component;

use super::{Resource, ResourceContext, ResourceError};
use crate::tools::MAX_READ_BYTES;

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
        let decoded = decode_component(encoded)
            .map_err(|error| ResourceError::InvalidParams(error.to_string()))?;
        let opened = ctx.gate.open(&decoded)?;
        let text = ctx.gate.session(opened.id)?.text();
        if text.end().get() > MAX_READ_BYTES {
            return Err(ResourceError::InvalidParams(format!(
                "the document exceeds the {MAX_READ_BYTES}-byte resource limit; \
                 read it in pages with the doc_read tool"
            )));
        }
        Ok(text.to_string())
    }
}
