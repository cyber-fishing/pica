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

fn presentation(c: &mut Criterion) {
    use pica_buffer::{BufferOffset, InputEdit, Rope};
    use pica_markdown::{DialectFlags, SyntaxTree};
    use pica_workspace::{
        DocumentPresentationRecord, PresentationIndex, compute_document_fingerprints_from_tree,
        resolve_presentation,
    };

    let unit = "中文段落 🙂\n\n| Name | Value |\n| --- | ---: |\n| 中文 | 42 |\n\n~~~rust\nfn main() {}\n~~~\n\n";
    let mut text = Rope::from(unit.repeat(8192).as_str());
    let tree = SyntaxTree::parse(&text, DialectFlags::pica());
    let mut initial = PresentationIndex::default();
    initial.update(&tree, &text.reader());
    text.replace(BufferOffset::ZERO..BufferOffset::ZERO, "改")
        .unwrap();
    let edited = tree.reparse(
        &text,
        InputEdit {
            start: BufferOffset::ZERO,
            old_end: BufferOffset::ZERO,
            new_end: BufferOffset::new("改".len()),
        },
    );
    let record = DocumentPresentationRecord::default();
    let mut group = c.benchmark_group("presentation_8192_repetitions");
    group.sample_size(10);
    group.bench_function("full_fingerprints", |b| {
        b.iter(|| {
            let fps = compute_document_fingerprints_from_tree(&edited, &text.to_string());
            let presentation = resolve_presentation(&record, &fps);
            (fps, presentation)
        });
    });
    group.bench_function("initial_index", |b| {
        b.iter(|| {
            let mut index = PresentationIndex::default();
            index.update(&edited, &text.reader());
            (index.resolve(&record), index)
        });
    });
    group.bench_function("paragraph_edit", |b| {
        b.iter_batched_ref(
            || initial.clone(),
            |index| {
                index.update(&edited, &text.reader());
                std::hint::black_box(&*index);
                index.resolve(&record)
            },
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

fn comment_anchors(c: &mut Criterion) {
    use pica_workspace::{TextQuoteSelector, relocate_selector};

    let text = (0..16384)
        .map(|i| format!("section {i:08} TODO fix one value 第{i} 段内容。\n"))
        .collect::<String>();
    let start = text.rfind("TODO").unwrap();
    let selector = TextQuoteSelector::from_range(&text, start..start + 4, None).unwrap();
    let changed = text.replace("value 第", "value 改");
    let mut group = c.benchmark_group("comment_anchor");
    group.bench_function("repeated_quote", |b| {
        b.iter(|| relocate_selector(&text, &selector))
    });
    group.bench_function("changed_context", |b| {
        b.iter(|| relocate_selector(&changed, &selector))
    });
    let flank = "界".repeat(32);
    let original = format!("{flank}{}{flank}", "天".repeat(256));
    let edited = original.replacen(&"天".repeat(131), &format!("{}海", "天".repeat(130)), 1);
    let selector =
        TextQuoteSelector::from_range(&original, flank.len()..original.len() - flank.len(), None)
            .unwrap();
    group.bench_function("edited_quote", |b| {
        b.iter(|| relocate_selector(&edited, &selector))
    });
    group.finish();
}

criterion_group!(benches, workspace, presentation, comment_anchors);
criterion_main!(benches);
