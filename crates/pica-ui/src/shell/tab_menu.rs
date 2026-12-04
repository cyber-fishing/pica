//! The right-click menu of a tab.

use gpui::{App, WeakEntity, Window};

use super::{PaneTab, WorkbenchView};
use crate::action_registry::{self, ActionSurface, EXPORT_DOCUMENT_ID};
use crate::components::Menu;

/// Builds the tab's context menu each time it opens, so its enabled entries
/// reflect the strip as it is then.
pub(super) fn tab_context_menu(
    owner: WeakEntity<WorkbenchView>,
    pane: usize,
    tab: PaneTab,
) -> impl Fn(&mut Window, &mut App) -> Menu + 'static {
    move |_, cx| {
        let (others, right, has_path, reopen_enabled, preview) = owner
            .read_with(cx, |this, cx| {
                let strip = this
                    .open
                    .as_ref()
                    .and_then(|open| open.panes.get(pane))
                    .map(|pane| &pane.all_tabs);
                (
                    strip.is_some_and(|strip| !strip.others(tab).is_empty()),
                    strip.is_some_and(|strip| !strip.right_of(tab).is_empty()),
                    this.tab_path(tab, cx).is_some(),
                    this.has_closed_tabs(),
                    this.open
                        .as_ref()
                        .and_then(|open| open.panes.get(pane))
                        .is_some_and(|pane| pane.preview_tab == Some(tab)),
                )
            })
            .unwrap_or_default();
        let export = owner
            .read_with(cx, |this, cx| this.action_target_for_tab(Some(tab), cx))
            .ok()
            .and_then(|target| {
                action_registry::registry().resolve_active(
                    EXPORT_DOCUMENT_ID,
                    ActionSurface::ContextMenu,
                    &target,
                    cx,
                )
            })
            .filter(|action| action.visible());
        let mut menu = Menu::new().item(crate::i18n::tr("tabs.close"), {
            let owner = owner.clone();
            move |window, cx| {
                let _ = owner.update(cx, |this, cx| this.close_pane_tab(pane, tab, window, cx));
            }
        });
        if preview {
            let owner = owner.clone();
            menu = menu.item(crate::i18n::tr("tabs.keep_open"), move |_, cx| {
                let _ = owner.update(cx, |this, cx| this.keep_preview(pane, tab, cx));
            });
        }
        menu = bulk_item(
            menu,
            "tabs.close_others",
            others,
            &owner,
            pane,
            move |strip| strip.others(tab),
        );
        menu = bulk_item(
            menu,
            "tabs.close_right",
            right,
            &owner,
            pane,
            move |strip| strip.right_of(tab),
        );
        menu = bulk_item(menu, "tabs.close_all", true, &owner, pane, |strip| {
            strip.tabs().to_vec()
        });
        let reopen_owner = owner.clone();
        menu = menu.separator();
        menu = if reopen_enabled {
            menu.item(crate::i18n::tr("tabs.reopen_closed"), move |window, cx| {
                let _ = reopen_owner.update(cx, |this, cx| this.reopen_closed_tab(window, cx));
            })
        } else {
            menu.disabled_item(crate::i18n::tr("tabs.reopen_closed"))
        };
        if has_path {
            let copy_owner = owner.clone();
            let reveal_owner = owner.clone();
            menu = menu
                .separator()
                .item(crate::i18n::tr("tabs.copy_path"), move |_, cx| {
                    let _ = copy_owner.update(cx, |this, cx| this.copy_tab_path(tab, cx));
                })
                .item(
                    crate::i18n::tr("files.show_in_file_manager"),
                    move |_, cx| {
                        let _ = reveal_owner.update(cx, |this, cx| this.reveal_tab(tab, cx));
                    },
                );
        }
        if let Some(action) = export {
            menu = menu.separator();
            if action.enabled() {
                let export_owner = owner.clone();
                menu = menu.item_with_icon(action.icon(), action.title(), move |window, cx| {
                    let _ = export_owner.update(cx, |this, cx| {
                        this.export_pane_tab(pane, tab, ActionSurface::ContextMenu, window, cx);
                    });
                });
            } else {
                menu = menu.disabled_item(action.title());
            }
        }
        menu
    }
}

/// A "close several" entry: greyed out when `enabled` is false, otherwise it
/// closes what `targets` picks from the pane's strip when chosen.
fn bulk_item(
    menu: Menu,
    key: &'static str,
    enabled: bool,
    owner: &WeakEntity<WorkbenchView>,
    pane: usize,
    targets: impl Fn(&super::tabs::TabStrip<PaneTab>) -> Vec<PaneTab> + 'static,
) -> Menu {
    if !enabled {
        return menu.disabled_item(crate::i18n::tr(key));
    }
    let owner = owner.clone();
    menu.item(crate::i18n::tr(key), move |window, cx| {
        let _ = owner.update(cx, |this, cx| {
            let tabs = this
                .open
                .as_ref()
                .and_then(|open| open.panes.get(pane))
                .map(|pane| targets(&pane.all_tabs))
                .unwrap_or_default();
            this.close_pane_tabs(pane, tabs, window, cx);
        });
    })
}
