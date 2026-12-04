//! One configured target in the Publish panel: its restored settings, title,
//! last result and buttons.

use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, ParentElement, SharedString, Styled, Window,
    div, px,
};
use pica_publish::{LastResult, Registry, Restored, TargetId, TargetRecord};

use super::{PublishPanel, PublishPanelEvent};
use crate::components::{Button, ButtonKind, ConfirmDialog};
use crate::github::links::is_site_link;
use crate::shell::site_publish::age_text;
use crate::{Theme, i18n};

/// One configured target as the panel shows it.
#[derive(Clone, Debug)]
pub struct TargetRow {
    /// The target's id in the state.
    pub id: TargetId,
    /// The target kind.
    pub kind: String,
    /// How the last publish ended.
    pub last: Option<LastResult>,
    /// The settings restored through the target's schema, with their title,
    /// or why they cannot be used.
    pub restored: Result<Restored, String>,
}

impl TargetRow {
    pub(super) fn of(record: &TargetRecord, registry: &Registry) -> Self {
        let restored = registry
            .restore(&record.kind, &record.values)
            .map_err(|error| error.to_string());
        Self {
            id: record.id.clone(),
            kind: record.kind.clone(),
            last: record.last.clone(),
            restored,
        }
    }

    /// The title, described from the checked settings.
    #[must_use]
    pub fn title(&self) -> Option<&str> {
        self.restored
            .as_ref()
            .ok()
            .map(|restored| restored.title.as_str())
    }
}

impl PublishPanel {
    pub(super) fn confirm_remove(
        &self,
        row: &TargetRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::shell::site_publish::PLUGIN.enabled(cx) {
            return;
        }
        let name = row.title().map_or_else(|| row.kind.clone(), str::to_owned);
        let (id, panel) = (row.id.clone(), cx.weak_entity());
        let site = self.site.clone();
        let confirm_site = site.clone();
        ConfirmDialog::new(
            i18n::tr("publish_center.remove_title"),
            i18n::text(
                "publish_center.remove_message",
                &[("name".to_owned(), name)],
                "",
            ),
        )
        .confirm_label(i18n::tr("publish_center.remove"))
        .danger()
        .open(window, cx, move |_, cx| {
            if !confirm_site.active() || !crate::shell::site_publish::PLUGIN.enabled(cx) {
                return;
            }
            let id = id.clone();
            let _ = panel.update(cx, |panel, cx| panel.remove(id, cx));
        });
        site.track_dialog(window, cx, |_| {});
    }

    pub(super) fn row(&self, index: usize, row: &TargetRow, cx: &mut Context<Self>) -> AnyElement {
        let shell = Theme::current(cx).shell;
        let kind = self.registry.get(&row.kind).map_or_else(
            || SharedString::from(row.kind.clone()),
            |entry| i18n::tr(entry.name()),
        );
        let title = row.title().map_or_else(
            || i18n::tr("publish_center.invalid_target"),
            |title| SharedString::from(title.to_owned()),
        );
        let url = row
            .last
            .as_ref()
            .and_then(|last| last.url.clone())
            .filter(|url| is_site_link(url))
            .map(|url| {
                let open = url.clone();
                Button::new(("publish-panel-url", index))
                    .kind(ButtonKind::Ghost)
                    .label(url)
                    .on_click(move |_, _, cx| cx.open_url(&open))
            });
        let detail = match &row.restored {
            Ok(_) => format!("{kind} · {}", result_text(row.last.as_ref())),
            Err(reason) => format!("{kind} · {reason}"),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(shell.gap))
            .px(px(shell.panel_padding))
            .py(px(shell.space_sm))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(title),
            )
            .child(
                div()
                    .text_color(shell.text_muted)
                    .text_size(px(shell.ui_font_size_small))
                    .child(detail),
            )
            .children(url)
            .child(self.actions(index, row, cx))
            .into_any_element()
    }

    /// "Publish", "Preview" for a target that previews offline, and "Remove".
    /// A target whose settings cannot be restored can only be removed.
    fn actions(&self, index: usize, row: &TargetRow, cx: &mut Context<Self>) -> Div {
        let shell = Theme::current(cx).shell;
        let offline = self
            .registry
            .get(&row.kind)
            .is_some_and(|entry| entry.capabilities().offline_preview);
        let usable = row
            .restored
            .as_ref()
            .ok()
            .map(|restored| restored.values.clone());
        let kind = row.kind.clone();
        let publish = usable.clone().map(|values| {
            let kind = kind.clone();
            Button::new(("publish-panel-publish", index))
                .label(i18n::tr("publish_center.publish"))
                .kind(ButtonKind::Primary)
                .on_click(cx.listener(move |_, _, _, cx| {
                    let (kind, values) = (kind.clone(), values.clone());
                    cx.emit(PublishPanelEvent::Publish { kind, values });
                }))
        });
        let preview = usable.filter(|_| offline).map(|values| {
            Button::new(("publish-panel-preview", index))
                .label(i18n::tr("publish_center.preview"))
                .on_click(cx.listener(move |_, _, _, cx| {
                    let (kind, values) = (kind.clone(), values.clone());
                    cx.emit(PublishPanelEvent::Preview { kind, values });
                }))
        });
        let removed = row.clone();
        let remove = Button::new(("publish-panel-remove", index))
            .kind(ButtonKind::Ghost)
            .label(i18n::tr("publish_center.remove"))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.confirm_remove(&removed, window, cx);
            }));
        div()
            .flex()
            .gap(px(shell.gap))
            .children(publish)
            .children(preview)
            .child(remove)
    }
}

/// "Never published", or how long ago the last publish succeeded or failed.
pub(super) fn result_text(last: Option<&LastResult>) -> SharedString {
    let Some(last) = last else {
        return i18n::tr("publish_center.never");
    };
    let key = if last.ok {
        "publish_center.published_ago"
    } else {
        "publish_center.failed_ago"
    };
    let age = age_text(last.at).to_string();
    i18n::text(key, &[("age".to_owned(), age)], "")
}
