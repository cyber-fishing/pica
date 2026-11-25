//! Fixed buffer acceptance benchmarks (`cargo bench -p pica-buffer`).

#![allow(clippy::unwrap_used, missing_docs)]

use criterion::{BatchSize, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use pica_buffer::{BufferOffset, Rope, TextEdit};

const MIB: usize = 1024 * 1024;

fn document(bytes: usize) -> String {
    let chunk =
        "# Buffer benchmark\n\nCopy-on-write 中文🙂 text with CRLF\r\nand a [link](note.md).\n\n";
    let mut text = String::with_capacity(bytes + chunk.len());
    while text.len() < bytes {
        text.push_str(chunk);
    }
    let mut end = bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

fn buffer(c: &mut Criterion) {
    let text = document(10 * MIB);
    let rope = Rope::from(text.clone());
    let mut group = c.benchmark_group("buffer_10_mib");
    group.sample_size(10);
    group.throughput(Throughput::Bytes(text.len() as u64));
    group.bench_function("build", |b| {
        b.iter_batched(|| text.clone(), Rope::from, BatchSize::LargeInput);
    });
    for (name, at) in [("middle", rope.len() / 2), ("end", rope.len() - 1)] {
        group.bench_function(BenchmarkId::new("single_key_replace", name), |b| {
            b.iter_batched(
                || rope.clone(),
                |mut rope| {
                    rope.apply_edits(&[TextEdit::replace(
                        BufferOffset::new(at)..BufferOffset::new(at + 1),
                        "字",
                    )])
                    .unwrap();
                    rope
                },
                BatchSize::LargeInput,
            );
        });
    }
    group.finish();
}

criterion_group!(benches, buffer);
criterion_main!(benches);
