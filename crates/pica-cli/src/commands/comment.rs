//! `pica comment`: zero-intrusion W3C `TextQuoteSelector` comment threads
//! stored per-device under `.pica-comments/<device-id>/<doc-hash>.json`.
//!
//! Strictly enforces:
//! - Zero `.md` byte mutations (C-1..C-4): Markdown files are read-only here.
//! - Single-file zero-pollution contract: standalone `.md` files outside a
//!   workspace (or invoked without folder-workspace mode) are refused with a
//!   structured error and never create `.pica-meta/` or `.pica-comments/`.
//! - Zero filesystem mutation on `--dry-run`.

use std::collections::HashSet;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};

use pica_buffer::{BufferMetadata, BufferOffset, Rope, TextSource};
use pica_workspace::{
    AnchorMatch, CommentReply, CommentStatus, CommentThread, NewCommentInput, NewReplyInput,
    SidecarError, SidecarStore, SidecarWorkspaceMode, TextQuoteSelector, WorkspaceConfig,
    WorkspaceError, WorkspaceSession, relocate_selector, sha1_hex,
};
use serde::Serialize;
use serde_json::json;

use super::Outcome;
use crate::cli::{
    CommentAction, CommentAddArgs, CommentArgs, CommentListArgs, CommentReplyArgs,
    CommentStatusFilter, CommentThreadArgs,
};
use crate::error::CliError;
use crate::output::{escape_control, write_json_pretty, write_line};

struct CommentContext {
    store: SidecarStore,
    doc_rel: String,
    doc_abs: PathBuf,
    sidecar_rel: String,
}

struct LoadedDoc {
    rope: Rope,
    text: String,
}

#[derive(Serialize)]
struct AnchorOut {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    score: Option<f32>,
    byte_start: Option<usize>,
    byte_end: Option<usize>,
    start_line: Option<u32>,
    end_line: Option<u32>,
    start_column: Option<usize>,
    end_column: Option<usize>,
    matched_text: Option<String>,
}

#[derive(Serialize)]
struct ReplyOut {
    id: String,
    author: String,
    agent: Option<String>,
    body: String,
    created_at_ms: u64,
}

#[derive(Serialize)]
struct ThreadOut {
    id: String,
    doc_rel_path: String,
    status: CommentStatus,
    author: String,
    agent: Option<String>,
    body: String,
    selector: TextQuoteSelector,
    anchor: AnchorOut,
    replies: Vec<ReplyOut>,
    created_at_ms: u64,
    updated_at_ms: u64,
}

/// Executes `pica comment <action>`.
///
/// # Errors
///
/// Returns usage, single-file guard, sandbox, sidecar, decode, or I/O errors.
pub fn run(args: &CommentArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    match &args.action {
        CommentAction::List(sub) => run_list(args, sub, out),
        CommentAction::Add(sub) => run_add(args, sub, out),
        CommentAction::Reply(sub) => run_reply(args, sub, out),
        CommentAction::Resolve(sub) => run_set_status(args, sub, CommentStatus::Resolved, out),
        CommentAction::Reopen(sub) => run_set_status(args, sub, CommentStatus::Open, out),
        CommentAction::Delete(sub) => run_delete(args, sub, out),
    }
}

