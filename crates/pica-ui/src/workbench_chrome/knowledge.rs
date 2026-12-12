//! Read search matches next to the current document without changing its editor pane.
use super::*;
use crate::dock::{PaneSlotId, PaneTab};
use crate::workbench_host::{activate_pane_tab, attach_document_in_slot, close_split_pane_guarded};
use crate::workspace_search::OpenRequest;

fn comparison_slot(w: &crate::state::WindowState) -> Option<PaneSlotId> {
    w.comparison_slot
        .filter(|slot| w.sub.dock.pane_count() > 1 && w.sub.dock.panes.contains_key(slot))
}

pub(super) fn view(
    v: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    wk: &WinKey,
    t: WorkbenchTheme,
) -> El {
    let w = v.window;
    let search = w.search_host.search();
    let active = v.active_document().and_then(|id| v.document_path(id));
    let slot = comparison_slot(w);
    let action = |key: &'static str, label: &str| {
        let name = tr(label);
        button_base(key, name.clone(), t)
            .px(8.)
            .h(28.)
            .radius(6.)
            .hover(t.hover)
            .center()
            .child(text(name).font(t.label_sm).color(t.muted))
    };
    let mut footer = row()
        .w_full()
        .min_w(0.)
        .px(8.)
        .py(8.)
        .items_center()
        .justify_between()
        .flex_wrap()
        .child(
            action("knowledge-originals", "search.originals").on_press(wk.on_win(|w| {
                w.search_open = false;
                w.sub.sidebar_collapsed = false;
                w.sub.sidebar_tab = SidebarTab::Files;
            })),
        );
    if active.is_some()
        && (slot.is_some() || w.sub.dock.can_split())
        && let Some(target) = search.comparison_request(active)
    {
        footer = footer.child(
            action(
                "knowledge-compare",
                if slot.is_some() {
                    "search.replace_comparison"
                } else {
                    "search.compare"
                },
            )
            .on_press(wk.on_tx(move |s, k, tx| compare(s, k, &target, tx))),
        );
    }
    if let Some(peer) = slot {
        footer = footer.child(
            action("knowledge-end", "search.end_comparison")
                .on_press(wk.on_tx(move |s, k, tx| close_split_pane_guarded(s, k, peer, tx))),
        );
    }
    col()
        .w_full()
        .h_full()
        .min_h(0.)
        .min_w(0.)
        .child(crate::view::search_section(v, cx, wk.as_str()))
        .child(footer)
}

fn compare(s: &mut WorkbenchState, k: &str, request: &OpenRequest, tx: &mut Tx) {
    let Some(w) = s.windows.get(k) else {
        return;
    };
    let prior = comparison_slot(w);
    let origin = w.sub.dock.active_pane;
    let edge = if w.sub.viewport_width - w.sub.sidebar_width < 900. {
        rune_kit::DockEdge::Bottom
    } else {
        rune_kit::DockEdge::Right
    };
    let id = match s.workspace.open_document(&request.path) {
        Ok(id) => id,
        Err(err) => {
            s.toast_error(k, err.to_string(), tx);
            return;
        }
    };
    let slot = prior.or_else(|| {
        s.with_window_mut(k, |w| w.sub.dock.split_pane(origin, edge))
            .flatten()
    });
    let Some(slot) = slot else {
        return;
    };
    if let Err(err) =
        attach_document_in_slot(s, k, slot, id, Some(pica_editor::ProjectionPolicy::Reading))
    {
        if prior.is_none() {
            s.with_window_mut(k, |w| {
                w.sub.dock.close_pane(slot);
                w.sub.dock.active_pane = origin;
            });
        }
        s.toast_error(k, err.to_string(), tx);
        return;
    }
    let tab = PaneTab::Document(id);
    s.with_window_mut(k, |w| {
        w.comparison_slot = Some(slot);
        if let Some(pane) = w.sub.dock.panes.get_mut(&slot) {
            // Let the dock retire only a clean preview. Edited or pinned tabs stay open.
            let evicted = pane.open_tab(tab.clone(), true, None);
            crate::workbench_host::cleanup_evicted_tab(w, slot, evicted);
        }
    });
    activate_pane_tab(s, k, slot, &tab, tx);
    if let Some(range) = &request.range {
        s.route(k, |ctx| ctx.select_buffer_range(range.clone(), false));
        crate::view::scroll_to_caret_center_always(s, k, tx);
    }
}

#[cfg(test)]
mod tests {
    use crate::state::WorkbenchRead;
    use crate::test_support::{TestWorkbench, cmd_key};
    use rune::Key;
    #[test]
    fn compare_search_hit_and_return_to_the_original_note() {
        for width in [960., 1440.] {
            let mut rt = TestWorkbench::new()
                .with_files(&[
                    ("lecture.md", "# Class\n\nExplore first"),
                    ("labs/b.md", "# Trial\n\nExplore again"),
                ])
                .open_markdown("lecture.md")
                .boot_strict((width, 740.), true);
            let origin = rt.active_doc();
            rt.press(cmd_key('k'));
            rt.press_key(Key::Text("workspace".to_owned()));
            rt.press_key(Key::Enter);
            rt.settle();
            rt.key(Key::Text("Explore".to_owned()).into());
            assert!(rt.settle_until(3000, 2, |r| r.find("knowledge-compare").is_some()));
            rt.click_frame("knowledge-compare");
            rt.settle();
            assert_eq!(rt.main_win().sub.dock.pane_count(), 2);
            assert_ne!(rt.active_doc(), origin);
            assert_eq!(rt.state.selected_text().as_deref(), Some("Explore"));
            rt.click_frame("knowledge-end");
            rt.settle();
            assert_eq!(rt.main_win().sub.dock.pane_count(), 1);
            assert_eq!(rt.active_doc(), origin);
        }
    }
}
