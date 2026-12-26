//! Fixed Markdown acceptance benchmarks (`cargo bench -p pica-markdown`).
//!
//! The memory figure is an allocation-model count of the retained green CST,
//! not a process RSS sample. It includes Arc headers, GreenNode values and
//! child arrays; the Rope, red views, inline cache and source text are excluded.

#![allow(clippy::unwrap_used, missing_docs)]

use criterion::{BatchSize, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use pica_buffer::{BufferOffset, TextEdit};
use pica_markdown::{
    DialectFlags, InputEdit, LintConfig, SyntaxTree, diagnostics, diagnostics_with_lints,
};

const MIB: usize = 1024 * 1024;
const KIB: usize = 1024;

fn truncate_boundary(text: &mut String, bytes: usize) {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

fn large_document() -> String {
    let chunk = concat!(
        "# 性能 Benchmark 🙂\n\n",
        "A paragraph with **strong**, `code`, $x+y$, 中文 and emoji 👩🏽‍💻.\n\n",
        "- alpha\n- beta\n- [link](assets/image.png)\n\n",
        "```rust\nfn main() { println!(\"Hello 世界\"); }\n```\n\n",
        "| Name | Value |\n| --- | ---: |\n| 中文🙂 | 42 |\n\n"
    );
    let mut text = String::with_capacity(10 * MIB + chunk.len());
    while text.len() < 10 * MIB {
        text.push_str(chunk);
    }
    truncate_boundary(&mut text, 10 * MIB);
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
    text
}

fn fixed_corpus() -> Vec<(&'static str, String)> {
    vec![
        ("500_tables", tables()),
        ("100_kib_single_line", "A1b2".repeat(100 * KIB / 4)),
        (
            "50_nested_containers",
            format!("{}deep 中文🙂\n", "> ".repeat(50)),
        ),
        (
            "dense_cjk_emoji",
            "中文🙂éclair **加粗** `代码` $公式$\n\n".repeat(5000),
        ),
    ]
}

fn acceptance(c: &mut Criterion) {
    let source = large_document();
    let tree = SyntaxTree::parse(source.as_str(), DialectFlags::pica());
    let mut at = source.len() / 2;
    while !source.is_char_boundary(at) {
        at -= 1;
    }
    let removed = source[at..].chars().next().unwrap().len_utf8();
    let edit = InputEdit::covering(&[TextEdit::replace(
        BufferOffset::new(at)..BufferOffset::new(at + removed),
        "x",
    )])
    .unwrap();
    let mut group = c.benchmark_group("markdown_10_mib");
    group.sample_size(10);
    group.throughput(Throughput::Bytes(source.len() as u64));
    group.bench_function("full_block_parse", |b| {
        b.iter(|| SyntaxTree::parse(source.as_str(), DialectFlags::pica()));
    });
    group.bench_function("single_key_incremental_reparse", |b| {
        b.iter_batched(
            || tree.clone(),
            |tree| {
                let mut changed = source.clone();
                changed.replace_range(at..at + removed, "x");
                tree.reparse(changed.as_str(), edit)
            },
            BatchSize::LargeInput,
        );
    });
    group.bench_function("cached_diagnostics", |b| {
        let _ = diagnostics(&tree, source.as_str());
        b.iter(|| diagnostics(&tree, source.as_str()));
    });
    group.bench_function("cached_diagnostics_with_lints", |b| {
        let cfg = LintConfig::default();
        let _ = diagnostics_with_lints(&tree, source.as_str(), &cfg);
        b.iter(|| diagnostics_with_lints(&tree, source.as_str(), &cfg));
    });
    let bytes = tree.green_memory_bytes();
    println!(
        "green_cst_10_mib: {bytes} bytes, {:.3} B/source-byte (target <= 4)",
        bytes as f64 / source.len() as f64
    );
    group.finish();
}

fn adversarial_shapes(c: &mut Criterion) {
    let mut group = c.benchmark_group("markdown_fixed_shapes");
    group.sample_size(10);
    for (name, source) in fixed_corpus() {
        group.throughput(Throughput::Bytes(source.len() as u64));
        group.bench_function(BenchmarkId::new("full_block_parse", name), |b| {
            b.iter(|| SyntaxTree::parse(source.as_str(), DialectFlags::pica()));
        });
        let tree = SyntaxTree::parse(source.as_str(), DialectFlags::pica());
        let bytes = tree.green_memory_bytes();
        println!(
            "green_cst_{name}: {bytes} bytes, {:.3} B/source-byte",
            bytes as f64 / source.len() as f64
        );
    }
    group.finish();
}

criterion_group!(benches, acceptance, adversarial_shapes);
criterion_main!(benches);
