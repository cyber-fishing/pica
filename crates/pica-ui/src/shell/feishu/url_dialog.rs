//! The dialog that asks for a Feishu document link, for an import or for
//! linking an existing note. Only a validated `feishu.cn` Docx or Wiki link
//! (or a bare token) leaves it.

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, WeakEntity, Window, div, px,
};
use pica_lark::docx::DocSource;
use pica_workspace::WorkspacePath;

use crate::components::{self, Button, TextInput};
use crate::i18n;
use crate::shell::WorkbenchView;
use crate::theme::Theme;

/// What the link is for.
#[derive(Clone)]
pub(super) enum UrlPurpose {
    /// Import into this folder (`None` is the root).
    Import(Option<WorkspacePath>),
    /// Link this existing note.
    Link(WorkspacePath),
}

pub(super) struct UrlDialog {
    url: Entity<TextInput>,
    purpose: UrlPurpose,
    host: WeakEntity<WorkbenchView>,
    error: Option<SharedString>,
}

impl WorkbenchView {
    pub(super) fn ask_feishu_url(
        &mut self,
        purpose: UrlPurpose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if components::has_dialog(window, cx) {
            return;
        }
        let title = i18n::tr(match purpose {
            UrlPurpose::Import(_) => "feishu_sync.import_title",
            UrlPurpose::Link(_) => "feishu_sync.link_title",
        });
        let host = cx.weak_entity();
        let dialog = cx.new(|cx| {
            let url = cx.new(|cx| {
                TextInput::new(window, cx)
                    .placeholder(i18n::tr("feishu_sync.import_placeholder"), window, cx)
                    .aria_label(i18n::tr("feishu_sync.import_url_label"))
            });
            UrlDialog {
                url,
                purpose,
                host,
                error: None,
            }
        });
        let url = dialog.read(cx).url.clone();
        components::open_content_dialog(window, cx, title, dialog.into(), |_, _| {});
        url.update(cx, |input, cx| input.focus(window, cx));
    }
}

impl UrlDialog {
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.url.read(cx).value(cx).to_string();
        let Ok(source) = DocSource::parse(&value) else {
            self.error = Some(i18n::tr("feishu_sync.invalid_url"));
            cx.notify();
            return;
        };
        components::close_dialog(window, cx);
        let purpose = self.purpose.clone();
        let _ = self.host.update(cx, |view, cx| match purpose {
            UrlPurpose::Import(directory) => {
                view.start_feishu_import(source, directory, window, cx);
            }
            UrlPurpose::Link(path) => view.start_feishu_link(source, path, window, cx),
        });
    }
}

impl Render for UrlDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let muted = |text: SharedString| {
            div()
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.text_muted)
                .child(text)
        };
        let start = match self.purpose {
            UrlPurpose::Import(_) => "feishu_sync.import_start",
            UrlPurpose::Link(_) => "feishu_sync.link_start",
        };
        let error = self.error.clone().map(|error| {
            div()
                .debug_selector(|| "feishu-import-error".to_owned())
                .text_size(px(shell.ui_font_size))
                .text_color(shell.danger)
                .child(error)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(shell.space_md))
            .min_w_0()
            .child(muted(i18n::tr("feishu_sync.import_url_label")))
            .child(self.url.clone())
            .child(muted(i18n::tr("feishu_sync.import_hint")))
            .children(error)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(shell.space_sm))
                    .child(
                        Button::new("feishu-import-cancel")
                            .label(i18n::tr("feishu_sync.cancel"))
                            .on_click(|_, window, cx| components::close_dialog(window, cx)),
                    )
                    .child(
                        Button::new("feishu-import-start")
                            .label(i18n::tr(start))
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                    ),
            )
    }
}
