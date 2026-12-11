//! Presenting one huge top-level block: a 50 000-item list
//! (`cargo bench -p pica-editor --bench presentation`).

#![allow(clippy::unwrap_used, missing_docs)]

use criterion::{Criterion, criterion_group, criterion_main};
use pica_buffer::Rope;
use pica_editor::{ProjectionPolicy, ViewportProjection, present_block};
use pica_markdown::{DialectFlags, SyntaxTree};

const ITEMS: usize = 50_000;

fn presentation(c: &mut Criterion) {
    let text: String = (0..ITEMS)
        .map(|i| format!("- 项目 {i} 🙂 **粗体** [链接](a.md) and `code`\n"))
        .collect();
    let rope = Rope::from(text);
    let tree = SyntaxTree::parse(&rope.reader(), DialectFlags::pica());
    let map = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    let mut group = c.benchmark_group("present_50k_item_list");
    group.sample_size(10);
    group.bench_function("whole_block", |b| {
        b.iter(|| std::hint::black_box(present_block(&rope, &tree, &map, 0)));
    });
    group.finish();
}

criterion_group!(benches, presentation);
criterion_main!(benches);
