//! Parsing a real [`Rope`] against a plain `&str` over the same corpus
//! (`cargo bench -p pica-markdown --bench rope_read`): the cost of the chunked
//! read path, and of `TextSource::slice` on it.

#![allow(clippy::unwrap_used, missing_docs)]

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::{DialectFlags, SyntaxTree};

const MIB: usize = 1024 * 1024;

fn corpus() -> String {
    let chunk = concat!(
        "# 性能 Benchmark 🙂\n\n",
        "A paragraph with **strong**, `code`, $x+y$, 中文 and emoji 👩🏽‍💻.\r\n\r\n",
        "- alpha\n- beta\n- [link](assets/image.png)\n\n",
        "```rust\nfn main() { println!(\"Hello 世界\"); }\n```\n\n",
        "| Name | Value |\n| --- | ---: |\n| 中文🙂 | 42 |\n\n"
    );
    let mut text = String::with_capacity(2 * MIB + chunk.len());
    while text.len() < 2 * MIB {
        text.push_str(chunk);
    }
    let mut end = 2 * MIB;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

fn rope_read(c: &mut Criterion) {
    let text = corpus();
    let rope = Rope::from(text.as_str());
    let flags = DialectFlags::pica();
    let mut group = c.benchmark_group("parse_2_mib");
    group.sample_size(10);
    group.throughput(Throughput::Bytes(text.len() as u64));
    group.bench_function("str", |b| {
        b.iter(|| SyntaxTree::parse(text.as_str(), flags))
    });
    group.bench_function("rope", |b| b.iter(|| SyntaxTree::parse(&rope, flags)));
    group.bench_function("rope_reader", |b| {
        b.iter(|| SyntaxTree::parse(&rope.reader(), flags));
    });
    group.finish();

    let mut group = c.benchmark_group("slice_2_mib");
    let at = rope.len() / 2;
    let inside = BufferOffset::new(at)..BufferOffset::new(at + 40);
    group.bench_function("rope_within_one_chunk", |b| {
        b.iter(|| std::hint::black_box(rope.slice(inside.clone())));
    });
    group.bench_function("rope_whole_document", |b| {
        b.iter(|| std::hint::black_box(rope.slice(BufferOffset::ZERO..rope.end())));
    });
    group.finish();
}

criterion_group!(benches, rope_read);
criterion_main!(benches);
