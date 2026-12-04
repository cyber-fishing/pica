//! The Publish panel: the workspace's configured publish targets with the
//! result of the last publish and the buttons that open the wizard.
//!
//! The state file may be committed by someone else, so nothing it says is
//! shown or reused unchecked: each target's settings go through its schema
//! ([`Registry::restore`]) and its title is described from those settings,
//! never taken from the name stored in the file.

mod row;

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AnyElement, Context, EventEmitter, InteractiveElement as _, IntoElement, ParentElement, Render,
    StatefulInteractiveElement as _, Styled, Window, div,
};
use pica_publish::{ConfigValues, Registry, StateStore, TargetId};
use pica_workspace::WorkspaceConfig;

pub use row::TargetRow;

use crate::components::{Button, ButtonKind, EmptyState, Icon, SectionHeader, icon_button};
use crate::i18n;

/// What the panel asks the workbench to do.
#[derive(Clone, Debug)]
pub enum PublishPanelEvent {
    /// Open the wizard at its first step, to add a target.
    New,
    /// Open the wizard for a target of `kind` with its restored settings.
    Publish {
        /// The target kind.
        kind: String,
        /// The settings, already restored through the target's schema.
        values: ConfigValues,
    },
    /// Like [`PublishPanelEvent::Publish`], and run the offline preview.
    Preview {
        /// The target kind.
        kind: String,
        /// The settings, already restored through the target's schema.
        values: ConfigValues,
    },
    /// A target was removed from the publish state.
    Removed,
}

enum Load {
    Loading,
    Ready(Vec<TargetRow>),
    Failed(String),
}

/// The Publish sidebar panel.
pub struct PublishPanel {
    store: StateStore,
    registry: Arc<Registry>,
    load: Load,
    visible: bool,
    site: crate::shell::site_publish::SiteSession,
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
            site: crate::shell::site_publish::SiteSession::default(),
        }
    }

    pub(crate) fn set_site_session(&mut self, site: crate::shell::site_publish::SiteSession) {
        self.site = site;
    }

    /// Reads the state again, in the background.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let (store, registry) = (self.store.clone(), Arc::clone(&self.registry));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    store.load().map(|state| {
                        state
                            .targets()
                            .iter()
                            .map(|record| TargetRow::of(record, &registry))
                            .collect::<Vec<_>>()
                    })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.load = match result {
                    Ok(rows) => Load::Ready(rows),
                    Err(error) => Load::Failed(error.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Forgets the target `id` in the background, then reads the state again.
    /// The destination itself is not touched.
    pub fn remove(&mut self, id: TargetId, cx: &mut Context<Self>) {
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { store.remove(&id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.load = Load::Failed(error.to_string());
                    cx.notify();
                    return;
                }
                cx.emit(PublishPanelEvent::Removed);
                this.refresh(cx);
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
    pub fn targets(&self) -> Option<&[TargetRow]> {
        match &self.load {
            Load::Ready(rows) => Some(rows),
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
            Load::Ready(rows) if rows.is_empty() => Self::empty(cx),
            Load::Ready(rows) => {
                let rows: Vec<_> = rows
                    .iter()
                    .enumerate()
                    .map(|(index, row)| self.row(index, row, cx))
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