fn open_comment_context(
    workspace: Option<&Path>,
    doc: &Path,
    device_id_override: Option<&str>,
) -> Result<CommentContext, CliError> {
    let ws_path: &Path = match workspace {
        Some(dir) => dir,
        None => {
            if doc.is_absolute() {
                return Err(SidecarError::SingleFileModeDisallowed.into());
            }
            Path::new(".")
        }
    };

    let canonical_ws = match std::fs::metadata(ws_path) {
        Ok(meta) if meta.is_file() => return Err(SidecarError::SingleFileModeDisallowed.into()),
        Ok(meta) if !meta.is_dir() => {
            return Err(SidecarError::InvalidWorkspaceRoot {
                path: ws_path.to_path_buf(),
                reason: "workspace root is not a directory",
            }
            .into());
        }
        Ok(_) => std::fs::canonicalize(ws_path).map_err(|source| SidecarError::Io {
            path: ws_path.to_path_buf(),
            source,
        })?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(SidecarError::InvalidWorkspaceRoot {
                path: ws_path.to_path_buf(),
                reason: "workspace root does not exist",
            }
            .into());
        }
        Err(source) => {
            return Err(SidecarError::Io {
                path: ws_path.to_path_buf(),
                source,
            }
            .into());
        }
    };

    let device_id = match device_id_override {
        Some(id) => id.trim().to_owned(),
        None => default_device_id(&canonical_ws),
    };
    let store = SidecarStore::open_in_mode(
        Some(&canonical_ws),
        device_id,
        SidecarWorkspaceMode::Workspace,
    )?;

    let doc_str = doc
        .to_str()
        .ok_or_else(|| CliError::Usage("comment requires UTF-8 document paths".to_owned()))?;
    let session =
        WorkspaceSession::open_unwatched(store.workspace_root(), WorkspaceConfig::default())?;
    let wp = session.resolve(doc_str).map_err(|err| match err {
        WorkspaceError::OutsideWorkspace { path } => {
            CliError::from(SidecarError::PathOutsideWorkspace { path })
        }
        other => CliError::from(other),
    })?;
    let doc_rel = wp.as_str().to_owned();
    let sidecar_abs = store.comments_file_path(&doc_rel)?;
    let sidecar_rel = rel_forward_slash(store.workspace_root(), &sidecar_abs);
    let doc_abs = store.workspace_root().join(&doc_rel);

    Ok(CommentContext {
        store,
        doc_rel,
        doc_abs,
        sidecar_rel,
    })
}

fn read_doc(workspace_root: &Path, doc_rel: &str, doc_abs: &Path) -> Result<LoadedDoc, CliError> {
    let canon = match std::fs::canonicalize(doc_abs) {
        Ok(path) => path,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(WorkspaceError::NotFound {
                path: PathBuf::from(doc_rel),
            }
            .into());
        }
        Err(source) => {
            return Err(CliError::io(format!("cannot read {doc_rel}"), source));
        }
    };
    if !canon.starts_with(workspace_root) {
        return Err(SidecarError::PathOutsideWorkspace {
            path: PathBuf::from(doc_rel),
        }
        .into());
    }
    let meta = std::fs::metadata(&canon)
        .map_err(|source| CliError::io(format!("cannot stat {doc_rel}"), source))?;
    if !meta.is_file() {
        return Err(WorkspaceError::NotAFile {
            path: PathBuf::from(doc_rel),
        }
        .into());
    }
    let bytes = std::fs::read(&canon)
        .map_err(|source| CliError::io(format!("cannot read {doc_rel}"), source))?;
    let (rope, _) = BufferMetadata::decode(&bytes).map_err(|source| CliError::Decode {
        path: PathBuf::from(doc_rel),
        source,
    })?;
    let text = rope.to_string();
    Ok(LoadedDoc { rope, text })
}

fn run_list(
    root: &CommentArgs,
    args: &CommentListArgs,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let ctx = open_comment_context(
        root.workspace.as_deref(),
        &args.doc,
        root.device_id.as_deref(),
    )?;
    let doc = read_doc(ctx.store.workspace_root(), &ctx.doc_rel, &ctx.doc_abs)?;
    let all_threads = ctx.store.list_comments(&ctx.doc_rel)?;
    let total = all_threads.len();
    let open_count = all_threads
        .iter()
        .filter(|t| t.status == CommentStatus::Open)
        .count();
    let resolved_count = all_threads
        .iter()
        .filter(|t| t.status == CommentStatus::Resolved)
        .count();

    let filtered: Vec<ThreadOut> = all_threads
        .into_iter()
        .filter(|thread| match args.status {
            CommentStatusFilter::Open => thread.status == CommentStatus::Open,
            CommentStatusFilter::Resolved => thread.status == CommentStatus::Resolved,
            CommentStatusFilter::All => true,
        })
        .map(|thread| build_thread_out(&thread, &doc))
        .collect();

    let orphaned_count = filtered
        .iter()
        .filter(|t| t.anchor.status == "orphaned")
        .count();

    if root.json {
        let payload = json!({
            "workspace": ctx.store.workspace_root().to_string_lossy(),
            "doc": ctx.doc_rel,
            "status_filter": args.status.as_str(),
            "total": total,
            "open_count": open_count,
            "resolved_count": resolved_count,
            "orphaned_count": orphaned_count,
            "count": filtered.len(),
            "threads": filtered,
        });
        write_json_pretty(out, &payload)?;
    } else if filtered.is_empty() {
        if args.status == CommentStatusFilter::All {
            write_line(
                out,
                &format!("No comment threads for {}.", escape_control(&ctx.doc_rel)),
            )?;
        } else {
            write_line(
                out,
                &format!(
                    "No {} comment threads for {}.",
                    args.status.as_str(),
                    escape_control(&ctx.doc_rel)
                ),
            )?;
        }
    } else {
        for thread in &filtered {
            let status = status_label(thread.status);
            let anchor_desc = describe_anchor(&thread.anchor);
            let agent_suffix = thread
                .agent
                .as_deref()
                .map(|a| format!(" (agent: {})", escape_control(a)))
                .unwrap_or_default();
            write_line(
                out,
                &format!(
                    "[{status}] {}  {anchor_desc}  by {}{agent_suffix}",
                    escape_control(&thread.id),
                    escape_control(&thread.author),
                ),
            )?;
            write_line(
                out,
                &format!("  quote: {:?}", escape_control(&thread.selector.exact)),
            )?;
            write_line(out, &format!("  body:  {}", escape_control(&thread.body)))?;
            for reply in &thread.replies {
                let r_agent = reply
                    .agent
                    .as_deref()
                    .map(|a| format!(" (agent: {})", escape_control(a)))
                    .unwrap_or_default();
                write_line(
                    out,
                    &format!(
                        "  reply {} by {}{r_agent}: {}",
                        escape_control(&reply.id),
                        escape_control(&reply.author),
                        escape_control(&reply.body),
                    ),
                )?;
            }
        }
    }

    Ok(Outcome::Success)
}

