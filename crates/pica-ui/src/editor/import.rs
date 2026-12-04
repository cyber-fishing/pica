//! Importing media (images, audio, video) and inserting references to it:
//! pasted bytes, picked or dropped files, and the links of other dropped
//! files. The work runs off the UI thread, reports progress for large files,
//! can be cancelled, and ends in one revision-pinned transaction, so one
//! import is one Undo step.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::Context;
use pica_workspace::{AssetError, AssetStore, ImportHooks, WorkspacePath};

use super::import_job::{ImportCancel, ImportJob};
use super::{EditorEvent, EditorView};
use crate::i18n;
use crate::settings::SettingsManager;
use crate::task_center::{Completion, Phase, Progress, Scope, TaskHandle, TaskKind};

/// How often the UI thread looks at a running import's progress.
const PROGRESS_POLL: Duration = Duration::from_millis(300);
/// Files smaller than this finish too quickly to be worth a progress notice.
const PROGRESS_MIN_BYTES: u64 = 8 * 1024 * 1024;

/// The import work: a store (or why there is none), the document and the
/// cancellation/progress hooks of this job.
pub(super) type ImportWork =
    Box<dyn FnOnce(Result<&AssetStore, String>, &WorkspacePath, &ImportJob) -> ImportBatch + Send>;

/// What an import produced: Markdown to insert and one message per image
/// that could not be imported. Failures never cancel the Markdown.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ImportBatch {
    pub(super) markdown: String,
    pub(super) failures: Vec<String>,
}

impl ImportBatch {
    pub(super) fn inserted(markdown: String) -> Self {
        Self {
            markdown,
            failures: Vec::new(),
        }
    }

    pub(super) fn failed(message: String) -> Self {
        Self {
            markdown: String::new(),
            failures: vec![message],
        }
    }
}

/// Imports `sources` with `store` (or reports why there is none) and puts
/// the ready-made `links` first, separated by blank lines.
fn import_batch(
    store: Result<&AssetStore, String>,
    document: &WorkspacePath,
    sources: &[PathBuf],
    links: Vec<String>,
    job: &ImportJob,
    observe_progress: impl Fn(u64, u64) + Sync,
) -> ImportBatch {
    let mut parts = links;
    let mut failures = Vec::new();
    let on_progress = |done, total| {
        job.record(done, total);
        observe_progress(done, total);
    };
    let hooks = ImportHooks {
        cancel: Some(job.cancel_flag()),
        progress: Some(&on_progress),
    };
    for (index, source) in sources.iter().enumerate() {
        let name = source
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        job.start_file(name.clone(), index, sources.len());
        let store = match &store {
            Ok(store) => store,
            Err(error) => {
                failures.push(format!("Cannot import {name}: {error}"));
                continue;
            }
        };
        match store.import_file_with(document, source, hooks) {
            Ok(asset) => parts.push(asset.markdown),
            Err(AssetError::Cancelled) => break,
            Err(error) => failures.push(format!("Cannot import {name}: {error}")),
        }
    }
    ImportBatch {
        markdown: parts.join("\n\n"),
        failures,
    }
}

impl EditorView {
    /// Imports media files (images, audio, video) chosen in a picker or dropped onto the editor. All
    /// files are validated and stored off the UI thread, then their references
    /// are inserted by one revision-pinned transaction and one Undo step.
    pub fn import_media_files(&mut self, sources: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.import_files(sources, Vec::new(), cx);
    }

    /// Like [`Self::import_media_files`], inserting the ready-made Markdown
    /// `links` of other dropped files in the same transaction. The links go
    /// in even when an image fails or the asset store is unavailable.
    pub(super) fn import_files(
        &mut self,
        sources: Vec<PathBuf>,
        links: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if (sources.is_empty() && links.is_empty()) || self.marked_range(cx).is_some() {
            return;
        }
        if !self.note_media_enabled {
            let markdown = links.join("\n\n");
            if !markdown.is_empty() {
                self.run(
                    &|session, pane| pica_editor::commands::paste(session, pane, &markdown),
                    cx,
                );
            }
            return;
        }
        self.spawn_asset_import(
            Box::new(move |store, document, hooks| {
                import_batch(store, document, &sources, links, hooks, |_, _| {})
            }),
            cx,
        );
    }

