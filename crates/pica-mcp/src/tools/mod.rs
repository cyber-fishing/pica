//! The tool registry. A tool is one file implementing [`Tool`] plus one line in
//! [`registry`]; the dispatcher never changes.

use pica_workspace::WorkspaceSession;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::error::ToolError;
use crate::proposal::ProposalStore;
use crate::server::WriteMode;

mod doc_apply_edits;
mod doc_create;
mod doc_read;
mod doc_rename;
mod workspace_list;
mod workspace_search;

/// Whether a tool can change the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolKind {
    /// Reads only.
    Read,
    /// Writes, and therefore passes through the write gate.
    Write,
}

/// What a tool may touch while it runs.
pub(crate) struct ToolContext<'a> {
    pub(crate) workspace: &'a mut WorkspaceSession,
    pub(crate) mode: WriteMode,
    pub(crate) client: &'a str,
    pub(crate) proposals: &'a mut ProposalStore,
}

/// One MCP tool.
pub(crate) trait Tool {
    /// The tool name clients call.
    fn name(&self) -> &'static str;
    /// A description for the model.
    fn description(&self) -> &'static str;
    /// The JSON Schema of the arguments; see [`object_schema`].
    fn input_schema(&self) -> Value;
    /// Whether the tool reads or writes.
    fn kind(&self) -> ToolKind;
    /// Runs the tool. `args` is the raw `arguments` object.
    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError>;
}

/// Every tool, in listing order. Adding a tool is one line here.
pub(crate) fn registry() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(workspace_search::WorkspaceSearch),
        Box::new(workspace_list::WorkspaceList),
        Box::new(doc_read::DocRead),
        Box::new(doc_apply_edits::DocApplyEdits),
        Box::new(doc_create::DocCreate),
        Box::new(doc_rename::DocRename),
    ]
}

/// The `tools/list` entry of a tool.
pub(crate) fn describe(tool: &dyn Tool) -> Value {
    json!({
        "name": tool.name(),
        "description": tool.description(),
        "inputSchema": tool.input_schema(),
        "annotations": { "readOnlyHint": tool.kind() == ToolKind::Read },
    })
}

/// A closed object schema: `properties` and `required`, nothing else allowed.
pub(crate) fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

/// Deserialises a tool's arguments, mapping failure to invalid params.
pub(crate) fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, ToolError> {
    serde_json::from_value(args).map_err(|error| ToolError::InvalidParams(error.to_string()))
}

/// Builds the `tools/call` result. `Err` carries the message of arguments
/// that violate the schema, which is a JSON-RPC error rather than a result.
pub(crate) fn call_result(outcome: Result<Value, ToolError>) -> Result<Value, String> {
    let (structured, is_error) = match outcome {
        Ok(value) => (value, false),
        Err(ToolError::Failed(failure)) => (failure.to_value(), true),
        Err(ToolError::InvalidParams(message)) => return Err(message),
    };
    let text = serde_json::to_string_pretty(&structured).unwrap_or_else(|_| structured.to_string());
    Ok(json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": is_error,
    }))
}