fn run_add(
    root: &CommentArgs,
    args: &CommentAddArgs,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    if args.exact.is_empty() {
        return Err(CliError::Usage("--exact must not be empty".to_owned()));
    }
    if args.body.trim().is_empty() {
        return Err(CliError::Usage("--body must not be empty".to_owned()));
    }
    let mut ctx = open_comment_context(
        root.workspace.as_deref(),
        &args.doc,
        root.device_id.as_deref(),
    )?;
    let doc = read_doc(ctx.store.workspace_root(), &ctx.doc_rel, &ctx.doc_abs)?;

    let selector = build_selector(
        &doc.text,
        &args.exact,
        args.prefix.as_deref(),
        args.suffix.as_deref(),
        args.block_path.clone(),
    );
    let (author, agent) = resolve_author_and_agent(args.author.as_deref(), args.client.as_deref());

    let thread_out = if args.dry_run {
        let anchor = build_anchor_out(&doc, &relocate_selector(&doc.text, &selector));
        ThreadOut {
            id: "<dry-run>".to_owned(),
            doc_rel_path: ctx.doc_rel.clone(),
            status: CommentStatus::Open,
            author,
            agent,
            body: args.body.clone(),
            selector,
            anchor,
            replies: Vec::new(),
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    } else {
        let thread = ctx.store.add_comment(
            &ctx.doc_rel,
            NewCommentInput {
                id: None,
                selector,
                author,
                agent,
                body: args.body.clone(),
            },
        )?;
        build_thread_out(&thread, &doc)
    };

    if root.json {
        let payload = json!({
            "action": "add",
            "dry_run": args.dry_run,
            "saved": !args.dry_run,
            "workspace": ctx.store.workspace_root().to_string_lossy(),
            "doc": ctx.doc_rel,
            "device_id": ctx.store.device_id(),
            "sidecar_path": ctx.sidecar_rel,
            "thread": thread_out,
        });
        write_json_pretty(out, &payload)?;
    } else {
        let anchor_desc = describe_anchor(&thread_out.anchor);
        if args.dry_run {
            write_line(
                out,
                &format!(
                    "Would add comment on {} ({anchor_desc}) -> {}",
                    escape_control(&ctx.doc_rel),
                    escape_control(&ctx.sidecar_rel),
                ),
            )?;
        } else {
            write_line(
                out,
                &format!(
                    "Added comment {} on {} ({anchor_desc}) -> {}",
                    escape_control(&thread_out.id),
                    escape_control(&ctx.doc_rel),
                    escape_control(&ctx.sidecar_rel),
                ),
            )?;
        }
    }

    Ok(Outcome::Success)
}

fn run_reply(
    root: &CommentArgs,
    args: &CommentReplyArgs,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let thread_id = args.thread.trim();
    if thread_id.is_empty() {
        return Err(CliError::Usage("--thread must not be empty".to_owned()));
    }
    if args.body.trim().is_empty() {
        return Err(CliError::Usage("--body must not be empty".to_owned()));
    }

    let mut ctx = open_comment_context(
        root.workspace.as_deref(),
        &args.doc,
        root.device_id.as_deref(),
    )?;
    let doc = read_doc(ctx.store.workspace_root(), &ctx.doc_rel, &ctx.doc_abs)?;
    let existing = ctx
        .store
        .list_comments(&ctx.doc_rel)?
        .into_iter()
        .find(|t| t.id == thread_id)
        .ok_or_else(|| SidecarError::NotFound {
            id: thread_id.to_owned(),
        })?;

    let (author, agent) = resolve_author_and_agent(args.author.as_deref(), args.client.as_deref());

    let (reply_out, thread_out) = if args.dry_run {
        let preview_reply = ReplyOut {
            id: "<dry-run>".to_owned(),
            author,
            agent,
            body: args.body.clone(),
            created_at_ms: 0,
        };
        let mut preview_thread = build_thread_out(&existing, &doc);
        preview_thread.replies.push(ReplyOut {
            id: preview_reply.id.clone(),
            author: preview_reply.author.clone(),
            agent: preview_reply.agent.clone(),
            body: preview_reply.body.clone(),
            created_at_ms: preview_reply.created_at_ms,
        });
        (preview_reply, preview_thread)
    } else {
        let before_ids: HashSet<String> = existing.replies.iter().map(|r| r.id.clone()).collect();
        let updated = ctx.store.reply_comment(
            &ctx.doc_rel,
            thread_id,
            NewReplyInput {
                id: None,
                author,
                agent,
                body: args.body.clone(),
            },
        )?;
        let created_reply = updated
            .replies
            .iter()
            .find(|r| !before_ids.contains(&r.id))
            .or_else(|| updated.replies.last())
            .map(reply_to_out)
            .ok_or_else(|| CliError::CommandFailed {
                code: "REPLY_FAILED".to_owned(),
                message: format!("failed to locate newly added reply on thread {thread_id}"),
            })?;
        (created_reply, build_thread_out(&updated, &doc))
    };

    if root.json {
        let payload = json!({
            "action": "reply",
            "dry_run": args.dry_run,
            "saved": !args.dry_run,
            "workspace": ctx.store.workspace_root().to_string_lossy(),
            "doc": ctx.doc_rel,
            "device_id": ctx.store.device_id(),
            "sidecar_path": ctx.sidecar_rel,
            "thread_id": thread_id,
            "reply": reply_out,
            "thread": thread_out,
        });
        write_json_pretty(out, &payload)?;
    } else if args.dry_run {
        write_line(
            out,
            &format!(
                "Would reply to {} on {} -> {}",
                escape_control(thread_id),
                escape_control(&ctx.doc_rel),
                escape_control(&ctx.sidecar_rel),
            ),
        )?;
    } else {
        write_line(
            out,
            &format!(
                "Added reply {} to {} on {} -> {}",
                escape_control(&reply_out.id),
                escape_control(thread_id),
                escape_control(&ctx.doc_rel),
                escape_control(&ctx.sidecar_rel),
            ),
        )?;
    }

    Ok(Outcome::Success)
}

fn run_set_status(
    root: &CommentArgs,
    args: &CommentThreadArgs,
    target_status: CommentStatus,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let thread_id = args.thread.trim();
    if thread_id.is_empty() {
        return Err(CliError::Usage("--thread must not be empty".to_owned()));
    }

    let mut ctx = open_comment_context(
        root.workspace.as_deref(),
        &args.doc,
        root.device_id.as_deref(),
    )?;
    let doc = read_doc(ctx.store.workspace_root(), &ctx.doc_rel, &ctx.doc_abs)?;
    let existing = ctx
        .store
        .list_comments(&ctx.doc_rel)?
        .into_iter()
        .find(|t| t.id == thread_id)
        .ok_or_else(|| SidecarError::NotFound {
            id: thread_id.to_owned(),
        })?;
    let previous_status = existing.status;

    let action_name = match target_status {
        CommentStatus::Resolved => "resolve",
        CommentStatus::Open => "reopen",
    };

    let thread_out = if args.dry_run {
        let mut preview = build_thread_out(&existing, &doc);
        preview.status = target_status;
        preview
    } else {
        let updated = ctx
            .store
            .set_comment_status(&ctx.doc_rel, thread_id, target_status)?;
        build_thread_out(&updated, &doc)
    };

    if root.json {
        let payload = json!({
            "action": action_name,
            "dry_run": args.dry_run,
            "saved": !args.dry_run,
            "workspace": ctx.store.workspace_root().to_string_lossy(),
            "doc": ctx.doc_rel,
            "device_id": ctx.store.device_id(),
            "sidecar_path": ctx.sidecar_rel,
            "thread_id": thread_id,
            "previous_status": previous_status,
            "status": target_status,
            "thread": thread_out,
        });
        write_json_pretty(out, &payload)?;
    } else if args.dry_run {
        write_line(
            out,
            &format!(
                "Would {action_name} {} on {} ({} -> {})",
                escape_control(thread_id),
                escape_control(&ctx.doc_rel),
                status_label(previous_status),
                status_label(target_status),
            ),
        )?;
    } else {
        let verb = match target_status {
            CommentStatus::Resolved => "Resolved",
            CommentStatus::Open => "Reopened",
        };
        write_line(
            out,
            &format!(
                "{verb} {} on {}",
                escape_control(thread_id),
                escape_control(&ctx.doc_rel),
            ),
        )?;
    }

    Ok(Outcome::Success)
}

fn run_delete(
    root: &CommentArgs,
    args: &CommentThreadArgs,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let thread_id = args.thread.trim();
    if thread_id.is_empty() {
        return Err(CliError::Usage("--thread must not be empty".to_owned()));
    }

    let mut ctx = open_comment_context(
        root.workspace.as_deref(),
        &args.doc,
        root.device_id.as_deref(),
    )?;
    let existing = ctx
        .store
        .list_comments_including_deleted(&ctx.doc_rel)?
        .into_iter()
        .find(|t| t.id == thread_id)
        .ok_or_else(|| SidecarError::NotFound {
            id: thread_id.to_owned(),
        })?;
    let already_deleted = existing.is_deleted();

    if !args.dry_run {
        let _stamp = ctx.store.delete_comment(&ctx.doc_rel, thread_id)?;
    }

    if root.json {
        let payload = json!({
            "action": "delete",
            "dry_run": args.dry_run,
            "saved": !args.dry_run,
            "deleted": true,
            "already_deleted": already_deleted,
            "workspace": ctx.store.workspace_root().to_string_lossy(),
            "doc": ctx.doc_rel,
            "device_id": ctx.store.device_id(),
            "sidecar_path": ctx.sidecar_rel,
            "thread_id": thread_id,
        });
        write_json_pretty(out, &payload)?;
    } else if args.dry_run {
        write_line(
            out,
            &format!(
                "Would delete {} on {} -> {}",
                escape_control(thread_id),
                escape_control(&ctx.doc_rel),
                escape_control(&ctx.sidecar_rel),
            ),
        )?;
    } else {
        write_line(
            out,
            &format!(
                "Deleted {} on {}",
                escape_control(thread_id),
                escape_control(&ctx.doc_rel),
            ),
        )?;
    }

    Ok(Outcome::Success)
}

fn build_selector(
    doc_text: &str,
    exact: &str,
    prefix: Option<&str>,
    suffix: Option<&str>,
    block_path: Option<String>,
) -> TextQuoteSelector {
    let probe = TextQuoteSelector {
        exact: exact.to_owned(),
        prefix: prefix.unwrap_or_default().to_owned(),
        suffix: suffix.unwrap_or_default().to_owned(),
        block_path: block_path.clone(),
    };
    if let AnchorMatch::Exact { range } = relocate_selector(doc_text, &probe)
        && let Some(mut extracted) = TextQuoteSelector::from_range(doc_text, range, block_path)
    {
        if let Some(explicit_prefix) = prefix {
            extracted.prefix = explicit_prefix.to_owned();
        }
        if let Some(explicit_suffix) = suffix {
            extracted.suffix = explicit_suffix.to_owned();
        }
        return extracted.normalized();
    }
    probe.normalized()
}

fn resolve_author_and_agent(
    explicit_author: Option<&str>,
    explicit_client: Option<&str>,
) -> (String, Option<String>) {
    let agent = explicit_client
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| pica_mcp::agent_from_env().map(str::to_owned));

    let author = explicit_author
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| agent.clone())
        .or_else(|| {
            std::env::var("USER")
                .or_else(|_| std::env::var("USERNAME"))
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| "pica-cli".to_owned());

    (author, agent)
}

