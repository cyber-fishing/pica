//! Synthetic M2 workspace index/search/rename benchmarks.

#![allow(clippy::unwrap_used, missing_docs)]

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use pica_editor::FindOptions;
use pica_workspace::{SearchQuery, WorkspaceConfig, WorkspaceSession};

const DOCUMENTS: usize = 256;

struct Fixture {
    _root: tempfile::TempDir,
    session: WorkspaceSession,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("target.md"), "# Target\n\nneedle target\n").unwrap();
    for index in 0..DOCUMENTS {
        std::fs::write(
            root.path().join(format!("note-{index:03}.md")),
            format!(
                "---\ntitle: Note {index}\ntags: [benchmark, 中文]\n---\n# Heading {index} 🙂\n\nneedle body {index}\n[target](target.md#target)\n[missing](missing-{index}.png)\n"
            ),
        )
        .unwrap();
    }
    let session = WorkspaceSession::open(root.path(), WorkspaceConfig::default()).unwrap();
    Fixture {
        _root: root,
        session,
    }
}

fn workspace(c: &mut Criterion) {
    let fixture = fixture();
    let mut group = c.benchmark_group("workspace_257_documents");
    group.sample_size(10);
    group.bench_function("index_outlines_metadata_links", |b| {
        b.iter_batched(
            || fixture.session.snapshot(),
            |snapshot| snapshot.index(),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("search_all_needle_hits", |b| {
        b.iter_batched(
            || {
                (
                    fixture.session.snapshot(),
                    SearchQuery {
                        pattern: "needle".into(),
                        options: FindOptions::default(),
                        limit: usize::MAX,
                    },
                )
            },
            |(snapshot, query)| snapshot.search(&query).unwrap(),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("rename_reference_plan", |b| {
        let from = fixture.session.resolve("target.md").unwrap();
        let to = fixture.session.resolve("renamed target🙂.md").unwrap();
        b.iter(|| fixture.session.plan_rename_references(&from, &to).unwrap());
    });
    group.finish();
}

criterion_group!(benches, workspace);
criterion_main!(benches);
