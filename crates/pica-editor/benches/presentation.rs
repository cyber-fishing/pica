//! Presenting one huge top-level block: the whole 50 000-item list against a
//! window of 64 leaves (`cargo bench -p pica-editor --bench presentation`).

#![allow(clippy::unwrap_used, missing_docs)]

use criterion::{Criterion, criterion_group, criterion_main};
use pica_buffer::Rope;
use pica_editor::{DisplayMap, ProjectionPolicy, present_block, present_block_selected};
use pica_markdown::{DialectFlags, SyntaxTree};

const ITEMS: usize = 50_000;
const WINDOW: usize = 64;

fn presentation(c: &mut Criterion) {
    let text: String = (0..ITEMS)
        .map(|i| format!("- 项目 {i} 🙂 **粗体** [链接](a.md) and `code`\n"))
        .collect();
    let rope = Rope::from(text);
    let tree = SyntaxTree::parse(&rope.reader(), DialectFlags::pica());
    let map = DisplayMap::build(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    let mut group = c.benchmark_group("present_50k_item_list");
    group.sample_size(10);
    group.bench_function("whole_block", |b| {
        b.iter(|| std::hint::black_box(present_block(&rope, &tree, &map, 0)));
    });
    group.bench_function("window_of_64_leaves", |b| {
        b.iter(|| {
            std::hint::black_box(present_block_selected(
                &rope,
                &tree,
                &map,
                0,
                &mut |leaves| {
                    let middle = leaves.len() / 2;
                    std::iter::once(middle..middle + WINDOW).collect()
                },
            ))
        });
    });
    group.finish();
}

criterion_group!(benches, presentation);
criterion_main!(benches);
