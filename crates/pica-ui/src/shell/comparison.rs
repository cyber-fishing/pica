//! Read-only, paged snapshots. Destructive actions carry the identity the user saw.
use std::sync::Arc;

use super::WorkbenchView;
use crate::{
    components::{self, Button},
    i18n,
    model::WorkspaceModel,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, WeakEntity, Window,
    div, px,
};
use gpui::{InteractiveElement as _, StatefulInteractiveElement as _};
use pica_buffer::{Revision, Rope};
use pica_workspace::{DocumentId, RecoveryBase, ScanCancel, WorkspacePath};

use crate::task_center::{Completion, Progress, Scope, TaskHandle, TaskKind, work};

#[derive(Clone)]
enum Choice {
    Buffer(DocumentId, Revision),
    Recovery(u64, Revision),
}
struct Comparison {
    owner: WeakEntity<WorkbenchView>,
    model: Entity<WorkspaceModel>,
    path: WorkspacePath,
    choice: Choice,
    mine: Arc<[String]>,
    has_bom: bool,
    disk: Result<Vec<String>, String>,
    version: Option<RecoveryBase>,
    page: usize,
    timestamp: Option<u64>,
    loading: bool,
    stopped: bool,
    read_cancel: ScanCancel,
    copy: Option<ScanCancel>,
}

impl Drop for Comparison {
    fn drop(&mut self) {
        self.read_cancel.cancel();
        if let Some(cancel) = &self.copy {
            cancel.cancel();
        }
    }
}

// Bound each rendered text run, including files consisting of one very long line.
fn pages(text: &str, cancel: &ScanCancel) -> Vec<String> {
    let mut result = Vec::new();
    let mut rest = text;
    while !rest.is_empty() && !cancel.is_cancelled() {
        let mut end = rest.floor_char_boundary(3500.min(rest.len()));
        if end < rest.len()
            && let Some(i) = rest[..end].rfind('\n')
            && i > 0
        {
            end = i + 1;
        }
        result.push(rest[..end].into());
        rest = &rest[end..];
    }
    result
}
fn date(ms: Option<u64>) -> String {
    ms.and_then(|t| i64::try_from(t).ok())
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| i18n::tr("workbench.unknown_time").to_string())
}
impl WorkbenchView {
    pub(super) fn compare_conflict(
        &mut self,
        doc: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.model() else { return };
        let session = model.read(cx).session();
        let (Some(path), Some(document)) = (session.document_path(doc), session.document(doc))
        else {
            return;
        };
        self.compare_versions(
            path.clone(),
            (document.text().clone(), document.metadata().has_bom),
            Choice::Buffer(doc, document.revision()),
            None,
            window,
            cx,
        );
    }
    pub(super) fn compare_recovery(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self.recovery_drafts.get(index) else {
            return;
        };
        self.compare_versions(
            d.path.clone(),
            (Rope::from(d.content.as_str()), d.has_bom),
            Choice::Recovery(d.updated_at_ms, d.revision),
            Some(d.updated_at_ms),
            window,
            cx,
        );
    }
    fn compare_versions(
        &self,
        path: WorkspacePath,
        (mine, has_bom): (Rope, bool),
        choice: Choice,
        timestamp: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.model().cloned() else {
            return;
        };
        let source = model.read(cx).session().file_lister();
        let owner = cx.weak_entity();
        let title = format!("{} · {}", i18n::tr("workbench.compare"), path);
        let cancel = ScanCancel::new();
        let stop = cancel.clone();
        let task = TaskHandle::start(
            model.read(cx).task_center(),
            TaskKind::Open,
            Scope::Workspace,
            title.clone(),
            Progress::Indeterminate,
            move || stop.cancel(),
            cx,
        );
        let view = cx.new(|_| Comparison {
            owner,
            model,
            path: path.clone(),
            choice,
            mine: Arc::default(),
            has_bom,
            disk: Ok(Vec::new()),
            version: None,
            page: 0,
            timestamp,
            loading: true,
            stopped: false,
            read_cancel: cancel.clone(),
            copy: None,
        });
        view.update(cx, |_, cx| {
            cx.spawn(async move |view, cx| {
                let stop = cancel.clone();
                let (mine, disk) = cx
                    .background_executor()
                    .spawn(async move {
                        let disk = source
                            .comparison_bytes_cancellable(&path, &stop)
                            .map_err(|e| e.to_string())
                            .and_then(|(bytes, v)| {
                                String::from_utf8(bytes)
                                    .map(|s| {
                                        (pages(s.strip_prefix('\u{feff}').unwrap_or(&s), &stop), v)
                                    })
                                    .map_err(|e| e.to_string())
                            });
                        (pages(&mine.to_string(), &stop), disk)
                    })
                    .await;
                let cancelled = cancel.is_cancelled();
                if let Some(task) = task {
                    let (outcome, message) = match &disk {
                        _ if cancelled => (Completion::Cancelled, String::new()),
                        Ok(_) => (Completion::Succeeded, String::new()),
                        Err(error) => (Completion::Failed, error.clone()),
                    };
                    cx.update(|cx| task.finish_simple(outcome, message, cx));
                }
                let _ = view.update(cx, |this, cx| {
                    this.loading = false;
                    this.stopped = cancelled;
                    if !cancelled {
                        this.mine = mine.into();
                        this.version = disk.as_ref().ok().map(|(_, v)| *v);
                        this.disk = disk.map(|(pages, _)| pages);
                    }
                    cx.notify();
                });
            })
            .detach();
        });
        components::open_sized_content_dialog(
            window,
            cx,
            title,
            view.into(),
            Some(880.),
            None,
            |_, _| {},
        );
    }
}

