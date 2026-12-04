//! Workbench-level persistence and topology tests for resizable chrome.

#![allow(
    clippy::expect_used,
    reason = "clippy's allow-*-in-tests does not cover integration test crates"
)]

use gpui::{
    AppContext as _, Entity, InputEvent as _, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use pica_buffer::{BufferOffset, SelectionSet, TextEdit, Timestamp, Transaction};
use pica_editor::{Pixels as EditorPixels, ProjectionPolicy, ScrollAnchor};
use pica_settings::{SIDEBAR_WIDTH_DEFAULT, SettingsStore};
use pica_ui::components::ActivityBar;
use pica_ui::sidebar::SidebarPanel;
use pica_ui::{SettingsManager, Theme, WorkbenchView};
use pica_workspace::DocumentId;

struct Fixture {
    _workspace: tempfile::TempDir,
    _config: tempfile::TempDir,
    settings_path: std::path::PathBuf,
    view: Entity<WorkbenchView>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let workspace = tempfile::tempdir().expect("workspace");
    let config = tempfile::tempdir().expect("config");
    let settings_path = config.path().join("settings.toml");
    let body = (0..160)
        .map(|index| format!("## Section {index}\n\n世界 🌍 resizable text {index}.\n\n"))
        .collect::<String>();
    std::fs::write(workspace.path().join("a.md"), format!("# Alpha\n\n{body}")).expect("write a");
    std::fs::write(workspace.path().join("c.md"), "charlie\n").expect("write c");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
        // Prompts are answered by their English labels: "follow the system"
        // must not depend on this machine's language.
        pica_ui::i18n::assume_system_languages(&["en"], cx);
        let manager = SettingsManager::install(SettingsStore::load(&settings_path), cx);
        // These tests ask about unsaved tabs; autosave has its own tests.
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("workspace_tools", true);
            settings.plugins.set_enabled("agent_review", true);
            settings.plugins.set_enabled("markdown_checks", true);
            settings.files.auto_save = pica_settings::AutoSaveMode::Off;
            manager.save(settings, cx).expect("valid settings");
        });
    });
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<WorkbenchView>>>> =
        std::rc::Rc::default();
    let out = slot.clone();
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench");
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    let root = workspace.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
        view.open_file_named("a.md", window, cx).expect("open a");
    });
    settle(visual);
    (
        Fixture {
            _workspace: workspace,
            _config: config,
            settings_path,
            view,
        },
        visual,
    )
}

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
}

fn drag(cx: &mut VisualTestContext, from: gpui::Point<gpui::Pixels>, to_x: gpui::Pixels) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    let engaged_x = if to_x >= from.x {
        from.x + px(10.0)
    } else {
        from.x - px(10.0)
    };
    for x in [engaged_x, to_x] {
        cx.simulate_mouse_move(
            point(x, from.y),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
    }
    cx.simulate_mouse_up(point(to_x, from.y), MouseButton::Left, Modifiers::default());
    settle(cx);
}