fn build_thread_out(thread: &CommentThread, doc: &LoadedDoc) -> ThreadOut {
    let anchor_match = relocate_selector(&doc.text, &thread.selector);
    let anchor = build_anchor_out(doc, &anchor_match);
    ThreadOut {
        id: thread.id.clone(),
        doc_rel_path: thread.doc_rel_path.clone(),
        status: thread.status,
        author: thread.author.clone(),
        agent: thread.agent.clone(),
        body: thread.body.clone(),
        selector: thread.selector.clone(),
        anchor,
        replies: thread.replies.iter().map(reply_to_out).collect(),
        created_at_ms: thread.created_at_ms,
        updated_at_ms: thread.updated_at_ms,
    }
}

fn reply_to_out(reply: &CommentReply) -> ReplyOut {
    ReplyOut {
        id: reply.id.clone(),
        author: reply.author.clone(),
        agent: reply.agent.clone(),
        body: reply.body.clone(),
        created_at_ms: reply.created_at_ms,
    }
}

fn build_anchor_out(doc: &LoadedDoc, anchor: &AnchorMatch) -> AnchorOut {
    match anchor {
        AnchorMatch::Exact { range } => build_located_anchor(doc, range, "exact", None),
        AnchorMatch::Fuzzy { range, score } => {
            build_located_anchor(doc, range, "fuzzy", Some(*score))
        }
        AnchorMatch::Orphaned => AnchorOut {
            status: "orphaned",
            score: None,
            byte_start: None,
            byte_end: None,
            start_line: None,
            end_line: None,
            start_column: None,
            end_column: None,
            matched_text: None,
        },
    }
}

