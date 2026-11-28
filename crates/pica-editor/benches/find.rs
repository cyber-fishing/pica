//! Background Find scans over large mixed CJK and ASCII documents.

#![allow(clippy::unwrap_used, missing_docs)]

use std::sync::atomic::{AtomicBool, Ordering};

use criterion::{Criterion, criterion_group, criterion_main};
use pica_buffer::Rope;
use pica_editor::{FindOptions, FindState};

const ROW: &str =
    "# 标题 heading 🙂\r\n正文 needle 内容 text with 查找 words and numbers 12345\n\n";

fn document(bytes: usize) -> Rope {
    let mut text = String::with_capacity(bytes + ROW.len());
    while text.len() < bytes {
        text.push_str(ROW);
    }
    Rope::from(text.as_str())
}

fn find(c: &mut Criterion) {
    let literal = FindOptions::default();
    let regex = FindOptions {
        regex: true,
        ..FindOptions::default()
    };
    for (name, bytes) in [("1mb", 1 << 20), ("5mb", 5 << 20)] {
        let text = document(bytes);
        let mut group = c.benchmark_group(format!("find_scan_{name}"));
        group.sample_size(10);
        for (label, query, options) in [
            ("literal", "needle", literal),
            ("regex", r"查找 \w+ and \d+", regex),
        ] {
            let job = FindState::new().begin_query(query, options).unwrap();
            group.bench_function(label, |b| {
                b.iter(|| std::hint::black_box(job.scan(&text, || false)));
            });
        }
        let job = FindState::new().begin_query("needle", literal).unwrap();
        let cancelled = AtomicBool::new(true);
        group.bench_function("cancelled_returns_early", |b| {
            b.iter(|| std::hint::black_box(job.scan(&text, || cancelled.load(Ordering::Relaxed))));
        });
        group.finish();
    }
}

criterion_group!(benches, find);
criterion_main!(benches);