fn click(cx: &mut VisualTestContext, position: gpui::Point<gpui::Pixels>, click_count: usize) {
    cx.update(|window, cx| {
        window.dispatch_event(
            MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
    });
    settle(cx);
}

fn open_doc(fx: &Fixture, cx: &mut VisualTestContext, name: &str) -> DocumentId {
    let name = name.to_owned();
    fx.view.update_in(cx, |view, window, cx| {
        view.open_file_named(&name, window, cx)
            .expect("open document")
    })
}

fn insert(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId, text: &str) {
    let (model, pane) = fx.view.read_with(cx, |view, cx| {
        let editor = view.editor(doc).expect("editor").read(cx);
        (view.model().expect("model").clone(), editor.pane_id())
    });
    model.update(cx, |model, cx| {
        model.update_document(doc, cx, |document| {
            let at = BufferOffset::ZERO;
            let transaction = Transaction::new(vec![TextEdit::replace(at..at, text)]);
            document
                .commit(Some(pane), &transaction, None, Timestamp::from_millis(1))
                .expect("commit");
        });
    });
    settle(cx);
}

#[gpui::test]
fn sidebar_drag_persists_and_collapse_restores_without_touching_editor_state(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx);
    let (doc, editor, manager) = fx.view.read_with(cx, |view, _| {
        (
            view.active_document().expect("document"),
            view.active_editor().expect("editor").clone(),
            view.settings_manager().clone(),
        )
    });
    editor.update(cx, |editor, cx| {
        editor.set_selections(SelectionSet::caret(BufferOffset::new(8)), cx);
    });
    let pane = editor.read_with(cx, |editor, _| editor.pane_id());
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().expect("model").clone());
    model.update(cx, |model, _| {
        model.update_pane(doc, pane, |state| {
            state.set_scroll_anchor(ScrollAnchor {
                offset: BufferOffset::ZERO,
                viewport_offset_y: EditorPixels::new(-100.0),
            });
        });
    });
    let committed_typography = manager.read_with(cx, |manager, _| manager.settings().typography);
    let mut preview = manager.read_with(cx, |manager, _| manager.settings().clone());
    preview.typography.font_size += 2.0;
    let preview_typography = preview.typography;
    let owner = fx.view.entity_id();
    manager.update(cx, |manager, cx| {
        manager.preview(owner, preview, cx).expect("valid preview");
    });
    settle(cx);
    let identity = editor.entity_id();
    let selections = editor.read_with(cx, |editor, cx| editor.selections(cx));
    let anchor = editor.read_with(cx, |editor, cx| editor.scroll_anchor(cx));
    let epoch = cx.update(|_, cx| Theme::current(cx).epoch);

    let sidebar = cx.debug_bounds("workspace-sidebar").expect("sidebar");
    drag(
        cx,
        point(sidebar.right(), px(100.0)),
        sidebar.right() + px(80.0),
    );
    assert!((fx.view.read_with(cx, |view, _| view.layout().sidebar_width) - 340.0).abs() < 0.1);
    assert_eq!(editor.entity_id(), identity);
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.selections(cx)),
        selections
    );
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.scroll_anchor(cx)),
        anchor
    );
    assert_eq!(cx.update(|_, cx| Theme::current(cx).epoch), epoch);
    manager.read_with(cx, |manager, _| {
        assert_eq!(manager.applied().typography, preview_typography);
        assert_eq!(manager.settings().typography, committed_typography);
    });
    assert_eq!(
        SettingsStore::load(&fx.settings_path)
            .settings()
            .layout
            .sidebar_width,
        340.0
    );

    fx.view.update_in(cx, |view, window, cx| {
        view.toggle_sidebar(window, cx);
    });
    settle(cx);
    assert!(
        fx.view
            .read_with(cx, |view, _| view.layout().sidebar_collapsed)
    );
    assert_eq!(
        fx.view
            .read_with(cx, |view, cx| view.sidebar_panel_width(cx)),
        0.0
    );
    assert!(
        cx.update(|window, _| window.find(ActivityBar::item_id(0)).bounds())
            .size
            .width
            > px(0.0)
    );
    assert!(
        SettingsStore::load(&fx.settings_path)
            .settings()
            .layout
            .sidebar_collapsed
    );

    fx.view.update_in(cx, |view, window, cx| {
        view.toggle_sidebar(window, cx);
    });
    settle(cx);
    assert!(
        !fx.view
            .read_with(cx, |view, _| view.layout().sidebar_collapsed)
    );
    assert!(
        (fx.view
            .read_with(cx, |view, cx| view.sidebar_panel_width(cx))
            - 340.0)
            .abs()
            < 0.1
    );
    assert_eq!(editor.entity_id(), identity);

    let sidebar = cx.debug_bounds("workspace-sidebar").expect("sidebar");
    for count in [1, 2] {
        click(cx, point(sidebar.right(), px(100.0)), count);
    }
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.layout().sidebar_width),
        SIDEBAR_WIDTH_DEFAULT
    );
    assert_eq!(
        SettingsStore::load(&fx.settings_path)
            .settings()
            .layout
            .sidebar_width,
        SIDEBAR_WIDTH_DEFAULT
    );
}