    pub(super) fn spawn_asset_import(&mut self, work: ImportWork, cx: &mut Context<Self>) {
        let selections = self.selections(cx);
        let directory = SettingsManager::global(cx).map_or_else(
            || "assets".to_owned(),
            |manager| manager.read(cx).settings().files.asset_directory.clone(),
        );
        let (store, path) = {
            let model = self.model.read(cx);
            let Some(path) = model.session().document_path(self.doc).cloned() else {
                return;
            };
            let store = model
                .session()
                .asset_store(&directory)
                .map_err(|error| error.to_string());
            (store, path)
        };
        let epoch = self.note_media_epoch;
        let doc = self.doc;
        let Some(track) = self.model.update(cx, |model, _| {
            model.configure_document(doc, |document| document.track(selections))
        }) else {
            return;
        };
        let job = Arc::new(ImportJob::default());
        self.imports.push(job.clone());
        let worker = job.clone();
        let task_job = job.clone();
        let slot = Rc::new(RefCell::new(None));
        let task_slot = Rc::clone(&slot);
        cx.spawn(async move |this, cx| {
            let job = task_job;
            let batch = cx
                .background_executor()
                .spawn(async move { work(store.as_ref().map_err(Clone::clone), &path, &worker) })
                .await;
            job.finish();
            let mut task = task_slot.borrow_mut().take();
            let detached_task = task.clone();
            let finished = this.update(cx, |this, cx| {
                this.imports.retain(|running| !Arc::ptr_eq(running, &job));
                this.finish_import(batch, track, job.was_cancelled(), task.take(), epoch, cx);
            });
            if finished.is_err()
                && let Some(task) = detached_task
            {
                cx.update(|cx| {
                    task.finish(
                        Completion::Cancelled,
                        i18n::tr("editor.import_cancelled").to_string(),
                        Vec::new(),
                        None,
                        cx,
                    )
                });
            }
        })
        .detach();
        self.watch_import_progress(job, slot, cx);
    }

    /// Cancels every running import of this view. The file being copied is
    /// discarded; files that were already stored stay, and their embeds are
    /// still inserted.
    pub fn cancel_imports(&mut self) {
        for job in &self.imports {
            job.cancel();
        }
    }