fn build_located_anchor(
    doc: &LoadedDoc,
    range: &Range<usize>,
    status: &'static str,
    score: Option<f32>,
) -> AnchorOut {
    let (start_line, start_column) = position_1based(&doc.rope, range.start);
    let end_line_offset =
        if range.end > range.start && doc.text.as_bytes().get(range.end - 1) == Some(&b'\n') {
            range.end - 1
        } else {
            range.end
        };
    let (end_line, _) = position_1based(&doc.rope, end_line_offset);
    let (_, end_column) = position_1based(&doc.rope, range.end);
    let matched_text = doc.text.get(range.start..range.end).map(str::to_owned);
    AnchorOut {
        status,
        score,
        byte_start: Some(range.start),
        byte_end: Some(range.end),
        start_line: Some(start_line),
        end_line: Some(end_line),
        start_column: Some(start_column),
        end_column: Some(end_column),
        matched_text,
    }
}

fn position_1based(rope: &Rope, offset: usize) -> (u32, usize) {
    let bo = BufferOffset::new(offset.min(rope.len()));
    let point = rope.offset_to_point(bo);
    let line = point.row.saturating_add(1);
    let column = rope.line_range(point.row).map_or(1, |row| {
        let upto = bo.min(row.end);
        rope.slice(row.start..upto).chars().count() + 1
    });
    (line, column)
}

