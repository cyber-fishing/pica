use crate::state::WorkbenchRead;
use crate::test_support::{TestRuntime, TestWorkbench, cmd_key};
use crate::workspace_search::SEARCH_RESULTS_KEY;
use rune::Key;

fn search(count: usize, many_files: bool) -> TestRuntime {
    let mut wb = TestWorkbench::new()
        .unwatched()
        .with_file("source.md", "Source document")
        .open_markdown("source.md")
        .live();
    if many_files {
        for i in 0..count {
            wb = wb.with_file(&format!("notes/n{i:03}.md"), format!("tide {i:03}"));
        }
    } else {
        wb = wb.with_file("journal.md", "tide\n".repeat(count));
    }
    let mut rt = wb.boot_strict((1350., 760.), true);
    rt.press(cmd_key('k'));
    rt.press_key(Key::Text("workspace".to_owned()));
    rt.press_key(Key::Enter);
    rt.settle();
    rt.key(Key::Text("tide".to_owned()).into());
    assert!(rt.settle_until(7000, 2, |r| r.find("knowledge-compare").is_some()));
    if !many_files {
        rt.click_settle("search-more-journal.md");
        assert!(
            rt.element(crate::workspace_search::SEARCH_FIELD_KEY)
                .focused
        );
        rt.step();
    }
    rt
}

fn visible(rt: &TestRuntime, key: &str) {
    let [_, y, _, h] = rt.element_rect(SEARCH_RESULTS_KEY);
    let (_, row) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    assert!(row >= y && row <= y + h, "{key} at {row}, viewport {y}+{h}");
}

#[test]
fn many_sources_and_expanded_notes_support_wraparound_and_open_the_exact_hit() {
    let profile = std::env::var_os("PICA_SEARCH_PROFILE").is_some();
    let count = if profile { 500 } else { 84 };
    for many in [true, false] {
        let mut rt = search(count, many);
        let mounted = rt.keys_with_prefix("search-hit-").len();
        assert!(mounted < 55, "mounted={mounted}");
        let before = std::time::Instant::now();
        for _ in 0..if profile { 20 } else { 2 } {
            rt.press_key(Key::Up);
            rt.press_key(Key::Down);
        }
        let elapsed = before.elapsed();
        if profile {
            eprintln!("sources={many}, matches={count}, rows={mounted}, arrows={elapsed:?}");
        }
        let names = if many {
            (
                "search-hit-notes/n000.md-0".to_string(),
                format!("search-hit-notes/n{:03}.md-0", count - 1),
            )
        } else {
            (
                "search-hit-journal.md-0".to_string(),
                format!("search-hit-journal.md-{}", (count - 1) * 5),
            )
        };
        rt.settle();
        visible(&rt, &names.0);
        rt.press_key(Key::Up);
        rt.settle();
        visible(&rt, &names.1);
        rt.press_key(Key::Enter);
        rt.settle();
        assert_eq!(rt.state.selected_text().as_deref(), Some("tide"));
        if many {
            assert_eq!(rt.active_text(), format!("tide {:03}", count - 1));
        } else {
            assert_eq!(rt.caret_head(rt.active_doc()), (count - 1) * 5 + 4);
        }
    }
}
