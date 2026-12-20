//! `pica glossary`: inspect, search, look up, add, and validate terms in the
//! standalone local glossary vault (`.pica-glossary/` + `.pica-glossary.md`)
//! merged with the optional global vault configured in `settings.toml`.

use std::io::Write;
use std::path::{Path, PathBuf};

use pica_markdown::{DialectFlags, GlossaryIndex, GlossarySource, SyntaxTree, collect_term_refs};
use pica_workspace::{
    GlossaryFilter, GlossaryRecord, GlossaryScope, GlossarySort, GlossaryUpsert, GlossaryVault,
    WorkspaceConfig, WorkspaceSession,
};
use serde_json::{Value, json};

use super::{Outcome, open_user_settings_if_allowed};
use crate::cli::{
    GlossaryAction, GlossaryAddArgs, GlossaryArgs, GlossaryCheckArgs, GlossaryListArgs,
    GlossaryLookupArgs, GlossarySearchArgs,
};
use crate::error::CliError;
use crate::output::{write_json_pretty, write_line};

/// Executes `pica glossary <action>`.
///
/// # Errors
///
/// Returns a usage, I/O, or workspace error.
pub fn run(args: &GlossaryArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    match &args.action {
        GlossaryAction::List(sub) => run_list(sub, out),
        GlossaryAction::Search(sub) => run_search(sub, out),
        GlossaryAction::Lookup(sub) => run_lookup(sub, out),
        GlossaryAction::Add(sub) => run_add(sub, out),
        GlossaryAction::Check(sub) => run_check(sub, out),
    }
}

/// Loads the optional global glossary directory from user `settings.toml`.
pub(crate) fn configured_global_glossary_dir() -> Option<PathBuf> {
    open_user_settings_if_allowed()
        .settings()
        .glossary
        .global_dir_path()
}

fn load_vault(workspace: &Path) -> GlossaryVault {
    let global_dir = configured_global_glossary_dir();
    GlossaryVault::load(workspace, global_dir.as_deref())
}

fn record_json(rec: &GlossaryRecord) -> Value {
    json!({
        "term": rec.term,
        "aliases": rec.aliases,
        "summary": rec.summary,
        "tags": rec.tags,
        "sources": rec.sources,
        "mastered": rec.mastered,
        "body": rec.body,
        "scope": match rec.scope {
            GlossaryScope::Workspace => "workspace",
            GlossaryScope::Global => "global",
        },
        "file_path": rec.file_path.to_string_lossy(),
        "relative_path": rec.relative_path,
        "modified_unix_secs": rec.modified_unix_secs,
    })
}

fn source_label(src: GlossarySource) -> &'static str {
    match src {
        GlossarySource::Document => "document",
        GlossarySource::Workspace => "workspace",
        GlossarySource::Global => "global",
    }
}

fn run_list(args: &GlossaryListArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    if args.mastered && args.unmastered {
        return Err(CliError::Usage(
            "--mastered and --unmastered cannot be used together".to_owned(),
        ));
    }
    let vault = load_vault(&args.common.workspace);
    let mastered = if args.mastered {
        Some(true)
    } else if args.unmastered {
        Some(false)
    } else {
        None
    };
    let items = vault.list(&GlossaryFilter {
        tag: args.tag.clone(),
        mastered,
        sort: if args.recent {
            GlossarySort::Recent
        } else {
            GlossarySort::Alphabetical
        },
        limit: args.limit,
    });

    if args.common.json {
        let payload = json!({
            "workspace": args.common.workspace.to_string_lossy(),
            "global_dir": vault.global_dir().map(|p| p.to_string_lossy().into_owned()),
            "total": vault.records().len(),
            "count": items.len(),
            "entries": items.iter().map(|r| record_json(r)).collect::<Vec<_>>(),
        });
        write_json_pretty(out, &payload)?;
    } else if items.is_empty() {
        write_line(out, "No glossary entries matched.")?;
    } else {
        for rec in items {
            let status = if rec.mastered {
                "[mastered]"
            } else {
                "[learning]"
            };
            let aliases = if rec.aliases.is_empty() {
                String::new()
            } else {
                format!(" ({})", rec.aliases.join(", "))
            };
            write_line(
                out,
                &format!("{status} {}{aliases} — {}", rec.term, rec.summary),
            )?;
        }
    }
    Ok(Outcome::Success)
}

fn run_search(args: &GlossarySearchArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    let vault = load_vault(&args.common.workspace);
    let hits = vault.search(&args.query, args.limit);
    if args.common.json {
        let payload = json!({
            "query": args.query,
            "workspace": args.common.workspace.to_string_lossy(),
            "count": hits.len(),
            "entries": hits.iter().map(|r| record_json(r)).collect::<Vec<_>>(),
        });
        write_json_pretty(out, &payload)?;
    } else if hits.is_empty() {
        write_line(
            out,
            &format!("No glossary entries matched {:?}.", args.query),
        )?;
    } else {
        for rec in hits {
            let status = if rec.mastered {
                "[mastered]"
            } else {
                "[learning]"
            };
            write_line(out, &format!("{status} {} — {}", rec.term, rec.summary))?;
        }
    }
    Ok(Outcome::Success)
}