impl Comparison {
    fn recovery_index(&self, owner: &WorkbenchView) -> Option<usize> {
        let Choice::Recovery(time, revision) = self.choice else {
            return None;
        };
        owner
            .recovery_drafts
            .iter()
            .position(|d| d.path == self.path && d.updated_at_ms == time && d.revision == revision)
    }
    fn decide(&self, discard: bool, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.owner.update(cx, |owner, cx| {
            if owner.model() != Some(&self.model) {
                return;
            }
            match self.choice {
                Choice::Buffer(doc, revision) => {
                    if self
                        .model
                        .read(cx)
                        .session()
                        .document(doc)
                        .is_none_or(|d| d.revision() != revision)
                    {
                        components::close_dialog(window, cx);
                        owner.compare_conflict(doc, window, cx);
                        return;
                    }
                    if let Some(version) = self.version {
                        components::close_dialog(window, cx);
                        owner.confirm_disk_snapshot(doc, version, window, cx);
                    }
                }
                Choice::Recovery(..) => {
                    let Some(i) = self.recovery_index(owner) else {
                        return;
                    };
                    if discard {
                        components::close_dialog(window, cx);
                        owner.confirm_discard_recovery(i, window, cx);
                    } else {
                        match owner.restore_recovery(i, window, cx) {
                            Ok(_) => components::close_dialog(window, cx),
                            Err(e) => components::toast(
                                window,
                                cx,
                                components::ToastKind::Error,
                                e.to_string(),
                            ),
                        };
                    }
                }
            }
        });
    }

    fn save_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.copy.is_some() {
            return;
        }
        let root = self.model.read(cx).session().root().to_path_buf();
        let pages = Arc::clone(&self.mine);
        let has_bom = self.has_bom;
        let tasks = self
            .model
            .read(cx)
            .task_center()
            .map(|tasks| tasks.downgrade());
        let picked = cx.prompt_for_new_path(&root, Some(self.path.file_name()));
        let cancel = ScanCancel::new();
        self.copy = Some(cancel.clone());
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(to))) = picked.await else {
                let _ = this.update_in(cx, |this, _, cx| {
                    this.copy = None;
                    cx.notify();
                });
                return;
            };
            if cancel.is_cancelled() {
                let _ = this.update_in(cx, |this, _, cx| {
                    this.copy = None;
                    cx.notify();
                });
                return;
            }
            let total = pages.len();
            let stop = cancel.clone();
            let task = gpui::AsyncApp::update(cx, |cx| {
                TaskHandle::start(
                    tasks.and_then(|tasks| tasks.upgrade()),
                    TaskKind::Export,
                    Scope::Workspace,
                    i18n::tr("workbench.save_copy").to_string(),
                    Progress::Count {
                        label: "tasks.copy_pages",
                        done: 0,
                        total,
                    },
                    move || stop.cancel(),
                    cx,
                )
            });
            let result = work::spawn(
                cx.background_executor().clone(),
                move |progress: &dyn work::ProgressReporter<usize>| {
                    write_copy(&to, &pages, has_bom, &cancel, |done| progress.report(done))
                },
            )
            .observe(|done| {
                if let Some(task) = &task {
                    gpui::AsyncApp::update(cx, |cx| {
                        task.report(
                            Progress::Count {
                                label: "tasks.copy_pages",
                                done,
                                total,
                            },
                            cx,
                        )
                    });
                }
            })
            .await;
            if let Some(task) = task {
                let (outcome, message) = match &result {
                    Ok(true) => (Completion::Succeeded, String::new()),
                    Ok(false) => (Completion::Cancelled, String::new()),
                    Err(error) => (Completion::Failed, error.to_string()),
                };
                gpui::AsyncApp::update(cx, |cx| task.finish_simple(outcome, message, cx));
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.copy = None;
                cx.notify();
                match result {
                    Ok(true) => components::close_dialog(window, cx),
                    Ok(false) => {}
                    Err(e) => {
                        components::toast(window, cx, components::ToastKind::Error, e.to_string())
                    }
                }
            });
        })
        .detach();
    }
}
fn write_copy(
    to: &std::path::Path,
    pages: &[String],
    has_bom: bool,
    cancel: &ScanCancel,
    mut progress: impl FnMut(usize),
) -> std::io::Result<bool> {
    use std::io::Write;
    let parent = to.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    if has_bom {
        file.write_all(&[0xef, 0xbb, 0xbf])?;
    }
    for (index, page) in pages.iter().enumerate() {
        if cancel.is_cancelled() {
            return Ok(false);
        }
        file.write_all(page.as_bytes())?;
        progress(index + 1);
    }
    file.as_file().sync_all()?;
    if cancel.is_cancelled() {
        return Ok(false);
    }
    file.persist_noclobber(to).map_err(|e| e.error)?;
    Ok(true)
}

