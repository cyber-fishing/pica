use std::path::PathBuf;
use std::sync::Arc;

use pica_publish::{
    ConfigValues, LastResult, Registry, Restored, StateStore, TargetId, TargetRecord,
};
use pica_workspace::WorkspaceConfig;
use rune::{El, ScrollSpec, Tx, Waker, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize};

use crate::async_slot::{EventChannel, TaskSlot, WakerSlot};
use crate::i18n;
use crate::theme::WorkbenchTheme;

use super::format::{PublishHostAction, result_text};
use super::{PUBLISH_REMOVE_DIALOG_KEY, PUBLISH_SIDEBAR_KEY, is_site_link};

// ---------------------------------------------------------------------------
// Publish Sidebar Panel (`PublishSidebarState`)
// ---------------------------------------------------------------------------

/// One validated target row in the Publish sidebar.
///
/// `title()` is derived strictly from [`Registry::restore`] (`PublishTarget::describe`),
/// never from `record.name` stored in `.pica-publish/state.json`.
#[derive(Clone, Debug)]
pub(crate) struct TargetRow {
    pub id: TargetId,
    pub kind: String,
    pub last: Option<LastResult>,
    pub restored: Result<Restored, String>,
}

impl TargetRow {
    /// Restores and validates `record` against `registry`.
    #[must_use]
    pub(crate) fn of(record: &TargetRecord, registry: &Registry) -> Self {
        let restored = registry
            .restore(&record.kind, &record.values)
            .map_err(|err| err.to_string());
        Self {
            id: record.id.clone(),
            kind: record.kind.clone(),
            last: record.last.clone(),
            restored,
        }
    }

    /// Validated destination title, or `None` if stored settings failed schema restoration.
    #[must_use]
    pub(crate) fn title(&self) -> Option<&str> {
        self.restored.as_ref().ok().map(|r| r.title.as_str())
    }

    /// Validated last-published URL (`http://` or `https://` passing safe-URL checks).
    #[must_use]
    pub(crate) fn validated_url(&self) -> Option<&str> {
        self.last
            .as_ref()
            .and_then(|last| last.url.as_deref())
            .filter(|url| is_site_link(url))
    }
}

enum SidebarLoad {
    Idle,
    Loading,
    Ready(Vec<TargetRow>),
    Failed(String),
}

/// Publish sidebar state with lazy `.pica-publish/state.json` loading and strict target validation.
pub(crate) struct PublishSidebarState {
    store: StateStore,
    registry: Arc<Registry>,
    load: SidebarLoad,
    visible: bool,
    confirm_remove: Option<TargetRow>,
    waker: WakerSlot,
    load_task: TaskSlot<Result<Vec<TargetRow>, String>>,
    remove_events: EventChannel<(TargetId, Result<(), String>)>,
    actions: Vec<PublishHostAction>,
}

