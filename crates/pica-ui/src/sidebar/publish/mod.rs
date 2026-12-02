//! The Publish panel: the workspace's configured publish targets with the
//! result of the last publish and the buttons that open the wizard.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AnyElement, Context, Div, EventEmitter, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement as _, Styled, Window, div, px,
};
use pica_publish::{LastResult, PublishState, Registry, StateStore, TargetRecord};
use pica_workspace::WorkspaceConfig;

use crate::components::{Button, ButtonKind, EmptyState, Icon, SectionHeader, icon_button};
use crate::github::links::is_site_link;
use crate::shell::site_publish::age_text;
use crate::{Theme, i18n};

/// What the panel asks the workbench to do.
#[derive(Clone, Debug)]
pub enum PublishPanelEvent {
    /// Open the wizard at its first step, to add a target.
    New,
    /// Open the wizard for this target.
    Publish(TargetRecord),
    /// Open the wizard for this target and run its offline preview.
    Preview(TargetRecord),
}

enum Load {
    Loading,
    Ready(PublishState),
    Failed(String),
}

/// The Publish sidebar panel.
pub struct PublishPanel {
    store: StateStore,
    registry: Arc<Registry>,
    load: Load,
    visible: bool,
}

impl EventEmitter<PublishPanelEvent> for PublishPanel {}

impl PublishPanel {
    /// A hidden panel over the workspace at `root`; it reads the state when it
    /// is first shown.
    #[must_use]
    pub fn new(root: PathBuf, config: WorkspaceConfig, registry: Arc<Registry>) -> Self {
        Self {
            store: StateStore::new(&root, config),
            registry,
            load: Load::Loading,
            visible: false,
        }
    }

    /// Reads the state again, in the background.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { store.load() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.load = match result {
                    Ok(state) => Load::Ready(state),
                    Err(error) => Load::Failed(error.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Called whenever the sidebar layout changes; the state is read again
    /// only when the panel has just been shown.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        let shown = visible && !self.visible;
        self.visible = visible;
        if shown {
            self.refresh(cx);
        }
    }

    /// The configured targets, once the state has been read.
    #[must_use]
    pub fn targets(&self) -> Option<&[TargetRecord]> {
        match &self.load {
            Load::Ready(state) => Some(state.targets()),
            Load::Loading | Load::Failed(_) => None,
        }
    }

    /// Why the state could not be read.
    #[must_use]
    pub fn failure(&self) -> Option<&str> {
        match &self.load {
            Load::Failed(detail) => Some(detail),
            Load::Loading | Load::Ready(_) => None,
        }
    }

    fn row(&self, index: usize, target: &TargetRecord, cx: &mut Context<Self>) -> AnyElement {
        let shell = Theme::current(cx).shell;
        let kind = self.registry.get(&target.kind).map_or_else(
            || SharedString::from(target.kind.clone()),
            |entry| i18n::tr(entry.name()),
        );
        let url = target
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
                    .child(target.name.clone()),
            )
            .child(
                div()
                    .text_color(shell.text_muted)
                    .text_size(px(shell.ui_font_size_small))
                    .child(format!("{kind} · {}", result_text(target.last.as_ref()))),
            )
            .children(url)
            .child(self.actions(index, target, cx))
            .into_any_element()
    }

    /// "Publish", and "Preview" for a target that previews offline.
    fn actions(&self, index: usize, target: &TargetRecord, cx: &mut Context<Self>) -> Div {
        let shell = Theme::current(cx).shell;
        let offline = self
            .registry
            .get(&target.kind)
            .is_some_and(|entry| entry.capabilities().offline_preview);
        let (publish, preview) = (target.clone(), target.clone());
        let actions = div().flex().gap(px(shell.gap)).child(
            Button::new(("publish-panel-publish", index))
                .label(i18n::tr("publish_center.publish"))
                .kind(ButtonKind::Primary)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(PublishPanelEvent::Publish(publish.clone()));
                })),
        );
        actions.children(offline.then(|| {
            Button::new(("publish-panel-preview", index))
                .label(i18n::tr("publish_center.preview"))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(PublishPanelEvent::Preview(preview.clone()));
                }))
        }))
    }

    fn empty(cx: &mut Context<Self>) -> AnyElement {
        let add = Button::new("publish-panel-new-empty")
            .label(i18n::tr("publish_center.new"))
            .kind(ButtonKind::Primary)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(PublishPanelEvent::New)));
        div()
            .flex_1()
            .child(
                EmptyState::new(Icon::Export, i18n::tr("publish_center.empty"))
                    .description(i18n::tr("publish_center.empty_description"))
                    .action(add),
            )
            .into_any_element()
    }
}

/// "Never published", or how long ago the last publish succeeded or failed.
fn result_text(last: Option<&LastResult>) -> SharedString {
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

impl Render for PublishPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let add = icon_button(
            "publish-panel-new",
            Icon::Plus,
            i18n::tr("publish_center.new"),
        )
        .on_click(cx.listener(|_, _, _, cx| cx.emit(PublishPanelEvent::New)));
        let body: AnyElement = match &self.load {
            Load::Loading => div().flex_1().into_any_element(),
            Load::Failed(detail) => div()
                .flex_1()
                .child(
                    EmptyState::new(Icon::Warning, i18n::tr("publish_center.failed_title"))
                        .description(detail.clone()),
                )
                .into_any_element(),
            Load::Ready(state) if state.targets().is_empty() => Self::empty(cx),
            Load::Ready(state) => {
                let rows: Vec<_> = state
                    .targets()
                    .iter()
                    .enumerate()
                    .map(|(index, target)| self.row(index, target, cx))
                    .collect();
                div()
                    .id("publish-panel-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows)
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(SectionHeader::new(i18n::tr("publish_center.panel")).action(add))
            .child(body)
    }
}

#[cfg(test)]
mod tests;