impl Render for Comparison {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.loading || self.stopped {
            let message = if self.stopped {
                "tasks.cancelled"
            } else {
                "workbench.loading_versions"
            };
            return div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .p_3()
                .child(i18n::tr(message))
                .child(
                    Button::new("compare-stop")
                        .label(i18n::tr(if self.stopped {
                            "tasks.close"
                        } else {
                            "tasks.cancel"
                        }))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.stopped {
                                components::close_dialog(window, cx);
                            } else {
                                this.read_cancel.cancel();
                            }
                        })),
                )
                .into_any_element();
        }
        let theme = crate::Theme::current(cx);
        let stacked = window.viewport_size().width < px(600.);
        let pane = |id: &'static str, label: &'static str, when: Option<u64>, body: &str| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(i18n::tr(label)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_muted)
                        .child(date(when)),
                )
                .child(
                    div()
                        .id(id)
                        .h(px(if stacked { 85. } else { 176. }))
                        .overflow_y_scroll()
                        .p_2()
                        .bg(theme.editor_background)
                        .child(body.to_owned()),
                )
        };
        let recovery = matches!(self.choice, Choice::Recovery(..));
        let n = self
            .mine
            .len()
            .max(self.disk.as_ref().map_or(0, Vec::len))
            .max(1);
        let empty = i18n::tr("workbench.no_text");
        let body = |s: &[String]| {
            s.get(self.page).cloned().unwrap_or_else(|| {
                if s.is_empty() {
                    empty.to_string()
                } else {
                    String::new()
                }
            })
        };
        let disk = self
            .disk
            .as_ref()
            .map(|pages| body(pages))
            .unwrap_or_else(Clone::clone);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .when(stacked, |row| row.flex_col())
                    .gap_2()
                    .child(pane(
                        "mine",
                        if recovery {
                            "workbench.draft"
                        } else {
                            "workbench.mine"
                        },
                        self.timestamp,
                        &body(&self.mine),
                    ))
                    .child(pane(
                        "disk",
                        "workbench.disk",
                        self.version.and_then(|v| v.modified_ms),
                        &disk,
                    )),
            )
            .when(n > 1, |view| {
                view.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new("prev")
                                .label("‹")
                                .accessibility_label(i18n::tr("review.previous"))
                                .disabled(self.page == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.page = this.page.saturating_sub(1);
                                    cx.notify();
                                })),
                        )
                        .child(format!("{} / {n}", self.page + 1))
                        .child(
                            Button::new("next")
                                .label("›")
                                .accessibility_label(i18n::tr("review.next"))
                                .disabled(self.page + 1 >= n)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.page = (this.page + 1).min(n - 1);
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new("compare-close")
                            .label(i18n::tr("workbench.close_comparison"))
                            .on_click(|_, window, cx| components::close_dialog(window, cx)),
                    )
                    .child(
                        Button::new("compare-save-as")
                            .label(i18n::tr("workbench.save_copy"))
                            .loading(self.copy.is_some())
                            .disabled(self.copy.is_some())
                            .on_click(cx.listener(|this, _, w, cx| this.save_copy(w, cx))),
                    )
                    .when(self.copy.is_some(), |row| {
                        row.child(
                            Button::new("compare-cancel-copy")
                                .label(i18n::tr("tasks.cancel"))
                                .on_click(cx.listener(|this, _, _, _| {
                                    if let Some(cancel) = &this.copy {
                                        cancel.cancel();
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new("compare-use")
                            .label(i18n::tr(if recovery {
                                "shell.restore"
                            } else {
                                "shell.load_disk"
                            }))
                            .disabled(self.version.is_none())
                            .on_click(cx.listener(|this, _, w, cx| this.decide(false, w, cx))),
                    )
                    .children(recovery.then(|| {
                        Button::new("compare-discard")
                            .danger()
                            .label(i18n::tr("shell.discard"))
                            .on_click(cx.listener(|this, _, w, cx| this.decide(true, w, cx)))
                    })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_a_comparison_copy_discards_its_partial_output() {
        let dir = tempfile::tempdir().expect("workspace");
        let target = dir.path().join("copy.md");
        let cancel = ScanCancel::new();
        let written = write_copy(
            &target,
            &["第一段\n".into(), "第二段\n".into()],
            true,
            &cancel,
            |done| {
                assert_eq!(done, 1);
                cancel.cancel();
            },
        )
        .expect("cancelled copy");
        assert!(!written);
        assert_eq!(dir.path().read_dir().expect("list").count(), 0);
    }
}
