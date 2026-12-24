use std::rc::Rc;

use pica_lark::docx::{ImportProgress, ImportedDoc};
use pica_workspace::WorkspacePath;
use rune::{El, InputMode, ScrollSpec, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Dialog, Kit, Progress, Spinner};

use crate::diff_ui::{DiffLayoutMode, diff_mode_toggle, diff_stat_badges, virtual_diff_view};
use crate::i18n;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{mount_dialog, single_line_input, sunken_card};

use super::dialogs_review::{
    build_conflict_dialog, build_create_dialog, build_diff_dialog, build_review_dialog,
};
use super::helpers::{is_zh_locale, skipped_media_text};
use super::state::{FeishuHostState, PendingModalAction};
use super::types::{FeishuModal, UrlPurpose};
use super::{IMPORT_PREVIEW_LINES, MODAL_KEY};

// ---------------------------------------------------------------------------
// 6. Desktop UI Builders (Status Bar Badge, Settings Probe, Modal Views)
// ---------------------------------------------------------------------------

type Get<S> = Rc<dyn for<'a> Fn(&'a S) -> &'a FeishuHostState>;
type GetMut<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut FeishuHostState>;
type Dispatch<S> = Rc<dyn Fn(&mut S, &mut Tx)>;

pub(super) struct ModalCx<S> {
    pub(super) theme: WorkbenchTheme,
    pub(super) kit: Kit,
    pub(super) get: Get<S>,
    pub(super) get_mut: GetMut<S>,
    pub(super) dispatch: Dispatch<S>,
}

impl<S: 'static> ModalCx<S> {
    pub(super) fn close(&self) -> impl Fn(&mut S) + Clone + 'static {
        let get_mut = Rc::clone(&self.get_mut);
        move |s: &mut S| get_mut(s).close_modal()
    }

    pub(super) fn action(&self, action: PendingModalAction) -> impl Fn(&mut S, &mut Tx) + 'static {
        let get_mut = Rc::clone(&self.get_mut);
        let dispatch = Rc::clone(&self.dispatch);
        move |s: &mut S, tx: &mut Tx| {
            get_mut(s).queue_action(action);
            dispatch(s, tx);
        }
    }

    pub(super) fn btn_tx(
        &self,
        key: &'static str,
        label: String,
        variant: ButtonVariant,
        disabled: bool,
        on_press: impl Fn(&mut S, &mut Tx) + 'static,
    ) -> El {
        Button::new(label)
            .variant(variant)
            .disabled(disabled)
            .on_press(on_press)
            .build(&self.kit)
            .key(key)
    }

    pub(super) fn btn(
        &self,
        key: &'static str,
        label: String,
        variant: ButtonVariant,
        disabled: bool,
        on_press: impl Fn(&mut S) + 'static,
    ) -> El {
        Button::new(label)
            .variant(variant)
            .disabled(disabled)
            .on_press(on_press)
            .build(&self.kit)
            .key(key)
    }

    pub(super) fn cancel_btn(&self, key: &'static str) -> El {
        self.btn(
            key,
            i18n::tr("feishu_sync.cancel"),
            ButtonVariant::Neutral,
            false,
            self.close(),
        )
    }

    pub(super) fn diff_toolbar(&self, mode: DiffLayoutMode, counts: Option<(usize, usize)>) -> El {
        let get_mut = Rc::clone(&self.get_mut);
        let toggle = diff_mode_toggle(
            "feishu-diff-mode",
            mode,
            &self.kit,
            move |s: &mut S, m, _| {
                get_mut(s).set_diff_mode(m);
            },
        );
        let mut bar = row().w_full().items_center().gap(8.0);
        if let Some((add, del)) = counts {
            for badge in diff_stat_badges(add, del, self.theme) {
                bar = bar.child(badge);
            }
        }
        bar.child(spacer()).child(toggle)
    }

    pub(super) fn diff_frame(&self, feishu: &FeishuHostState) -> El {
        let get = Rc::clone(&self.get);
        let view = virtual_diff_view(
            "feishu-diff-view",
            "feishu-diff-rows",
            feishu.diff_state(),
            self.theme,
            &self.kit,
            move |s: &S| get(s).diff_state(),
            None,
        );
        col()
            .key("feishu-diff-frame")
            .w_full()
            .grow(1.0)
            .min_h(200.0)
            .radius(6.0)
            .border(1.0, self.theme.rule)
            .clip_rounded(6.0)
            .child(view)
    }

    pub(super) fn input(
        &self,
        edit: &TextEdit,
        key: &'static str,
        placeholder: String,
        lens: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
        action: PendingModalAction,
    ) -> El {
        let submit = self.action(action);
        single_line_input(
            key,
            edit,
            InputMode::Url,
            placeholder,
            true,
            self.theme,
            lens,
        )
        .on_submit(move |s: &mut S, tx: &mut Tx| submit(s, tx))
    }
}

