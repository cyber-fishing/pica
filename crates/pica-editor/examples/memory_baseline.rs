//! Independent-process RSS/VmHWM and Green-CST baseline for issue #129.
//!
//! Run `memory_baseline all`, or `memory_baseline one <case>` for one fresh
//! process. `fixture <case> <new-file>` writes a corpus for the separate GPUI
//! first-frame test. JSON is the only measurement output; Markdown contents
//! are never printed.

#![allow(missing_docs, clippy::print_stdout)]

use std::error::Error;
use std::fs::OpenOptions;
use std::hint::black_box;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use pica_buffer::{BufferOffset, Rope};
use pica_editor::{FoldSource, ProjectionPolicy, ViewportProjection};
use pica_markdown::{DialectFlags, InputEdit, SyntaxTree, diagnostics};

const MIB: usize = 1024 * 1024;
const CASES: &[&str] = &[
    "rich_10_mib",
    "500_tables",
    "50_nested_containers",
    "dense_cjk_emoji",
    "single_block_edits",
];

#[derive(Clone, Copy, Debug)]
struct Memory {
    rss_bytes: u64,
    vm_hwm_bytes: u64,
}

#[cfg(target_os = "linux")]
fn memory() -> io::Result<Option<Memory>> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let field = |name: &str| {
        status
            .lines()
            .find(|line| line.starts_with(name))
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|value| value.parse::<u64>().ok())
            .and_then(|kib| kib.checked_mul(1024))
    };
    let rss_bytes = field("VmRSS:").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "VmRSS is missing from /proc/self/status",
        )
    })?;
    let vm_hwm_bytes = field("VmHWM:").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "VmHWM is missing from /proc/self/status",
        )
    })?;
    Ok(Some(Memory {
        rss_bytes,
        vm_hwm_bytes,
    }))
}

#[cfg(not(target_os = "linux"))]
fn memory() -> io::Result<Option<Memory>> {
    // This portable driver still reports Green bytes; add a platform sampler
    // before treating null RSS fields as a measurement on another OS.
    Ok(None)
}

fn rich() -> String {
    let chunk = concat!(
        "# 性能 Benchmark 🙂\n\n",
        "A paragraph with **strong**, `code`, $x+y$, 中文 and emoji 👩🏽‍💻. EDIT\n\n",
        "- alpha\n- beta\n- [link](assets/image.png)\n\n",
        "```rust\nfn main() { println!(\"Hello 世界\"); }\n```\n\n",
        "| Name | Value |\n| --- | ---: |\n| 中文🙂 | 42 |\n\n"
    );
    let mut text = String::with_capacity(10 * MIB + chunk.len());
    while text.len() < 10 * MIB {
        text.push_str(chunk);
    }
    while text.len() > 10 * MIB {
        text.pop();
    }
    text
}

fn tables() -> String {
    let mut text = String::new();
    for index in 0..500 {
        text.push_str(&format!(
            "| Feature {index} | 中文🙂 | Value |\n| --- | --- | ---: |\n"
        ));
        for row in 0..8 {
            text.push_str(&format!("| cell {row} | 内容🙂 | {} |\n", index + row));
        }
        text.push('\n');
    }
    text.push_str("\nEDIT tail\n");
    text
}

fn corpus(name: &str) -> Option<String> {
    match name {
        "rich_10_mib" => Some(rich()),
        "500_tables" => Some(tables()),
        "50_nested_containers" => Some(format!("{}deep 中文🙂 EDIT\n", "> ".repeat(50))),
        "dense_cjk_emoji" => Some("中文🙂éclair **加粗** `代码` $公式$ EDIT\n\n".repeat(5000)),
        // No blank line: every edit reparses and resolves this same large block.
        "single_block_edits" => Some(
            "EDIT 中文🙂 **加粗** `代码` [链接](https://example.com) soft line\n".repeat(32_768),
        ),
        _ => None,
    }
}

fn report(
    name: &str,
    source_bytes: usize,
    phase: &str,
    elapsed: Duration,
    edits: usize,
    tree: &SyntaxTree,
) -> Result<(), Box<dyn Error>> {
    let memory = memory()?;
    let diagnostics = tree.diagnostic_cache_stats();
    let green_bytes = tree.green_memory_bytes();
    println!(
        "{}",
        serde_json::json!({
            "schema": 1,
            "backend": "headless",
            "corpus": name,
            "source_bytes": source_bytes,
            "phase": phase,
            "elapsed_ms": elapsed.as_secs_f64() * 1000.0,
            "edits": edits,
            "rss_bytes": memory.map(|value| value.rss_bytes),
            "vm_hwm_bytes": memory.map(|value| value.vm_hwm_bytes),
            "green_bytes": green_bytes,
            "green_bytes_per_source_byte": green_bytes as f64 / source_bytes as f64,
            "expanded_block_cache_bytes": tree.expanded_block_cache_bytes(),
            "diagnostic_cache_entries": diagnostics.entries,
            "diagnostic_cache_hits": diagnostics.hits,
            "diagnostic_cache_misses": diagnostics.misses,
        })
    );
    Ok(())
}

