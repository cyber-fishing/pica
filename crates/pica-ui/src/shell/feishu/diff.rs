//! "View difference": the note beside its Feishu document as a bounded,
//! read-only line diff. Fetching changes nothing on either side and writes no
//! media into the workspace.

use gpui::{
    AppContext as _, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use pica_lark::docx::fetch_rendering;
use pica_lark::{CancelToken, DiffLine, LineChange, LocalSnapshot, line_diff};

use super::bridge::with_context;
use super::job::{self, Latest};
use super::review_text::{column, line};
use super::sync::Target;
use crate::components::{self, Button, ToastKind};
use crate::i18n;
use crate::shell::WorkbenchView;
use crate::task_center::Completion;
use crate::theme::{ShellTheme, Theme};
use pica_workspace::WorkspacePath;

pub(super) const CONTEXT_LINES: usize = 2;
pub(super) const MAX_LINES: usize = 400;

impl WorkbenchView {
    /// Shows how `path` (the active note when `None`) differs from Feishu.
    pub(in crate::shell) fn show_feishu_diff(
        &mut self,
        path: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Target {
            env,
            record,
            path,
            document,
        }) = self.linked_target(path, window, cx)
        else {
            return;
        };
        let model = env.model.read(cx);
        let Some(local) = model.document(document).map(LocalSnapshot::capture) else {
            return;
        };
        let files = model.session().media_files(&path);
        let cancel = CancelToken::new();
        let Some(task) = job::begin(&env, "feishu_sync.task_diff", &cancel, cx) else {
            return;
        };
        let (latest, cli_path) = (Latest::default(), env.cli_path.clone());
        cx.spawn_in(window, async move |this, cx| {
            let worker_latest = latest.clone();
            let executor = cx.background_executor().clone();
            let work = executor.spawn(async move {
                let local = local.rope.to_string();
                let remote = with_context(&cli_path, files, &cancel, |context| {
                    fetch_rendering(&record, &local, context, &mut |p| worker_latest.publish(p))
                })?;
                let lines = line_diff(&local, &remote.text, CONTEXT_LINES, MAX_LINES);
                Ok::<_, pica_lark::LarkError>(lines)
            });
            let progress = task.clone();
            let lines = job::observe(executor, work, latest, |p| {
                let _ = cx.update(|_, cx| progress.report(job::task_progress(&p), cx));
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| match lines {
                Ok(lines) => {
                    let done = i18n::tr("feishu_sync.checked").to_string();
                    task.finish(Completion::Succeeded, done, Vec::new(), None, cx);
                    this.open_feishu_diff(lines, window, cx);
                }
                Err(error) => this.sync_failed(task, &error, window, cx),
            });
        })
        .detach();
    }

    fn open_feishu_diff(
        &mut self,
        lines: Vec<DiffLine>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if lines.is_empty() {
            let message = i18n::tr("feishu_sync.up_to_date");
            components::toast(window, cx, ToastKind::Info, message);
            return;
        }
        if components::has_dialog(window, cx) {
            return;
        }
        let dialog = cx.new(|_| DiffDialog { lines });
        let title = i18n::tr("feishu_sync.diff_title");
        components::open_content_dialog(window, cx, title, dialog.into(), |_, _| {});
    }
}

struct DiffDialog {
    lines: Vec<DiffLine>,
}

impl Render for DiffDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        column(shell.space_md)
            .child(line(shell, i18n::tr("feishu_sync.diff_legend")))
            .child(diff_view(shell, &self.lines))
            .child(
                div().flex().justify_end().child(
                    Button::new("feishu-diff-close")
                        .label(i18n::tr("feishu_sync.close"))
                        .on_click(|_, window, cx| components::close_dialog(window, cx)),
                ),
            )
    }
}

/// A scrollable, read-only rendering of a line diff: `-` the note, `+` Feishu.
pub(super) fn diff_view(shell: ShellTheme, lines: &[DiffLine]) -> Stateful<Div> {
    let rows = lines.iter().map(|entry| match entry {
        DiffLine::Line(change, text) => {
            let (mark, color) = match change {
                LineChange::Same => (' ', shell.text_muted),
                LineChange::Removed => ('-', shell.danger),
                LineChange::Added => ('+', shell.success),
            };
            let row = div()
                .text_size(px(shell.ui_font_size_small))
                .text_color(color)
                .child(SharedString::from(format!("{mark} {text}")));
            if *change == LineChange::Same {
                row
            } else {
                row.debug_selector(|| "feishu-diff-change".to_owned())
            }
        }
        DiffLine::Skipped(count) => div()
            .text_size(px(shell.ui_font_size_small))
            .text_color(shell.text_muted)
            .child(i18n::text(
                "feishu_sync.diff_skipped",
                &[("count".to_owned(), count.to_string())],
                "…",
            )),
    });
    div()
        .id("feishu-diff")
        .max_h(px(360.))
        .overflow_y_scroll()
        .p(px(shell.space_xs))
        .rounded(px(shell.radius_sm))
        .bg(shell.chrome_background)
        .child(column(0.).children(rows))
}