fn describe_anchor(anchor: &AnchorOut) -> String {
    match (anchor.status, anchor.start_line, anchor.end_line) {
        ("exact", Some(s), Some(e)) if s == e => format!("L{s} (exact)"),
        ("exact", Some(s), Some(e)) => format!("L{s}-L{e} (exact)"),
        ("fuzzy", Some(s), Some(e)) => {
            let score = anchor.score.unwrap_or(0.0);
            if s == e {
                format!("L{s} (fuzzy {score:.2})")
            } else {
                format!("L{s}-L{e} (fuzzy {score:.2})")
            }
        }
        _ => "orphaned".to_owned(),
    }
}

const fn status_label(status: CommentStatus) -> &'static str {
    match status {
        CommentStatus::Open => "open",
        CommentStatus::Resolved => "resolved",
    }
}

fn default_device_id(workspace_root: &Path) -> String {
    if let Ok(raw) = std::env::var("PICA_DEVICE_ID") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let host = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "local".to_owned());
    let clean_host: String = host
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    let prefix = if clean_host.is_empty() {
        "local"
    } else {
        clean_host.as_str()
    };
    let hash = &sha1_hex(workspace_root.to_string_lossy().as_bytes())[..12];
    format!("cli-{prefix}-{hash}")
}

fn rel_forward_slash(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).map_or_else(
        |_| path.to_string_lossy().into_owned(),
        |rel| {
            rel.components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/")
        },
    )
}