impl PublishSidebarState {
    /// Creates a hidden Publish sidebar over `root`; state is loaded lazily on first show.
    #[must_use]
    pub(crate) fn new(root: PathBuf, config: WorkspaceConfig, registry: Arc<Registry>) -> Self {
        let waker = WakerSlot::new();
        Self {
            store: StateStore::new(&root, config),
            registry,
            load: SidebarLoad::Idle,
            visible: false,
            confirm_remove: None,
            load_task: TaskSlot::with_waker(waker.clone()),
            remove_events: EventChannel::with_waker(waker.clone()),
            waker,
            actions: Vec::new(),
        }
    }

    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.waker.install(waker);
    }

    /// Updates visibility; triggers lazy load/refresh whenever transitioning hidden -> visible.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        let became_visible = visible && !self.visible;
        self.visible = visible;
        if !visible {
            self.cancel_remove();
        }
        if became_visible {
            self.refresh();
        }
    }

    /// Reloads `.pica-publish/state.json` on a background thread and validates every target.
    pub(crate) fn refresh(&mut self) {
        if matches!(self.load, SidebarLoad::Idle) {
            self.load = SidebarLoad::Loading;
        }
        let store = self.store.clone();
        let registry = Arc::clone(&self.registry);
        self.load_task.spawn("publish-sidebar-load", move || {
            store
                .load()
                .map(|state| {
                    state
                        .targets()
                        .iter()
                        .map(|record| TargetRow::of(record, &registry))
                        .collect::<Vec<_>>()
                })
                .map_err(|err| err.to_string())
        });
    }

    /// Synchronous reload helper (useful in deterministic unit tests).
    #[cfg(test)]
    pub(crate) fn refresh_sync(&mut self) {
        self.load = match self.store.load() {
            Ok(state) => SidebarLoad::Ready(
                state
                    .targets()
                    .iter()
                    .map(|record| TargetRow::of(record, &self.registry))
                    .collect(),
            ),
            Err(err) => SidebarLoad::Failed(err.to_string()),
        };
    }

    /// Requests removal confirmation for `row`.
    pub(crate) fn request_remove(&mut self, row: TargetRow) {
        self.confirm_remove = Some(row);
    }

    pub(crate) fn confirming_remove(&self) -> bool {
        self.confirm_remove.is_some()
    }

    pub(crate) fn cancel_remove(&mut self) {
        self.confirm_remove = None;
    }

    /// Confirms removal of the pending target in the background (remote content untouched).
    pub(crate) fn confirm_remove(&mut self) {
        let Some(row) = self.confirm_remove.take() else {
            return;
        };
        self.remove(row.id);
    }

    /// Removes `id` from `.pica-publish/state.json` on a background thread.
    pub(crate) fn remove(&mut self, id: TargetId) {
        let store = self.store.clone();
        let _ = self
            .remove_events
            .spawn_send("publish-sidebar-remove", move || {
                let result = store.remove(&id).map_err(|err| err.to_string());
                (id, result)
            });
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn targets(&self) -> Option<&[TargetRow]> {
        match &self.load {
            SidebarLoad::Ready(rows) => Some(rows),
            SidebarLoad::Idle | SidebarLoad::Loading | SidebarLoad::Failed(_) => None,
        }
    }

    pub(crate) fn take_actions(&mut self) -> Vec<PublishHostAction> {
        std::mem::take(&mut self.actions)
    }

    /// Drains background load/remove replies; returns `true` when state changed.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(loaded) = self.load_task.poll() {
            changed = true;
            match loaded {
                Ok(rows) => self.load = SidebarLoad::Ready(rows),
                Err(err) => self.load = SidebarLoad::Failed(err),
            }
        }
        while let Some((id, result)) = self.remove_events.try_recv() {
            changed = true;
            match result {
                Ok(()) => {
                    self.actions.push(PublishHostAction::TargetRemoved { id });
                    self.refresh();
                }
                Err(err) => self.load = SidebarLoad::Failed(err),
            }
        }
        changed
    }

    fn emit_open_target(&mut self, kind: String, values: ConfigValues, preview_now: bool) {
        if self
            .registry
            .get(&kind)
            .is_some_and(|t| t.capabilities().guided_flow)
        {
            self.actions.push(PublishHostAction::LaunchGitHubDocsSite);
        } else {
            self.actions.push(PublishHostAction::OpenTargetWizard {
                kind,
                values,
                preview_now,
            });
        }
    }

    /// Renders the Publish sidebar panel and any remove-confirmation dialog into `overlays`.
    pub(crate) fn view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) -> El
    where
        F: for<'a> Fn(&'a mut S) -> &'a mut Self + Clone + 'static,
    {
        let kit = theme.kit();
        let a_new_header = access.clone();
        let header = row()
            .px(12.0)
            .py(8.0)
            .center_y()
            .gap(8.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
            .child(
                text(i18n::tr("publish_center.panel"))
                    .font(theme.ui)
                    .color(theme.ink),
            )
            .child(spacer())
            .children(
                matches!(&self.load, SidebarLoad::Ready(rows) if !rows.is_empty()).then(|| {
                    Button::new(i18n::tr("publish_center.new"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut S| {
                            a_new_header(s)
                                .actions
                                .push(PublishHostAction::OpenNewTargetWizard);
                        })
                        .build(&kit)
                        .key("publish-panel-new")
                }),
            );

        let body = match &self.load {
            SidebarLoad::Idle | SidebarLoad::Loading => col().grow(1.0).px(12.0).py(16.0).child(
                text(i18n::tr("site_publish.reading"))
                    .font(theme.detail)
                    .color(theme.muted),
            ),
            SidebarLoad::Failed(detail) => col().grow(1.0).px(12.0).py(12.0).child(
                Callout::danger()
                    .title(i18n::tr("publish_center.failed_title"))
                    .description(crate::text_bounds::soft_break_unbreakable(detail))
                    .build(&kit),
            ),
            SidebarLoad::Ready(rows) if rows.is_empty() => {
                let a_new_empty = access.clone();
                col()
                    .grow(1.0)
                    .px(16.0)
                    .py(24.0)
                    .gap(10.0)
                    .items_start()
                    .child(
                        text(i18n::tr("publish_center.empty"))
                            .font(theme.ui)
                            .color(theme.ink),
                    )
                    .child(
                        text(i18n::tr("publish_center.empty_description"))
                            .font(theme.detail)
                            .color(theme.muted)
                            .wrap_anywhere(),
                    )
                    .child(
                        Button::new(i18n::tr("publish_center.new"))
                            .variant(ButtonVariant::Submit)
                            .on_press(move |s: &mut S| {
                                a_new_empty(s)
                                    .actions
                                    .push(PublishHostAction::OpenNewTargetWizard);
                            })
                            .build(&kit)
                            .key("publish-panel-new-empty"),
                    )
            }
            SidebarLoad::Ready(rows) => {
                let mut list = col()
                    .key("publish-panel-list")
                    .grow(1.0)
                    .min_h(0.0)
                    .px(10.0)
                    .py(8.0)
                    .gap(8.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    });
                for (index, row_item) in rows.iter().enumerate() {
                    list =
                        list.child(self.target_card_view(index, row_item, theme, access.clone()));
                }
                list
            }
        };

        if let Some(target) = &self.confirm_remove {
            let name = target
                .title()
                .map_or_else(|| target.kind.clone(), str::to_owned);
            let (a_close, a_cancel, a_confirm) = (access.clone(), access.clone(), access);
            crate::ui_kit::mount_dialog(
                PUBLISH_REMOVE_DIALOG_KEY,
                &i18n::tr("publish_center.remove_title"),
                None,
                420.0,
                None,
                text(i18n::tr_fmt!("publish_center.remove_message", name => &name))
                    .font(theme.ui)
                    .color(theme.ink)
                    .wrap_anywhere(),
                crate::ui_kit::dialog_footer(
                    &kit,
                    i18n::tr("components.cancel"),
                    move |s: &mut S| a_cancel(s).cancel_remove(),
                    i18n::tr("publish_center.remove"),
                    ButtonVariant::Danger,
                    false,
                    move |s: &mut S, _| a_confirm(s).confirm_remove(),
                ),
                move |s: &mut S| a_close(s).cancel_remove(),
                &kit,
                overlays,
            );
        }

        col()
            .key(PUBLISH_SIDEBAR_KEY)
            .w_full()
            .h_full()
            .min_h(0.0)
            .child(header)
            .child(body)
    }

    fn target_card_view<S: 'static, F>(
        &self,
        index: usize,
        row_item: &TargetRow,
        theme: WorkbenchTheme,
        access: F,
    ) -> El
    where
        F: for<'a> Fn(&'a mut S) -> &'a mut Self + Clone + 'static,
    {
        let kit = theme.kit();
        let kind_label = self
            .registry
            .get(&row_item.kind)
            .map_or_else(|| row_item.kind.clone(), |entry| i18n::tr(entry.name()));
        let title = row_item
            .title()
            .map_or_else(|| i18n::tr("publish_center.invalid_target"), str::to_owned);
        let detail = match &row_item.restored {
            Ok(_) => format!("{kind_label} · {}", result_text(row_item.last.as_ref())),
            Err(reason) => format!("{kind_label} · {reason}"),
        };
        let status_variant = match (&row_item.restored, &row_item.last) {
            (Err(_), _) => BadgeVariant::Danger,
            (Ok(_), Some(last)) if last.ok => BadgeVariant::Success,
            (Ok(_), Some(_)) => BadgeVariant::Warning,
            (Ok(_), None) => BadgeVariant::Neutral,
        };

        let mut card = col()
            .key(format!("publish-target-row-{index}"))
            .px(10.0)
            .py(8.0)
            .gap(6.0)
            .radius(8.0)
            .fill(theme.raised)
            .border(1.0, theme.rule)
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        text(title)
                            .font(theme.ui)
                            .color(theme.ink)
                            .truncate()
                            .shrink(),
                    )
                    .child(spacer())
                    .child(Badge::new(kind_label).variant(status_variant).build(&kit)),
            )
            .child(
                text(detail)
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            );

        if let Some(url) = row_item.validated_url() {
            let open_url = url.to_owned();
            card = card.child(
                Button::new(url.to_owned())
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |_: &mut S, tx: &mut Tx| {
                        let _ = tx.open_url(&open_url);
                    })
                    .build(&kit)
                    .key(format!("publish-panel-url-{index}")),
            );
        }

        let offline = self
            .registry
            .get(&row_item.kind)
            .is_some_and(|t| t.capabilities().offline_preview);
        let usable = row_item.restored.as_ref().ok().map(|r| r.values.clone());
        let mut actions_row = row().gap(6.0).flex_wrap();
        if let Some(values) = usable.clone() {
            let kind = row_item.kind.clone();
            let a_pub = access.clone();
            actions_row = actions_row.child(
                Button::new(i18n::tr("publish_center.publish"))
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S| {
                        a_pub(s).emit_open_target(kind.clone(), values.clone(), false);
                    })
                    .build(&kit)
                    .key(format!("publish-panel-publish-{index}")),
            );
        }
        if let Some(values) = usable.filter(|_| offline) {
            let kind = row_item.kind.clone();
            let a_prev = access.clone();
            actions_row = actions_row.child(
                Button::new(i18n::tr("publish_center.preview"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S| {
                        a_prev(s).emit_open_target(kind.clone(), values.clone(), true);
                    })
                    .build(&kit)
                    .key(format!("publish-panel-preview-{index}")),
            );
        }
        let remove_row = row_item.clone();
        actions_row = actions_row.child(
            Button::new(i18n::tr("publish_center.remove"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S| access(s).request_remove(remove_row.clone()))
                .build(&kit)
                .key(format!("publish-panel-remove-{index}")),
        );
        card.child(actions_row)
    }
}
