//! Copy-on-Write multi-agent branch tools:
//! - `cow_begin`: open or reuse an isolated Copy-on-Write branch for this Agent.
//! - `cow_status`: inspect active CoW branches and dry-run merge conflict preview.
//! - `cow_read`: read a document from this Agent's active CoW replica (falling back to live).
//! - `cow_merge`: 3-way / N-branch merge CoW branches into the unified review layer.
//! - `cow_discard`: discard one or all CoW branches without touching live buffers or disk.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::cow::CowBranchId;
use crate::error::ToolError;
use crate::server::WriteMode;

pub(super) struct CowBegin;
pub(super) struct CowStatus;
pub(super) struct CowRead;
pub(super) struct CowMerge;
pub(super) struct CowDiscard;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BeginArgs {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    new_branch: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: String,
    #[serde(default)]
    branch_id: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct MergeArgs {
    #[serde(default)]
    branch_id: Option<u64>,
    #[serde(default)]
    branch_ids: Option<Vec<u64>>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscardArgs {
    #[serde(default)]
    branch_id: Option<u64>,
}

impl Tool for CowBegin {
    fn name(&self) -> &'static str {
        "cow_begin"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: BeginArgs = if args.is_null() {
            BeginArgs::default()
        } else {
            parse_args(args)?
        };
        let id = ctx
            .cow
            .begin_branch(ctx.client, args.label.clone(), args.new_branch);
        Ok(json!({
            "branch_id": id.get(),
            "client": ctx.client,
            "label": args.label,
            "active_branches": ctx.cow.branch_count(),
        }))
    }
}

impl Tool for CowStatus {
    fn name(&self) -> &'static str {
        "cow_status"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, _args: Value) -> Result<Value, ToolError> {
        let branches = ctx.cow.summaries();
        let preview = ctx.cow.preview_merge(&ctx.gate);
        let preview_conflicts: usize = preview.iter().map(|f| f.conflicts.len()).sum();
        Ok(json!({
            "branch_count": branches.len(),
            "branches": branches,
            "preview_files": preview,
            "preview_conflicts": preview_conflicts,
            "clean": preview_conflicts == 0,
        }))
    }
}

impl Tool for CowRead {
    fn name(&self) -> &'static str {
        "cow_read"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: ReadArgs = parse_args(args)?;
        let opened = ctx.gate.open(&args.path)?;
        let branch_id = args
            .branch_id
            .map(CowBranchId::new)
            .or_else(|| ctx.cow.active_branch_for(ctx.client));
        if let Some(bid) = branch_id
            && let Some(branch) = ctx.cow.branch(bid)
            && let Some(replica) = branch.documents.get(&opened.path)
        {
            return Ok(json!({
                "path": opened.path.as_str(),
                "source": "cow_branch",
                "branch_id": bid.get(),
                "base_revision": replica.base_revision.get(),
                "edit_count": replica.edit_count,
                "text": replica.working_text,
            }));
        }
        let text = ctx.gate.session(opened.id)?.text().to_string();
        Ok(json!({
            "path": opened.path.as_str(),
            "source": "live",
            "branch_id": branch_id.map(CowBranchId::get),
            "base_revision": opened.revision.get(),
            "edit_count": 0,
            "text": text,
        }))
    }
}

impl Tool for CowMerge {
    fn name(&self) -> &'static str {
        "cow_merge"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: MergeArgs = if args.is_null() {
            MergeArgs::default()
        } else {
            parse_args(args)?
        };
        if ctx.dry_run {
            let preview = ctx.cow.preview_merge(&ctx.gate);
            let total_conflicts: usize = preview.iter().map(|f| f.conflicts.len()).sum();
            return Ok(json!({
                "dry_run": true,
                "files": preview,
                "total_conflicts": total_conflicts,
                "clean": total_conflicts == 0,
            }));
        }
        let selected: Option<Vec<CowBranchId>> = if let Some(list) = args.branch_ids {
            Some(list.into_iter().map(CowBranchId::new).collect())
        } else {
            args.branch_id.map(|id| vec![CowBranchId::new(id)])
        };
        let persist_to_disk = ctx.mode == WriteMode::AutoApply;
        let report = ctx.cow.merge_branches(
            &mut ctx.gate,
            selected.as_deref(),
            ctx.agent_changes,
            ctx.new_base_snapshots,
            persist_to_disk,
        )?;
        Ok(json!({
            "status": if report.clean { "merged" } else { "merged_with_conflicts" },
            "saved": persist_to_disk,
            "inline_review": !persist_to_disk,
            "report": report,
        }))
    }
}

impl Tool for CowDiscard {
    fn name(&self) -> &'static str {
        "cow_discard"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: DiscardArgs = if args.is_null() {
            DiscardArgs::default()
        } else {
            parse_args(args)?
        };
        let target = args
            .branch_id
            .map(CowBranchId::new)
            .or_else(|| ctx.cow.active_branch_for(ctx.client));
        let discarded = ctx.cow.discard(target);
        Ok(json!({
            "discarded_branches": discarded,
            "remaining_branches": ctx.cow.branch_count(),
        }))
    }
}
