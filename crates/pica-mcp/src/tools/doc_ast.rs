//! `doc_ast`: the safe Pandoc JSON AST of the current document.

use serde::Deserialize;
use serde_json::Value;

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::error::ToolError;
use crate::views::ast_value;

pub(super) struct DocAst;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
}

impl Tool for DocAst {
    fn name(&self) -> &'static str {
        "doc_ast"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let opened = ctx.gate.open(&args.path)?;
        let document = ctx.gate.session(opened.id)?;
        Ok(ast_value(&opened.path, opened.revision, document))
    }
}
