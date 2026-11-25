//! Width-change invalidation for a large virtualized document.

#![allow(clippy::unwrap_used, missing_docs)]

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use pica_editor::{BlockHeight, HeightState, HeightSumTree, Pixels};

fn measured_tree(blocks: usize) -> HeightSumTree {
    HeightSumTree::from_blocks((0..blocks).map(|index| BlockHeight {
        len: 40,
        height: Pixels::new(24.0 + (index % 3) as f32),
        state: HeightState::Measured,
        width_epoch: 1,
    }))
}

fn height(c: &mut Criterion) {
    let tree = measured_tree(100_000);
    let mut group = c.benchmark_group("height_100k_blocks");
    group.sample_size(10);
    group.bench_function("width_epoch_invalidation", |b| {
        b.iter_batched(
            || tree.clone(),
            |mut tree| {
                tree.mark_stale_except(2);
                tree
            },
            BatchSize::LargeInput,
        );
    });
    group.bench_function("visible_page_after_invalidation", |b| {
        let mut tree = tree.clone();
        tree.mark_stale_except(2);
        b.iter(|| {
            for index in 50_000..50_050 {
                std::hint::black_box(tree.get(index));
            }
        });
    });
    group.finish();
}

criterion_group!(benches, height);
criterion_main!(benches);
