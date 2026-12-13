//! Read search matches next to the current document without changing its editor pane.
use super::*;
use crate::dock::PaneTab;
use crate::workbench_host::comparison;

pub(super) fn view(
    v: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    wk: &WinKey,
    t: WorkbenchTheme,
) -> El {
    let w = v.window;
    let search = w.search_host.search();
    let pair = w.comparison_pair();
    let focused = w.active_document_id();
    let source = pair.map_or(w.sub.dock.active_pane, |p| p.source);
    let note = |slot| match w.sub.dock.panes.get(&slot)?.active_tab()? {
        PaneTab::Document(id) => Some(*id),
        _ => None,
    };
    let original = note(source).and_then(|id| v.document_path(id));
    let peer = pair.and_then(|pair| {
        let id = note(pair.peer)?;
        let (_, pane, _) = v.document_and_pane_in_slot(Some(pair.peer), id)?;
        Some((v.document_path(id)?, pane.selections().primary().range()))
    });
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
    if focused.is_some()
        && original.is_some()
        && (pair.is_some() || w.sub.dock.can_split())
        && let Some(target) = search.comparison_request(original, peer)
    {
        footer = footer.child(
            action(
                "knowledge-compare",
                if pair.is_some() {
                    "search.replace_comparison"
                } else {
                    "search.compare"
                },
            )
            .help(target.path.as_str().to_owned())
            .on_press(wk.on_tx(move |s, k, tx| {
                if let Err(err) = comparison::open(s, k, &target, true, tx) {
                    s.toast_error(k, err.to_string(), tx);
                }
            })),
        );
    }
    if pair.is_some() {
        footer = footer.child(
            action("knowledge-end", "search.end_comparison").on_press(wk.on_tx(comparison::end)),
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

#[cfg(test)]
mod navigation_tests;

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
            assert!(
                !rt.has_key("knowledge-compare"),
                "no alternative to the two visible sources"
            );
            rt.click_frame("knowledge-end");
            rt.settle();
            assert_eq!(rt.main_win().sub.dock.pane_count(), 1);
            assert_eq!(rt.active_doc(), origin);
        }
    }

    #[test]
    fn switching_comparisons_visits_other_notes_without_losing_the_original_or_leaking_previews() {
        let mut rt = TestWorkbench::new()
            .unwatched()
            .with_files(&[
                ("a.md", "tide one"),
                ("b.md", "tide two"),
                ("c.md", "tide three"),
                ("d.md", "tide four"),
            ])
            .open_markdown("a.md")
            .live()
            .boot_strict((1400., 800.), false);
        rt.place_caret(6);
        let source = rt.active_doc();
        rt.press(cmd_key('k'));
        rt.press_key(Key::Text("workspace".to_owned()));
        rt.press_key(Key::Enter);
        rt.settle();
        rt.key(Key::Text("tide".to_owned()).into());
        assert!(rt.settle_until(3000, 2, |r| r.find("knowledge-compare").is_some()));
        // Choose b once. Its highlighted row should not hijack every later
        // comparison after the user continues through c and d.
        rt.press_key(Key::Down);
        rt.press_key(Key::Down);
        for n in ["two", "three", "four", "two"] {
            rt.click_settle("knowledge-compare");
            assert_eq!(rt.active_text(), format!("tide {n}"));
            assert_eq!(rt.main_win().sub.dock.pane_count(), 2);
            assert_eq!(rt.state.workspace.open_documents().count(), 2);
            assert_eq!(rt.state.selected_text().as_deref(), Some("tide"));
        }
        rt.click_settle("search-hit-d.md-0");
        assert_eq!(rt.active_text(), "tide four");
        assert_eq!(rt.state.workspace.open_documents().count(), 2);
        rt.click_settle("knowledge-end");
        assert_eq!(rt.active_doc(), source);
        assert_eq!(rt.caret_head(source), 6);
        assert_eq!(rt.main_win().search_host.search().query(), "tide");
        assert!(rt.has_key("knowledge-compare"));
    }
}