    /// Tells the user how far a large import is, until it finishes.
    fn watch_import_progress(
        &self,
        job: Arc<ImportJob>,
        task: Rc<RefCell<Option<TaskHandle>>>,
        cx: &mut Context<Self>,
    ) {
        let center = self.task_center.clone();
        let document = self.doc;
        cx.spawn(async move |this, cx| {
            let mut last_percent = None;
            while !job.is_finished() {
                cx.background_executor().timer(PROGRESS_POLL).await;
                if job.is_finished() {
                    break;
                }
                let minimum = if task.borrow().is_some() {
                    0
                } else {
                    PROGRESS_MIN_BYTES
                };
                let Some(
                    progress @ Progress::Import {
                        bytes_done,
                        bytes_total,
                        ..
                    },
                ) = job.progress(minimum)
                else {
                    continue;
                };
                if let Some(center) = &center {
                    let Some(center) = center.upgrade() else {
                        return;
                    };
                    cx.update(|cx| {
                        let mut active = task.borrow_mut();
                        if let Some(task) = active.as_ref() {
                            task.report(progress, cx);
                        } else {
                            let mut handle = center.update(cx, |center, cx| {
                                center.begin(
                                    TaskKind::Import,
                                    Scope::Document(document),
                                    i18n::tr("tasks.import_title").to_string(),
                                    cx,
                                )
                            });
                            let cancel = job.clone();
                            handle.enter(
                                Phase::Running,
                                progress,
                                Some(Box::new(move || cancel.cancel())),
                                cx,
                            );
                            *active = Some(handle);
                        }
                    });
                    continue;
                }
                let percent = (bytes_done.saturating_mul(100) / bytes_total).min(100);
                if last_percent == Some(percent) {
                    continue;
                }
                let first = last_percent.is_none();
                last_percent = Some(percent);
                if this
                    .update(cx, |_, cx| {
                        if first {
                            cx.emit(EditorEvent::ImportStarted {
                                cancel: ImportCancel::new(job.clone()),
                            });
                        }
                        let message = i18n::text(
                            "editor.importing",
                            &[("percent".to_owned(), percent.to_string())],
                            "Importing media…",
                        );
                        cx.emit(EditorEvent::Notice {
                            message: message.to_string(),
                        });
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    fn png() -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::new(4, 3)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("encode PNG");
        bytes
    }

    fn workspace() -> (tempfile::TempDir, WorkspaceSession, WorkspacePath) {
        let dir = tempfile::tempdir().expect("temp dir");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let document = session.resolve("笔记.md").expect("document");
        (dir, session, document)
    }

    #[test]
    fn a_bad_image_is_reported_but_links_and_good_images_are_kept() {
        let (_dir, session, document) = workspace();
        let sources = tempfile::tempdir().expect("sources");
        let good = sources.path().join("好 图.png");
        let bad = sources.path().join("坏 🙂.png");
        std::fs::write(&good, png()).expect("good");
        std::fs::write(&bad, b"not an image").expect("bad");
        let store = session.asset_store("assets").expect("store");
        let batch = import_batch(
            Ok(&store),
            &document,
            &[bad, good],
            vec!["[a.pdf](a.pdf)".to_owned()],
            &ImportJob::default(),
            |_, _| {},
        );
        assert!(
            batch
                .markdown
                .starts_with("[a.pdf](a.pdf)\n\n![](assets/pica-")
        );
        assert_eq!(batch.failures.len(), 1);
        assert!(
            batch.failures[0].contains("坏 🙂.png"),
            "{:?}",
            batch.failures
        );
    }

    #[test]
    fn links_survive_an_unavailable_asset_store() {
        let (_dir, _session, document) = workspace();
        let links = vec!["[a.pdf](a.pdf)".to_owned()];
        let batch = import_batch(
            Err("no store".to_owned()),
            &document,
            &[],
            links.clone(),
            &ImportJob::default(),
            |_, _| {},
        );
        assert_eq!(batch, ImportBatch::inserted("[a.pdf](a.pdf)".to_owned()));
        let batch = import_batch(
            Err("no store".to_owned()),
            &document,
            &[PathBuf::from("/x/图.png")],
            links,
            &ImportJob::default(),
            |_, _| {},
        );
        assert_eq!(batch.markdown, "[a.pdf](a.pdf)");
        assert_eq!(batch.failures, ["Cannot import 图.png: no store"]);
    }

    #[test]
    fn a_cancel_after_a_file_was_stored_still_inserts_that_file() {
        let (_dir, session, document) = workspace();
        let sources = tempfile::tempdir().expect("sources");
        let first = sources.path().join("第一 🙂.png");
        let second = sources.path().join("第二.png");
        std::fs::write(&first, png()).expect("first");
        std::fs::write(&second, png()).expect("second");
        let store = session.asset_store("assets").expect("store");
        let job = ImportJob::default();
        // Cancellation while the second file is copied keeps the first embed.
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let progress = |_: u64, _: u64| {
            if calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 1 {
                job.cancel();
            }
        };
        let batch = import_batch(
            Ok(&store),
            &document,
            &[first, second],
            Vec::new(),
            &job,
            progress,
        );
        assert!(batch.markdown.starts_with("![](assets/pica-"), "{batch:?}");
        assert_eq!(batch.markdown.matches("![](").count(), 1, "{batch:?}");
        assert!(batch.failures.is_empty());
    }
}
