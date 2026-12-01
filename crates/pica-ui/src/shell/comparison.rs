//! Read-only, paged snapshots. Destructive actions carry the identity the user saw.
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
use pica_workspace::{DocumentId, RecoveryBase, WorkspacePath};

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
    mine: Vec<String>,
    disk: Result<Vec<String>, String>,
    version: Option<RecoveryBase>,
    page: usize,
    timestamp: Option<u64>,
    loading: bool,
}

// Bound each rendered text run, including files consisting of one very long line.
fn pages(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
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
            document.text().clone(),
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
            Rope::from(d.content.as_str()),
            Choice::Recovery(d.updated_at_ms, d.revision),
            Some(d.updated_at_ms),
            window,
            cx,
        );
    }
    fn compare_versions(
        &self,
        path: WorkspacePath,
        mine: Rope,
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
        let view = cx.new(|_| Comparison {
            owner,
            model,
            path: path.clone(),
            choice,
            mine: Vec::new(),
            disk: Ok(Vec::new()),
            version: None,
            page: 0,
            timestamp,
            loading: true,
        });
        view.update(cx, |_, cx| {
            cx.spawn(async move |view, cx| {
                let (mine, disk) = cx
                    .background_executor()
                    .spawn(async move {
                        let disk = source
                            .comparison_bytes(&path)
                            .map_err(|e| e.to_string())
                            .and_then(|(bytes, v)| {
                                String::from_utf8(bytes)
                                    .map(|s| (pages(s.strip_prefix('\u{feff}').unwrap_or(&s)), v))
                                    .map_err(|e| e.to_string())
                            });
                        (pages(&mine.to_string()), disk)
                    })
                    .await;
                let _ = view.update(cx, |this, cx| {
                    this.loading = false;
                    this.mine = mine;
                    this.version = disk.as_ref().ok().map(|(_, v)| *v);
                    this.disk = disk.map(|(pages, _)| pages);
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

    fn save_copy(&self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.model.read(cx).session().root().to_path_buf();
        if let Choice::Buffer(doc, _) = self.choice {
            let _ = self.owner.update(cx, |owner, cx| {
                if owner.model() == Some(&self.model) {
                    owner.save_as(doc, window, cx);
                }
            });
            return;
        }
        let picked = cx.prompt_for_new_path(&root, Some(self.path.file_name()));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(to))) = picked.await else {
                return;
            };
            let content = this
                .update(cx, |this, cx| {
                    this.owner
                        .read_with(cx, |owner, _| {
                            this.recovery_index(owner)
                                .map(|i| owner.recovery_drafts[i].clone())
                        })
                        .ok()
                        .flatten()
                })
                .ok()
                .flatten();
            let Some(draft) = content else { return };
            let result = cx
                .background_executor()
                .spawn(async move {
                    use std::io::Write;
                    let parent = to.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
                    let mut file = tempfile::NamedTempFile::new_in(parent)?;
                    if draft.has_bom {
                        file.write_all(&[0xef, 0xbb, 0xbf])?;
                    }
                    file.write_all(draft.content.as_bytes())?;
                    file.as_file().sync_all()?;
                    file.persist_noclobber(to).map_err(|e| e.error)?;
                    Ok::<_, std::io::Error>(())
                })
                .await;
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(()) => components::close_dialog(window, cx),
                Err(e) => {
                    components::toast(window, cx, components::ToastKind::Error, e.to_string())
                }
            });
        })
        .detach();
    }
}
impl Render for Comparison {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.loading {
            return div()
                .p_3()
                .child(i18n::tr("workbench.loading_versions"))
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
        let body = |s: &Vec<String>| {
            s.get(self.page).cloned().unwrap_or_else(|| {
                if s.is_empty() {
                    empty.to_string()
                } else {
                    String::new()
                }
            })
        };
        let disk = self.disk.as_ref().map(body).unwrap_or_else(Clone::clone);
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
            .child(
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
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new("compare-close")
                            .label(i18n::tr("workbench.keep"))
                            .on_click(|_, window, cx| components::close_dialog(window, cx)),
                    )
                    .child(
                        Button::new("compare-save-as")
                            .label(i18n::tr("shell.save_as"))
                            .on_click(cx.listener(|this, _, w, cx| this.save_copy(w, cx))),
                    )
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
