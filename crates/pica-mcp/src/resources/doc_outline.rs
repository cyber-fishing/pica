//! The `pica://doc/{path}/outline` template.

use pica_workspace::{WorkspaceError, WorkspaceSession};

use super::{Resource, ResourceContext, ResourceError};
use crate::convert::percent_decode;
use crate::sections::outline_value;

const PREFIX: &str = "pica://doc/";
const SUFFIX: &str = "/outline";

pub(super) struct DocOutline;

/// The document path of an outline URI, or `None` when `uri` is not one.
///
/// `pica://doc/a/outline` is the outline of `a` only when `a` is an existing
/// Markdown file; otherwise it names the document `a/outline`, which the
/// plain document resource serves.
fn outline_target(workspace: &WorkspaceSession, uri: &str) -> Option<String> {
    let encoded = uri.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
    let decoded = percent_decode(encoded).ok()?;
    let path = workspace.resolve(&decoded).ok()?;
    (path.is_markdown() && workspace.absolute(&path).is_file()).then_some(decoded)
}

impl Resource for DocOutline {
    fn uri(&self) -> &'static str {
        "pica://doc/{path}/outline"
    }

    fn is_template(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "Document outline"
    }

    fn description(&self) -> &'static str {
        "The headings of a Markdown document with slugs and section ranges, as doc_outline \
         returns them; {path} is workspace-relative and percent-encoded."
    }

    fn mime_type(&self) -> &'static str {
        "application/json"
    }

    fn matches(&self, workspace: &WorkspaceSession, uri: &str) -> bool {
        outline_target(workspace, uri).is_some()
    }

    fn read(&self, ctx: &mut ResourceContext<'_>, uri: &str) -> Result<String, ResourceError> {
        let target = outline_target(ctx.workspace, uri).ok_or(ResourceError::NotFound)?;
        let path = ctx
            .workspace
            .resolve(&target)
            .map_err(|error| ResourceError::InvalidParams(error.to_string()))?;
        let id = ctx
            .workspace
            .open_document(&path)
            .map_err(|error| match error {
                WorkspaceError::NotFound { .. } => ResourceError::NotFound,
                other => ResourceError::InvalidParams(other.to_string()),
            })?;
        let document = ctx.workspace.document(id).ok_or(ResourceError::NotFound)?;
        Ok(outline_value(path.as_str(), document).to_string())
    }
}
