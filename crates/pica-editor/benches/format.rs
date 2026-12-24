//! Issue #595 `1m_long` local block formatting and incremental `verify::accept` benchmark.

#![allow(clippy::unwrap_used, missing_docs)]

use criterion::{Criterion, criterion_group, criterion_main};
use pica_buffer::{BufferMetadata, BufferOffset, Rope};
use pica_editor::DocumentSession;
use pica_editor::format::{FormatOptions, format_block_edits, format_edits};
use pica_markdown::DialectFlags;

fn build_1m_long_document() -> (DocumentSession, BufferOffset, BufferOffset) {
    let unit = "## 章节标题\n\n这是一段用于百万字性能回归基准测试的中文与 English 混合段落。\n\n| 列名 | 数值 |\n| ---- | ---: |\n| 样本 |   42 |\n\n```rust\nfn bench_sample() -> usize { 42 }\n```\n\n";
    let half_reps = 2_800; // ~500 KiB before + ~500 KiB after ≈ 1,000,000 bytes
    let mut text = String::with_capacity(unit.len() * half_reps * 2 + 256);
    for _ in 0..half_reps {
        text.push_str(unit);
    }
    let target_start = BufferOffset::new(text.len());
    text.push_str("|名称|图标|数值|\n|-|-|-|\n|家庭|👨‍👩‍👧|42|\n\n");
    let target_end = BufferOffset::new(text.len() - 1);
    for _ in 0..half_reps {
        text.push_str(unit);
    }
    let session = DocumentSession::new(
        Rope::from(text.as_str()),
        BufferMetadata::default(),
        DialectFlags::pica(),
    );
    (session, target_start, target_end)
}

fn format_1m_long(c: &mut Criterion) {
    let (session, start, end) = build_1m_long_document();
    let mut group = c.benchmark_group("format_1m_long");
    group.sample_size(10);
    group.bench_function("full_document_level1", |b| {
        b.iter(|| format_edits(&session));
    });
    group.bench_function("single_block_level1_incremental_verify", |b| {
        let opts = FormatOptions::strict();
        b.iter(|| format_block_edits(&session, start..end, &opts));
    });
    group.bench_function("single_block_level2_constructive", |b| {
        let opts = FormatOptions::constructive();
        b.iter(|| format_block_edits(&session, start..end, &opts));
    });
    group.finish();
}

criterion_group!(benches, format_1m_long);
criterion_main!(benches);