#[gpui::test]
fn activity_status_and_tab_overflow_controls_are_live(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    for (index, panel) in [
        (2, SidebarPanel::Search),
        (1, SidebarPanel::Outline),
        (0, SidebarPanel::Files),
    ] {
        cx.update(|window, cx| window.click(ActivityBar::item_id(index), cx));
        settle(cx);
        assert_eq!(fx.view.read_with(cx, |view, _| view.panel()), Some(panel));
    }

    cx.update(|window, cx| window.click(ActivityBar::item_id(0), cx));
    settle(cx);
    assert!(
        fx.view
            .read_with(cx, |view, _| view.layout().sidebar_collapsed)
    );
    for width in [1000.0, 520.0] {
        cx.simulate_resize(size(px(width), px(700.0)));
        settle(cx);
        cx.update(|window, _| {
            let problems = window.find("status-problems");
            let review = window.find("status-review");
            let tasks = window.find("task-center-button");
            assert_eq!(
                problems.label(),
                Some("Workspace Problems"),
                "zero-count entry"
            );
            assert_eq!(review.label(), Some("Agent Review"), "zero-count entry");
            let problems = problems.bounds();
            let review = review.bounds();
            let tasks = tasks.bounds();
            assert!(problems.origin.x + problems.size.width <= review.origin.x);
            assert!(review.origin.x + review.size.width <= tasks.origin.x);
            assert!(tasks.origin.x + tasks.size.width <= px(width));
            assert!(problems.origin.y > px(660.0));
            assert!(problems.size.width >= px(24.0));
            assert!(review.size.width >= px(24.0));
        });
    }

    for id in ["status-problems", "status-review"] {
        cx.update(|window, cx| window.click(id, cx));
        settle(cx);
        cx.update(|window, cx| window.click(id, cx));
        settle(cx);
        assert!(fx.view.read_with(cx, |view, _| {
            if id == "status-problems" {
                view.problems_open()
            } else {
                view.review_open()
            }
        }));
        assert!(
            fx.view
                .read_with(cx, |view, _| view.layout().sidebar_collapsed),
            "a status entry opens a main page without expanding a sidebar"
        );
        fx.view
            .update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
        settle(cx);
        assert!(
            fx.view
                .read_with(cx, |view, _| !view.problems_open() && !view.review_open())
        );
    }

    let source = fx.view.read_with(cx, |view, cx| {
        view.active_editor()
            .expect("editor")
            .read(cx)
            .projection(cx)
    });
    cx.update(|window, cx| window.click("projection", cx));
    settle(cx);
    let next = fx.view.read_with(cx, |view, cx| {
        view.active_editor()
            .expect("editor")
            .read(cx)
            .projection(cx)
    });
    assert_ne!(next, source);
    assert!(matches!(
        next,
        ProjectionPolicy::RawSource | ProjectionPolicy::LiveWysiwyg
    ));
    cx.update(|window, cx| window.click("status-sidebar", cx));
    settle(cx);
    assert!(
        !fx.view
            .read_with(cx, |view, _| view.layout().sidebar_collapsed)
    );
    cx.update(|window, cx| window.click("status-sidebar", cx));
    settle(cx);

    let button = cx.update(|window, _| {
        window
            .find_by_label(&pica_ui::i18n::tr("menu.go_to_file"))
            .bounds()
            .center()
    });
    cx.simulate_click(button, gpui::Modifiers::default());
    settle(cx);
    assert!(fx.view.read_with(cx, |view, _| view.quick_open().is_some()));
    cx.update(|window, cx| window.press("escape", cx));
    settle(cx);
    assert!(fx.view.read_with(cx, |view, _| view.quick_open().is_none()));

    let button = cx.update(|window, _| {
        window
            .find_by_label(&pica_ui::i18n::tr("shell.settings_tooltip"))
            .bounds()
            .center()
    });
    cx.simulate_click(button, gpui::Modifiers::default());
    settle(cx);
    assert!(fx.view.read_with(cx, |view, _| view.settings_open()));
    fx.view
        .update_in(cx, |view, window, cx| view.close_settings(window, cx));
    settle(cx);

    cx.simulate_resize(size(px(1000.0), px(700.0)));
    settle(cx);
    let c = open_doc(&fx, cx, "c.md");
    let a = open_doc(&fx, cx, "a.md");
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(a)
    );
    cx.update(|window, cx| window.click(("tab-overflow", 0usize), cx));
    settle(cx);
    let labels = cx.update(|window, _| {
        window
            .find_all_by_role(gpui::Role::MenuItem)
            .iter()
            .filter_map(|item| item.label().map(str::to_owned))
            .collect::<Vec<_>>()
    });
    assert!(labels.iter().any(|label| label == "a.md"));
    assert!(labels.iter().any(|label| label == "c.md"));
    let c_item = cx.update(|window, _| {
        window
            .find_all_by_role(gpui::Role::MenuItem)
            .into_iter()
            .find(|item| item.label() == Some("c.md"))
            .expect("c.md menu item")
            .bounds()
            .center()
    });
    cx.simulate_click(c_item, Modifiers::default());
    settle(cx);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(c)
    );

    insert(&fx, cx, c, "dirty ");
    cx.update(|window, cx| {
        window.click(
            (gpui::ElementId::from(("tab-close", 0usize)), "1".to_owned()),
            cx,
        )
    });
    cx.simulate_prompt_answer("Cancel");
    settle(cx);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(c)
    );
}