/// Mounts the active [`FeishuModal`] into `layer` (for `rune_kit::root`).
pub(crate) fn modal_view<S: 'static>(
    state: &S,
    theme: WorkbenchTheme,
    get: impl for<'a> Fn(&'a S) -> &'a FeishuHostState + 'static,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut FeishuHostState + 'static,
    on_dispatch: impl Fn(&mut S, &mut Tx) + 'static,
    layer: &mut Vec<El>,
) {
    let mcx = ModalCx {
        theme,
        kit: theme.kit(),
        get: Rc::new(get),
        get_mut: Rc::new(get_mut),
        dispatch: Rc::new(on_dispatch),
    };
    let feishu = (mcx.get)(state);
    let Some(modal) = feishu.modal() else {
        return;
    };
    match modal {
        FeishuModal::UrlInput { purpose, error } => {
            build_url_dialog(&mcx, feishu, purpose, error.as_deref(), layer);
        }
        FeishuModal::Working {
            title_key,
            progress,
        } => {
            build_working_dialog(&mcx, title_key, progress.as_ref(), layer);
        }
        FeishuModal::ImportPreview {
            imported,
            directory,
            suggested_name,
        } => {
            build_import_preview_dialog(&mcx, imported, directory.as_ref(), suggested_name, layer);
        }
        FeishuModal::FirstLink { .. } => build_first_link_dialog(&mcx, feishu, layer),
        FeishuModal::Create {
            request,
            destination,
            upload,
            error,
            ..
        } => {
            build_create_dialog(
                &mcx,
                feishu,
                request,
                *destination,
                upload.as_deref(),
                error.as_deref(),
                layer,
            );
        }
        FeishuModal::Diff {
            path,
            remote_title,
            additions,
            deletions,
        } => {
            build_diff_dialog(
                &mcx,
                feishu,
                path,
                remote_title,
                (*additions, *deletions),
                layer,
            );
        }
        FeishuModal::Review(kind) => build_review_dialog(&mcx, feishu, kind, layer),
        FeishuModal::Conflict(resolver) => build_conflict_dialog(&mcx, resolver, layer),
    }
}

fn build_url_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    feishu: &FeishuHostState,
    purpose: &UrlPurpose,
    error: Option<&str>,
    layer: &mut Vec<El>,
) {
    let (title_key, start_key) = match purpose {
        UrlPurpose::Import { .. } => ("feishu_sync.import_title", "feishu_sync.import_start"),
        UrlPurpose::Link { .. } => ("feishu_sync.link_title", "feishu_sync.link_start"),
    };
    let get_mut = Rc::clone(&mcx.get_mut);
    let field = mcx
        .input(
            feishu.url_edit(),
            "feishu-url-input",
            i18n::tr("feishu_sync.import_placeholder"),
            move |s: &mut S| get_mut(s).url_edit_mut(),
            PendingModalAction::SubmitUrl,
        )
        .label(i18n::tr("feishu_sync.import_url_label"));
    let mut body = col()
        .w_full()
        .gap(10.0)
        .child(
            text(i18n::tr("feishu_sync.import_url_label"))
                .font(mcx.theme.detail)
                .color(mcx.theme.muted),
        )
        .child(field)
        .child(
            text(i18n::tr("feishu_sync.import_hint"))
                .font(mcx.theme.detail)
                .color(mcx.theme.muted)
                .wrap_anywhere(),
        );
    if let Some(msg) = error {
        body = body.child(
            text(msg)
                .key("feishu-url-error")
                .font(mcx.theme.detail)
                .color(mcx.theme.error)
                .wrap_anywhere(),
        );
    }
    let footer = row()
        .gap(8.0)
        .child(mcx.cancel_btn("feishu-cancel"))
        .child(mcx.btn_tx(
            "feishu-url-submit",
            i18n::tr(start_key),
            ButtonVariant::Submit,
            false,
            mcx.action(PendingModalAction::SubmitUrl),
        ));
    mount_dialog(
        MODAL_KEY,
        &i18n::tr(title_key),
        None,
        520.0,
        None,
        body,
        footer,
        mcx.close(),
        &mcx.kit,
        layer,
    );
}

