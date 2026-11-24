//! `doc_edit_table`: structural edits of one pipe table.

use pica_buffer::Revision;
use pica_editor::{ColumnAlignment, TableOp, TableView, table_rewrite};
use pica_markdown::{RedNode, SyntaxKind};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::proposal::ProposalAction;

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

fn variant(kind: &str, fields: Value, required: &[&str]) -> Value {
    let mut properties = json!({ "type": { "const": kind } });
    if let (Some(target), Some(source)) = (properties.as_object_mut(), fields.as_object()) {
        target.extend(source.clone());
    }
    let mut required_all = vec!["type"];
    required_all.extend_from_slice(required);
    object_schema(properties, &required_all)
}

impl Tool for DocEditTable {
    fn name(&self) -> &'static str {
        "doc_edit_table"
    }

    fn description(&self) -> &'static str {
        "Edit one pipe table as one atomic, undoable transaction that touches only the affected \
         cells. table_index is 0-based over all tables in document order, including tables \
         inside block quotes and lists. Rows are numbered with the header as row 0; columns \
         from 0. Ops: set_cell {row, column, text} (text is escaped: | and line breaks are \
         stored safely), insert_row {at} (1..=rows, the new row becomes row `at`), \
         delete_row {row} (1..), insert_column {at}, delete_column {column}, set_alignment \
         {column, alignment: none|left|center|right}. Fails with TABLE_NOT_FOUND (with \
         table_count), INVALID_TABLE_OP and REVISION_CONFLICT."
    }

    fn input_schema(&self) -> Value {
        let index = json!({ "type": "integer", "minimum": 0 });
        let op = json!({
            "oneOf": [
                variant("set_cell", json!({ "row": index, "column": index, "text": { "type": "string" } }), &["row", "column", "text"]),
                variant("insert_row", json!({ "at": index }), &["at"]),
                variant("delete_row", json!({ "row": index }), &["row"]),
                variant("insert_column", json!({ "at": index }), &["at"]),
                variant("delete_column", json!({ "column": index }), &["column"]),
                variant("set_alignment", json!({
                    "column": index,
                    "alignment": { "type": "string", "enum": ["none", "left", "center", "right"] },
                }), &["column", "alignment"]),
            ],
        });
        object_schema(
            json!({
                "path": { "type": "string", "description": "Workspace-relative document path." },
                "expected_revision": { "type": "integer", "minimum": 0 },
                "table_index": index,
                "op": op,
            }),
            &["path", "expected_revision", "table_index", "op"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        policy::submit(ctx, |workspace| {
            let path = workspace.resolve(&args.path)?;
            let base_revision = Revision::new(args.expected_revision);
            let document = policy::document_at_revision(workspace, &path, base_revision)?;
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
            Ok(ProposalAction::Edits {
                path,
                base_revision,
                edits: transaction.edits,
            })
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