#[gpui::test]
fn split_drag_reset_and_cancelled_close_keep_topology_and_retained_views(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let a = fx
        .view
        .read_with(cx, |view, _| view.active_document().expect("a"));
    let original = fx.view.read_with(cx, |view, _| {
        view.editor_in_pane(0, a).expect("original").entity_id()
    });
    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    settle(cx);
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 2);
    let sizes = fx.view.read_with(cx, |view, cx| view.editor_pane_sizes(cx));
    assert_eq!(sizes.len(), 2);
    assert!((sizes[0] - sizes[1]).abs() < 0.1);
    let split_editor = fx.view.read_with(cx, |view, _| {
        view.editor_in_pane(1, a).expect("split editor").entity_id()
    });

    let first = cx.debug_bounds("pane-editor-0").expect("first pane");
    drag(
        cx,
        point(first.right(), first.center().y),
        first.right() + px(80.0),
    );
    let dragged = fx.view.read_with(cx, |view, cx| view.editor_pane_sizes(cx));
    assert!(dragged[0] > sizes[0] + 70.0);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view
            .editor_in_pane(0, a)
            .expect("original")
            .entity_id()),
        original
    );
    assert_eq!(
        fx.view.read_with(cx, |view, _| view
            .editor_in_pane(1, a)
            .expect("split")
            .entity_id()),
        split_editor
    );

    let first = cx.debug_bounds("pane-editor-0").expect("first pane");
    for count in [1, 2] {
        click(cx, point(first.right(), first.center().y), count);
    }
    let reset = fx.view.read_with(cx, |view, cx| view.editor_pane_sizes(cx));
    assert!((reset[0] - reset[1]).abs() < 0.1);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view
            .editor_in_pane(0, a)
            .expect("original")
            .entity_id()),
        original
    );
    assert_eq!(
        fx.view.read_with(cx, |view, _| view
            .editor_in_pane(1, a)
            .expect("split")
            .entity_id()),
        split_editor
    );

    let c = open_doc(&fx, cx, "c.md");
    insert(&fx, cx, c, "dirty ");
    let before_cancel = fx.view.read_with(cx, |view, cx| view.editor_pane_sizes(cx));
    fx.view.update_in(cx, |view, window, cx| {
        view.close_active_pane(window, cx);
    });
    cx.simulate_prompt_answer("Cancel");
    settle(cx);
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 2);
    assert_eq!(
        fx.view.read_with(cx, |view, cx| view.editor_pane_sizes(cx)),
        before_cancel
    );

    fx.view.update_in(cx, |view, window, cx| {
        view.close_active_pane(window, cx);
    });
    cx.simulate_prompt_answer("Discard");
    settle(cx);
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 1);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view
            .editor_in_pane(0, a)
            .expect("original")
            .entity_id()),
        original
    );
    let one = fx.view.read_with(cx, |view, cx| view.editor_pane_sizes(cx));
    assert_eq!(one.len(), 1);

    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    settle(cx);
    let reopened = fx.view.read_with(cx, |view, cx| view.editor_pane_sizes(cx));
    assert_eq!(reopened.len(), 2);
    assert!((reopened[0] - reopened[1]).abs() < 0.1);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view
            .editor_in_pane(0, a)
            .expect("original")
            .entity_id()),
        original
    );
}

