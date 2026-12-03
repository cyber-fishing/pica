//! `workspace_search`: cross-file search.

use pica_editor::FindOptions;
use pica_workspace::{SearchQuery, SearchResults, WorkspaceSnapshot};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::ToolError;

const DEFAULT_LIMIT: u64 = 50;
const MAX_LIMIT: u64 = 500;

pub(super) struct WorkspaceSearch;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    query: String,
    #[serde(default)]
    regex: bool,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    whole_word: bool,
    limit: Option<u64>,
}

impl WorkspaceSearch {
    pub(super) fn query(args: Value) -> Result<SearchQuery, ToolError> {
        let args: Args = parse_args(args)?;
        let limit = args.limit.unwrap_or(DEFAULT_LIMIT);
        if !(1..=MAX_LIMIT).contains(&limit) {
            return Err(ToolError::InvalidParams(format!(
                "limit must be between 1 and {MAX_LIMIT}"
            )));
        }
        Ok(SearchQuery {
            pattern: args.query,
            options: FindOptions {
                case_sensitive: args.case_sensitive,
                whole_word: args.whole_word,
                regex: args.regex,
            },
            limit: usize::try_from(limit).unwrap_or(usize::MAX),
        })
    }

    pub(super) fn execute(
        snapshot: &WorkspaceSnapshot,
        query: &SearchQuery,
    ) -> Result<Value, ToolError> {
        Ok(Self::result(snapshot.search(query)?))
    }

    pub(super) fn result(results: SearchResults) -> Value {
        let hits: Vec<Value> = results
            .hits
            .iter()
            .map(|hit| {
                json!({
                    "path": hit.path.as_str(),
                    "line": u64::from(hit.line) + 1,
                    "range": { "start": hit.range.start.get(), "end": hit.range.end.get() },
                    "preview": hit.preview,
                })
            })
            .collect();
        let skipped: Vec<&str> = results.skipped.iter().map(|path| path.as_str()).collect();
        json!({ "hits": hits, "truncated": results.truncated, "skipped": skipped })
    }
}

impl Tool for WorkspaceSearch {
    fn name(&self) -> &'static str {
        "workspace_search"
    }

    fn description(&self) -> &'static str {
        "Search every Markdown file in the workspace. Unsaved in-memory edits are searched. \
         Returns 1-based lines and exact UTF-8 byte ranges."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "query": { "type": "string", "description": "Text or regular expression to find." },
                "regex": { "type": "boolean", "default": false },
                "case_sensitive": { "type": "boolean", "default": false },
                "whole_word": { "type": "boolean", "default": false },
                "limit": {
                    "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "default": DEFAULT_LIMIT
                },
            }),
            &["query"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let query = Self::query(args)?;
        Self::execute(&ctx.gate.workspace.snapshot(), &query)
    }
}