fn run_one(name: &str) -> Result<(), Box<dyn Error>> {
    let source = corpus(name).ok_or_else(|| format!("unknown corpus: {name}"))?;
    let source_bytes = source.len();
    let edit_at = source.find("EDIT").ok_or("corpus has no EDIT marker")?;
    let started = Instant::now();
    let mut rope = Rope::from(source.as_str());
    let mut tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let parse_elapsed = started.elapsed();
    drop(source);
    report(name, source_bytes, "parse", parse_elapsed, 0, &tree)?;

    let started = Instant::now();
    let mut map = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    let projection_elapsed = started.elapsed();
    report(
        name,
        source_bytes,
        "headless_projection",
        projection_elapsed,
        0,
        &tree,
    )?;

    let started = Instant::now();
    drop(diagnostics(&tree, &rope));
    let stable = diagnostics(&tree, &rope);
    let stable_elapsed = started.elapsed();
    black_box(&stable);
    black_box(&map);
    report(name, source_bytes, "cache_stable", stable_elapsed, 0, &tree)?;
    drop(stable);

    let edits = if name == "single_block_edits" { 32 } else { 8 };
    let started = Instant::now();
    for step in 0..edits {
        let replacement = if step % 2 == 0 { "x" } else { "E" };
        let range = BufferOffset::new(edit_at)..BufferOffset::new(edit_at + 1);
        rope.replace(range.clone(), replacement)?;
        tree = tree.reparse(
            &rope,
            InputEdit {
                start: range.start,
                old_end: range.end,
                new_end: BufferOffset::new(edit_at + replacement.len()),
            },
        );
        map = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], Some(&map));
    }
    let edit_elapsed = started.elapsed();

    let stable = diagnostics(&tree, &rope);
    black_box(&stable);
    black_box(&map);
    black_box(&rope);
    // Sample before constructing a full comparison tree: allocator retention
    // after dropping that tree would otherwise look like editor cache growth.
    report(
        name,
        source_bytes,
        "after_edits",
        edit_elapsed,
        edits,
        &tree,
    )?;

    // The benchmark cannot pass by keeping a stale incremental tree or map.
    // These deliberately expensive duplicates are constructed only after the
    // final memory sample and therefore do not contaminate any reported phase.
    let full = SyntaxTree::parse(&rope, DialectFlags::pica());
    assert_eq!(tree.green(), full.green());
    assert_eq!(tree.references(), full.references());
    let incremental_diagnostics = diagnostics(&tree, &rope);
    let full_diagnostics = diagnostics(&full, &rope);
    assert_eq!(incremental_diagnostics, full_diagnostics);
    let fresh_map = ViewportProjection::new(&rope, &full, ProjectionPolicy::LiveWysiwyg, &[], None);
    for offset in [0, edit_at, rope.len() / 2, rope.len()] {
        let at = BufferOffset::new(offset);
        assert_eq!(map.fold_at(at), fresh_map.fold_at(at));
    }
    let window = BufferOffset::new(edit_at.saturating_sub(256))
        ..BufferOffset::new((edit_at + 256).min(rope.len()));
    assert_eq!(
        map.folds_in(&window).collect::<Vec<_>>(),
        fresh_map.folds_in(&window).collect::<Vec<_>>()
    );
    Ok(())
}

fn run_root_scan(name: &str) -> Result<(), Box<dyn Error>> {
    let source = corpus(name).ok_or_else(|| format!("unknown corpus: {name}"))?;
    let source_bytes = source.len();
    let rope = Rope::from(source.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    drop(source);
    report(name, source_bytes, "parse", Duration::ZERO, 0, &tree)?;

    // The old Red implementation materialises Document::children here; the
    // persistent-iterator implementation visits exactly the same children
    // without retaining a duplicate flat array.
    let started = Instant::now();
    let children = tree.root().children().collect::<Vec<_>>();
    let elapsed = started.elapsed();
    assert_eq!(children.len(), tree.top_level_count());
    black_box(&children);
    report(name, source_bytes, "red_root_traversal", elapsed, 0, &tree)?;
    black_box(&children);
    drop(diagnostics(&tree, &rope));
    let stable = diagnostics(&tree, &rope);
    black_box(&stable);
    report(name, source_bytes, "cache_stable", Duration::ZERO, 0, &tree)?;
    Ok(())
}

fn run_all() -> Result<(), Box<dyn Error>> {
    let executable = std::env::current_exe()?;
    for &name in CASES {
        let status = Command::new(&executable).arg("one").arg(name).status()?;
        if !status.success() {
            return Err(format!("baseline child failed for {name}: {status}").into());
        }
    }
    Ok(())
}

fn fixture(name: &str, path: &Path) -> Result<(), Box<dyn Error>> {
    let source = corpus(name).ok_or_else(|| format!("unknown corpus: {name}"))?;
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(source.as_bytes())?;
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [_, "all"] => run_all(),
        [_, "one", name] => run_one(name),
        [_, "root-scan", name] => run_root_scan(name),
        [_, "fixture", name, path] => fixture(name, Path::new(path)),
        _ => Err(format!(
            "usage: {} all | one <case> | root-scan <case> | fixture <case> <new-file>; cases: {}",
            args.first().map_or("memory_baseline", String::as_str),
            CASES.join(", ")
        )
        .into()),
    }
}