fn build_working_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    title_key: &'static str,
    progress: Option<&ImportProgress>,
    layer: &mut Vec<El>,
) {
    let (fraction, detail) = match progress {
        Some(p) if p.total > 0 => (
            Some((p.done as f32 / p.total as f32).clamp(0.0, 1.0)),
            i18n::tr_fmt!("feishu_sync.media_progress", done => p.done, total => p.total),
        ),
        _ => (None, i18n::tr(title_key)),
    };
    let body = col()
        .w_full()
        .gap(12.0)
        .child(
            row()
                .gap(10.0)
                .items_center()
                .child(
                    Spinner::new()
                        .size(18.0)
                        .color(mcx.theme.accent)
                        .build(&mcx.kit),
                )
                .child(
                    text(i18n::tr(title_key))
                        .font(mcx.theme.ui)
                        .color(mcx.theme.ink),
                ),
        )
        .child(
            Progress::new(fraction)
                .label(detail)
                .show_value()
                .build(&mcx.kit),
        );
    let cancel_job = {
        let get_mut = Rc::clone(&mcx.get_mut);
        move |s: &mut S| get_mut(s).cancel_active_job()
    };
    Dialog::new(MODAL_KEY, i18n::tr(title_key))
        .open(true)
        .fit()
        .width(440.0)
        .body_padded(true)
        .close_button(false)
        .click_outside(false)
        .on_close(cancel_job.clone())
        .child(body)
        .footer(mcx.btn(
            "feishu-working-cancel",
            i18n::tr("feishu_sync.cancel"),
            ButtonVariant::Outline,
            false,
            cancel_job,
        ))
        .build(&mcx.kit, layer);
}

fn build_import_preview_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    imported: &ImportedDoc,
    directory: Option<&WorkspacePath>,
    suggested_name: &str,
    layer: &mut Vec<El>,
) {
    let target_display = directory.map_or_else(
        || suggested_name.to_owned(),
        |d| format!("{d}/{suggested_name}"),
    );
    let snippet = imported
        .text
        .lines()
        .take(IMPORT_PREVIEW_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    let (dl_label, reuse_label) = if is_zh_locale() {
        ("已下载媒体", "已复用")
    } else {
        ("Media downloaded", "Reused")
    };
    let mut body = col()
        .w_full()
        .gap(10.0)
        .child(text(target_display).font(mcx.theme.ui).color(mcx.theme.ink))
        .child(
            row()
                .gap(6.0)
                .flex_wrap()
                .child(
                    Badge::new(format!("{dl_label}: {}", imported.report.downloaded))
                        .variant(BadgeVariant::Success)
                        .build(&mcx.kit),
                )
                .child(
                    Badge::new(format!("{reuse_label}: {}", imported.report.reused))
                        .variant(BadgeVariant::Neutral)
                        .build(&mcx.kit),
                ),
        );
    if !imported.report.skipped.is_empty() {
        body = body.child(
            text(skipped_media_text(imported.report.skipped.len()))
                .font(mcx.theme.detail)
                .color(mcx.theme.warning)
                .wrap_anywhere(),
        );
    }
    body = body.child(rune_kit::ScrollBar::scroll_bar(
        sunken_card(mcx.theme)
            .max_h(220.0)
            .scroll(ScrollSpec::default())
            .child(
                text(snippet)
                    .font(mcx.theme.source)
                    .color(mcx.theme.ink)
                    .wrap_anywhere(),
            ),
        &mcx.kit,
    ));
    let footer = row()
        .gap(8.0)
        .child(mcx.cancel_btn("feishu-import-preview-cancel"))
        .child(mcx.btn_tx(
            "feishu-import-preview-confirm",
            i18n::tr("feishu_sync.import_start"),
            ButtonVariant::Submit,
            false,
            mcx.action(PendingModalAction::ConfirmImport),
        ));
    mount_dialog(
        MODAL_KEY,
        &i18n::tr("feishu_sync.import_title"),
        None,
        620.0,
        None,
        body,
        footer,
        mcx.close(),
        &mcx.kit,
        layer,
    );
}

fn build_first_link_dialog<S: 'static>(
    mcx: &ModalCx<S>,
    feishu: &FeishuHostState,
    layer: &mut Vec<El>,
) {
    let body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(10.0)
        .child(
            text(i18n::tr("feishu_sync.link_summary"))
                .font(mcx.theme.detail)
                .color(mcx.theme.muted)
                .wrap_anywhere(),
        )
        .child(mcx.diff_toolbar(feishu.diff_state().mode(), None))
        .child(mcx.diff_frame(feishu));
    let footer = row()
        .gap(8.0)
        .flex_wrap()
        .child(mcx.cancel_btn("feishu-link-cancel"))
        .child(mcx.btn_tx(
            "feishu-link-local",
            i18n::tr("feishu_sync.keep_local"),
            ButtonVariant::Outline,
            false,
            mcx.action(PendingModalAction::FirstLinkChoice { keep_remote: false }),
        ))
        .child(mcx.btn_tx(
            "feishu-link-remote",
            i18n::tr("feishu_sync.keep_remote"),
            ButtonVariant::Submit,
            false,
            mcx.action(PendingModalAction::FirstLinkChoice { keep_remote: true }),
        ));
    mount_dialog(
        MODAL_KEY,
        &i18n::tr("feishu_sync.link_title"),
        None,
        820.0,
        Some(540.0),
        body,
        footer,
        mcx.close(),
        &mcx.kit,
        layer,
    );
}
