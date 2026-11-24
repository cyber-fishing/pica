//! `doc_ast`: the safe Pandoc JSON AST of the current document.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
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

    fn description(&self) -> &'static str {
        "Return the current in-memory CST converted to a Pandoc JSON AST (API 1.23.1). Raw HTML \
         is sanitized and only contained local images are retained; no file or network I/O occurs."
    }

    fn input_schema(&self) -> Value {
        object_schema(json!({ "path": { "type": "string" } }), &["path"])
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
