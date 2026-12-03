//! Structured `pica://doc/{path}/...` resources for metadata and the AST.

use pica_editor::frontmatter_metadata;
use pica_workspace::WorkspaceSession;
use pica_workspace::uri::decode_component;
use serde_json::json;

use super::{Resource, ResourceContext, ResourceError};
use crate::views::{ast_value, backlinks_value};

const PREFIX: &str = "pica://doc/";

fn target(workspace: &WorkspaceSession, uri: &str, suffix: &str) -> Option<String> {
    let encoded = uri.strip_prefix(PREFIX)?.strip_suffix(suffix)?;
    let decoded = decode_component(encoded).ok()?;
    let path = workspace.resolve(&decoded).ok()?;
    (path.is_markdown() && workspace.absolute(&path).is_file()).then_some(decoded)
}

pub(crate) fn backlinks_path(workspace: &WorkspaceSession, uri: &str) -> Option<String> {
    target(workspace, uri, "/backlinks")
}

pub(super) struct DocFrontmatterResource;
pub(super) struct DocAstResource;
pub(super) struct DocBacklinksResource;

impl Resource for DocFrontmatterResource {
    fn uri(&self) -> &'static str {
        "pica://doc/{path}/frontmatter"
    }
    fn is_template(&self) -> bool {
        true
    }
    fn name(&self) -> &'static str {
        "Document frontmatter"
    }
    fn description(&self) -> &'static str {
        "The leading closed YAML/TOML metadata map and opaque document revision."
    }
    fn mime_type(&self) -> &'static str {
        "application/json"
    }
    fn matches(&self, workspace: &WorkspaceSession, uri: &str) -> bool {
        target(workspace, uri, "/frontmatter").is_some()
    }
    fn read(&self, ctx: &mut ResourceContext<'_>, uri: &str) -> Result<String, ResourceError> {
        let path =
            target(ctx.gate.workspace, uri, "/frontmatter").ok_or(ResourceError::NotFound)?;
        let opened = ctx.gate.open(&path)?;
        let document = ctx.gate.session(opened.id)?;
        let metadata = frontmatter_metadata(document.syntax(), document.text());
        Ok(json!({
            "path": opened.path.as_str(),
            "revision": opened.revision.get(),
            "frontmatter": metadata,
        })
        .to_string())
    }
}

impl Resource for DocAstResource {
    fn uri(&self) -> &'static str {
        "pica://doc/{path}/ast"
    }
    fn is_template(&self) -> bool {
        true
    }
    fn name(&self) -> &'static str {
        "Document Pandoc AST"
    }
    fn description(&self) -> &'static str {
        "The current CST as a safe Pandoc JSON AST; remote and unsafe local images are excluded."
    }
    fn mime_type(&self) -> &'static str {
        "application/json"
    }
    fn matches(&self, workspace: &WorkspaceSession, uri: &str) -> bool {
        target(workspace, uri, "/ast").is_some()
    }
    fn read(&self, ctx: &mut ResourceContext<'_>, uri: &str) -> Result<String, ResourceError> {
        let path = target(ctx.gate.workspace, uri, "/ast").ok_or(ResourceError::NotFound)?;
        let opened = ctx.gate.open(&path)?;
        let document = ctx.gate.session(opened.id)?;
        Ok(ast_value(&opened.path, opened.revision, document).to_string())
    }
}

impl Resource for DocBacklinksResource {
    fn uri(&self) -> &'static str {
        "pica://doc/{path}/backlinks"
    }
    fn is_template(&self) -> bool {
        true
    }
    fn name(&self) -> &'static str {
        "Document links"
    }
    fn description(&self) -> &'static str {
        "Incoming and outgoing local links with exact source spans and target status."
    }
    fn mime_type(&self) -> &'static str {
        "application/json"
    }
    fn matches(&self, workspace: &WorkspaceSession, uri: &str) -> bool {
        backlinks_path(workspace, uri).is_some()
    }
    fn read(&self, ctx: &mut ResourceContext<'_>, uri: &str) -> Result<String, ResourceError> {
        let path = backlinks_path(ctx.gate.workspace, uri).ok_or(ResourceError::NotFound)?;
        let opened = ctx.gate.open(&path)?;
        let index = ctx.gate.workspace.workspace_index();
        Ok(backlinks_value(&opened.path, opened.revision, &index).to_string())
    }
}