#[gpui::test]
fn settings_is_a_regular_tab_beside_the_documents(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let a = fx
        .view
        .read_with(cx, |view, _| view.active_document().expect("a"));
    let c = open_doc(&fx, cx, "c.md");

    fx.view
        .update_in(cx, |view, window, cx| view.open_settings(window, cx));
    settle(cx);
    assert!(fx.view.read_with(cx, |view, _| view.settings_open()));
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        None
    );

    // The settings tab cycles with the document tabs.
    fx.view
        .update_in(cx, |view, window, cx| view.previous_tab(window, cx));
    settle(cx);
    assert!(!fx.view.read_with(cx, |view, _| view.settings_open()));
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(c)
    );
    fx.view
        .update_in(cx, |view, window, cx| view.next_tab(window, cx));
    settle(cx);
    assert!(fx.view.read_with(cx, |view, _| view.settings_open()));

    // Closing the active tab closes settings and reveals its neighbour.
    fx.view
        .update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
    settle(cx);
    assert!(!fx.view.read_with(cx, |view, _| view.settings_open()));
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(c)
    );
    fx.view.read_with(cx, |view, _| {
        assert_eq!(view.pane_tabs(0), Some(&[a, c][..]));
    });

    // Activating a document hides but keeps the settings tab; reopening
    // through the shortcut path reactivates the same tab.
    fx.view
        .update_in(cx, |view, window, cx| view.open_settings(window, cx));
    settle(cx);
    fx.view.update_in(cx, |view, window, cx| {
        view.activate_in_pane(0, a, window, cx)
    });
    settle(cx);
    assert!(!fx.view.read_with(cx, |view, _| view.settings_open()));
    fx.view
        .update_in(cx, |view, window, cx| view.open_settings(window, cx));
    settle(cx);
    assert!(fx.view.read_with(cx, |view, _| view.settings_open()));
    fx.view.read_with(cx, |view, _| {
        assert_eq!(view.pane_tabs(0), Some(&[a, c][..]));
    });

    // The tab's own close control works too: the settings tab is the last
    // one ([a.md, c.md, Settings]), so closing it activates c.md.
    cx.update(|window, cx| {
        window.click(
            (gpui::ElementId::from(("tab-close", 0usize)), "2".to_owned()),
            cx,
        )
    });
    settle(cx);
    assert!(!fx.view.read_with(cx, |view, _| view.settings_open()));
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(c)
    );
}

#[gpui::test]
fn the_format_button_edits_its_split_document_and_undo_restores_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let left = open_doc(&fx, cx, "a.md");
    insert(&fx, cx, left, "# 中文  \n\n\n-   项目 🙂 \n\n");
    assert!(cx.update(|window, _| window.try_find(("format-document", 0usize)).is_none()));
    let has_format_shortcut = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            cx.key_bindings()
                .borrow()
                .bindings_for_action(&pica_ui::editor::FormatDocument)
                .next()
                .is_some()
        })
    };
    assert!(!has_format_shortcut(cx));
    let manager = fx
        .view
        .read_with(cx, |view, _| view.settings_manager().clone());
    manager.update(cx, |manager, cx| {
        let mut settings = manager.settings().clone();
        settings.plugins.set_enabled("formatter", true);
        manager.save(settings, cx).expect("enable the formatter");
    });
    assert!(has_format_shortcut(cx));
    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    let right = open_doc(&fx, cx, "c.md");
    insert(&fx, cx, right, "-   Untouched\n\n");
    let text = |doc, cx: &mut VisualTestContext| {
        fx.view.read_with(cx, |view, cx| {
            view.model()
                .expect("model")
                .read(cx)
                .document(doc)
                .expect("document")
                .text()
                .to_string()
        })
    };
    let original_left = text(left, cx);
    let original_right = text(right, cx);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(right)
    );

    cx.update(|window, cx| window.click(("format-document", 0usize), cx));
    settle(cx);
    assert!(text(left, cx).starts_with("# 中文\n\n- 项目 🙂\n\n"));
    assert_eq!(text(right, cx), original_right);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(left)
    );
    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(text(left, cx), original_left);

    manager.update(cx, |manager, cx| {
        let mut settings = manager.settings().clone();
        settings.plugins.set_enabled("formatter", false);
        manager.save(settings, cx).expect("disable the formatter");
    });
    assert!(!has_format_shortcut(cx));
    cx.update(|window, cx| window.dispatch_action(Box::new(pica_ui::editor::FormatDocument), cx));
    settle(cx);
    assert_eq!(text(left, cx), original_left);
    assert!(cx.update(|window, _| window.try_find(("format-document", 0usize)).is_none()));

    fx.view
        .update_in(cx, |view, window, cx| view.open_settings(window, cx));
    settle(cx);
    assert!(cx.update(|window, _| window.try_find(("format-document", 0usize)).is_none()));
}
