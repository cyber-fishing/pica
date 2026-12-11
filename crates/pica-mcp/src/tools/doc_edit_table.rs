//! `doc_edit_table`: structural edits of one pipe table.

use pica_editor::{ColumnAlignment, TableOp, TableView, table_rewrite};
use pica_markdown::{RedNode, SyntaxKind};
use serde::Deserialize;
use serde_json::Value;

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::revision::RevisionToken;

pub(super) struct DocEditTable;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum AlignmentArg {
    None,
    Left,
    Center,
    Right,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum OpArg {
    SetCell {
        row: usize,
        column: usize,
        text: String,
    },
    InsertRow {
        at: usize,
    },
    DeleteRow {
        row: usize,
    },
    InsertColumn {
        at: usize,
    },
    DeleteColumn {
        column: usize,
    },
    SetAlignment {
        column: usize,
        alignment: AlignmentArg,
    },
}

impl From<OpArg> for TableOp {
    fn from(op: OpArg) -> Self {
        match op {
            OpArg::SetCell { row, column, text } => Self::SetCell { row, column, text },
            OpArg::InsertRow { at } => Self::InsertRow { at },
            OpArg::DeleteRow { row } => Self::DeleteRow { row },
            OpArg::InsertColumn { at } => Self::InsertColumn { at },
            OpArg::DeleteColumn { column } => Self::DeleteColumn { column },
            OpArg::SetAlignment { column, alignment } => Self::SetAlignment {
                column,
                alignment: match alignment {
                    AlignmentArg::None => ColumnAlignment::None,
                    AlignmentArg::Left => ColumnAlignment::Left,
                    AlignmentArg::Center => ColumnAlignment::Center,
                    AlignmentArg::Right => ColumnAlignment::Right,
                },
            },
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    expected_revision: u64,
    table_index: usize,
    op: OpArg,
}

impl Tool for DocEditTable {
    fn name(&self) -> &'static str {
        "doc_edit_table"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        policy::submit(ctx, |gate| {
            let opened =
                gate.open_expecting(&args.path, RevisionToken::new(args.expected_revision))?;
            let document = gate.session(opened.id)?;
            let tables = tables_in_order(document.syntax().root());
            let view = tables
                .get(args.table_index)
                .and_then(TableView::new)
                .ok_or_else(|| {
                    ToolFailure::new(
                        ErrorCode::TableNotFound,
                        format!(
                            "no table with index {}; the document has {}",
                            args.table_index,
                            tables.len()
                        ),
                    )
                    .with("table_count", tables.len())
                })?;
            let op = TableOp::from(args.op);
            let transaction = table_rewrite(document.text(), document.syntax(), &view, &op)?;
            gate.edits_action(&opened, transaction.edits)
        })
    }
}

/// Every table below `root` in document order, nested ones included.
fn tables_in_order(root: RedNode) -> Vec<RedNode> {
    let mut tables = Vec::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if node.kind() == SyntaxKind::Table {
            // A table cannot contain another one.
            tables.push(node);
        } else {
            let children: Vec<RedNode> = node.child_nodes().collect();
            pending.extend(children.into_iter().rev());
        }
    }
    tables
}
