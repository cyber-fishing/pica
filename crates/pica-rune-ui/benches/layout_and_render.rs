//! Layout engine, RaTeX math pipeline, and headless Rune workbench frame benchmarks
//! (`cargo bench -p pica-rune-ui --bench layout_and_render --locked -- --measurement-time 1 --warm-up-time 0.2 --sample-size 10`).

#![allow(clippy::unwrap_used, missing_docs)]

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use pica_buffer::Rope;
use pica_markdown::{DialectFlags, SyntaxTree};
use pica_rune_ui::bench_support::{
    HeadlessWorkbenchBench, RICH_BENCH_MD, bench_extract_math_keys, bench_rasterize_math_direct,
    bench_resolve_stylesheet, large_40k_markdown,
};

fn layout_and_render_benches(c: &mut Criterion) {
    // 1. DocumentStyleSheet solver (default & custom `[styles.*]`).
    {
        let mut group = c.benchmark_group("layout_engine_stylesheet");
        group.bench_function("resolve_default", |b| {
            b.iter(|| black_box(bench_resolve_stylesheet(true, false)));
        });
        group.bench_function("resolve_custom_styles", |b| {
            b.iter(|| black_box(bench_resolve_stylesheet(true, true)));
        });
        group.finish();
    }

    // 2. CST math extraction & direct RaTeX single-hop rasterization.
    {
        let large_md = large_40k_markdown();
        let rope = Rope::from(large_md);
        let tree = SyntaxTree::parse(&rope.reader(), DialectFlags::pica());

        let mut group = c.benchmark_group("math_pipeline");
        group.sample_size(10);
        group.bench_function("cst_extract_keys_40k_doc", |b| {
            b.iter(|| black_box(bench_extract_math_keys(&rope, &tree)));
        });
        group.bench_function("direct_rasterize_inline", |b| {
            b.iter(|| {
                black_box(bench_rasterize_math_direct(
                    "\\sum_{i=1}^n x_i^2 = \\alpha + \\beta",
                    false,
                ))
            });
        });
        group.bench_function("direct_rasterize_display", |b| {
            b.iter(|| {
                black_box(bench_rasterize_math_direct(
                    "\\mathcal{F}\\{f\\}(\\omega) = \\int_{-\\infty}^{\\infty} f(t)\\,e^{-i\\omega t}\\,dt",
                    true,
                ))
            });
        });
        group.finish();
    }

    // 3. Full headless Rune Runtime frames: rich doc, 40k-word virtualized doc scroll,
    //    incremental typing, and live_only sidebar drag.
    {
        let mut rich = HeadlessWorkbenchBench::open(RICH_BENCH_MD, (1440.0, 900.0)).unwrap();
        let large_md = large_40k_markdown();
        let mut large_scroll = HeadlessWorkbenchBench::open(&large_md, (1440.0, 900.0)).unwrap();
        let mut large_typing = HeadlessWorkbenchBench::open(&large_md, (1440.0, 900.0)).unwrap();
        let mut drag_bench = HeadlessWorkbenchBench::open(RICH_BENCH_MD, (1440.0, 900.0)).unwrap();

        let mut group = c.benchmark_group("rune_workbench_frames");
        group.sample_size(10);

        group.bench_function("rich_doc_full_frame", |b| {
            b.iter(|| black_box(rich.render_invalidated_frame()));
        });

        let mut scroll_dir = -1.0_f32;
        group.bench_function("large_40k_virtual_scroll_frame", |b| {
            b.iter(|| {
                scroll_dir = -scroll_dir;
                black_box(large_scroll.step_wheel_scroll(scroll_dir * 180.0))
            });
        });

        let mut insert_next = true;
        group.bench_function("large_40k_incremental_typing_frame", |b| {
            b.iter(|| {
                let shaped = large_typing.step_incremental_edit(insert_next);
                insert_next = !insert_next;
                black_box(shaped)
            });
        });

        let mut drag_phase = 0_i32;
        group.bench_function("sidebar_live_drag_frame", |b| {
            b.iter(|| {
                drag_phase = (drag_phase + 1) % 20;
                let dx = ((drag_phase - 10) * 3) as f32;
                black_box(drag_bench.step_live_sidebar_drag(dx))
            });
        });

        group.finish();
    }
}

criterion_group!(benches, layout_and_render_benches);
criterion_main!(benches);