fn run_lookup(args: &GlossaryLookupArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    let vault = load_vault(&args.common.workspace);
    let found = vault.lookup(&args.term);
    if args.common.json {
        let payload = match found {
            Some(rec) => json!({
                "query": args.term,
                "found": true,
                "mastered": rec.mastered,
                "entry": record_json(rec),
            }),
            None => json!({
                "query": args.term,
                "found": false,
                "mastered": false,
                "entry": Value::Null,
            }),
        };
        write_json_pretty(out, &payload)?;
    } else if let Some(rec) = found {
        let status = if rec.mastered {
            "mastered"
        } else {
            "unmastered"
        };
        write_line(out, &format!("{} [{status}]", rec.term))?;
        write_line(out, &format!("  summary: {}", rec.summary))?;
        if !rec.aliases.is_empty() {
            write_line(out, &format!("  aliases: {}", rec.aliases.join(", ")))?;
        }
        if !rec.tags.is_empty() {
            write_line(out, &format!("  tags: {}", rec.tags.join(", ")))?;
        }
        if !rec.sources.is_empty() {
            write_line(out, &format!("  sources: {}", rec.sources.join(", ")))?;
        }
        if !rec.body.is_empty() {
            write_line(out, &format!("  notes: {}", rec.body))?;
        }
    } else {
        write_line(out, &format!("Term not found: {}", args.term))?;
    }
    Ok(if found.is_some() {
        Outcome::Success
    } else {
        Outcome::Problems
    })
}

fn split_csv(items: &[String]) -> Vec<String> {
    items
        .iter()
        .flat_map(|item| item.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn run_add(args: &GlossaryAddArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    if args.term.trim().is_empty() {
        return Err(CliError::Usage("--term must not be empty".to_owned()));
    }
    if args.summary.trim().is_empty() {
        return Err(CliError::Usage("--summary must not be empty".to_owned()));
    }
    let result = GlossaryVault::upsert_term(
        &args.common.workspace,
        &GlossaryUpsert {
            term: args.term.clone(),
            summary: args.summary.clone(),
            aliases: split_csv(&args.aliases),
            tags: split_csv(&args.tags),
            sources: args.source.clone(),
            mastered: args.mastered.then_some(true),
            body: args.body.clone(),
            dry_run: args.dry_run,
        },
    )?;

    if args.common.json {
        let payload = json!({
            "created": result.created,
            "dry_run": result.dry_run,
            "entry": record_json(&result.record),
            "markdown": result.rendered_markdown,
        });
        write_json_pretty(out, &payload)?;
    } else {
        let verb = match (result.dry_run, result.created) {
            (true, true) => "Would create",
            (true, false) => "Would update",
            (false, true) => "Created",
            (false, false) => "Updated",
        };
        write_line(
            out,
            &format!(
                "{verb} glossary term {:?} at {}",
                result.record.term,
                result
                    .record
                    .relative_path
                    .as_deref()
                    .unwrap_or(&result.record.file_path.to_string_lossy())
            ),
        )?;
    }
    Ok(Outcome::Success)
}

fn run_check(args: &GlossaryCheckArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    let mut session =
        WorkspaceSession::open_unwatched(&args.common.workspace, WorkspaceConfig::default())?;
    let input = args
        .file
        .to_str()
        .ok_or_else(|| CliError::Usage("glossary check requires UTF-8 file paths".to_owned()))?;
    let wp = session.resolve(input)?;
    let doc_id = session.open_document(&wp)?;
    let rope = session
        .document(doc_id)
        .ok_or(pica_workspace::WorkspaceError::UnknownDocument(doc_id))?
        .text()
        .clone();
    session.close_document(doc_id);
    let target = session.root().join(wp.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    let vault = load_vault(&args.common.workspace);
    let vault_entries = vault.to_entries();
    let index = GlossaryIndex::extract(&tree, &rope, &vault_entries);
    let refs = collect_term_refs(&tree, &rope);

    let mut resolved_items = Vec::new();
    let mut unresolved_items = Vec::new();

    for occ in &refs {
        if let Some((_, entry)) = index.lookup(&occ.term) {
            resolved_items.push(json!({
                "term": occ.term,
                "canonical_term": entry.term,
                "display": occ.display,
                "line": occ.line,
                "column": occ.column,
                "byte_start": occ.range.start.get(),
                "byte_end": occ.range.end.get(),
                "source": source_label(entry.source),
                "mastered": entry.mastered,
                "summary": entry.definition,
            }));
        } else {
            unresolved_items.push(json!({
                "term": occ.term,
                "display": occ.display,
                "line": occ.line,
                "column": occ.column,
                "byte_start": occ.range.start.get(),
                "byte_end": occ.range.end.get(),
                "reason": "term is not defined in document *[Term]: blocks or local/global glossary vault",
            }));
        }
    }

    let ok = unresolved_items.is_empty();
    if args.common.json {
        let payload = json!({
            "file": target.to_string_lossy(),
            "ok": ok,
            "total_refs": refs.len(),
            "resolved_count": resolved_items.len(),
            "unresolved_count": unresolved_items.len(),
            "document_definitions": index.entries.iter().filter(|e| e.source == GlossarySource::Document).count(),
            "resolved": resolved_items,
            "unresolved": unresolved_items,
        });
        write_json_pretty(out, &payload)?;
    } else if ok {
        write_line(
            out,
            &format!(
                "OK: {} glossary reference(s) in {} resolved cleanly.",
                refs.len(),
                target.display()
            ),
        )?;
    } else {
        for item in &unresolved_items {
            write_line(
                out,
                &format!(
                    "{}:{}:{} unresolved term {:?} (bytes {}..{})",
                    target.display(),
                    item["line"],
                    item["column"],
                    item["term"].as_str().unwrap_or(""),
                    item["byte_start"],
                    item["byte_end"],
                ),
            )?;
        }
    }

    Ok(if ok {
        Outcome::Success
    } else {
        Outcome::Problems
    })
}
