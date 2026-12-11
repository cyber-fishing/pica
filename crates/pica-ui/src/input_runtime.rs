//! End-to-end regressions for the workbench's Rune runtime input wiring.
//!
//! These tests inject Rune's public headless events. They verify Rune's event
//! routing and Pica's handlers, not a platform's OS input-method implementation.
//! Secondary native windows opened through the production toolbar are driven by
//! [`Runtime::with_window`], so key, IME and paste events carry a real Rune
//! window key and must reach only the pane of the emitting window.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_editor::ProjectionPolicy;
use pica_workspace::DocumentId;
use rune::{App, AppSpec, Env, Ime, Key, KeyEvent, Mods, Runtime, Tx, clipboard};
use tempfile::TempDir;

use crate::input;
use crate::state::{MAIN_WINDOW_KEY, WindowHost, WorkbenchRead, WorkbenchState};
use crate::view::{self, EDITOR_KEY};

struct Fixture {
    _temp: TempDir,
    runtime: Runtime<WorkbenchState>,
}

impl Fixture {
    fn new(documents: &[(&str, &str)], active: usize) -> (Self, Vec<DocumentId>) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        for (relative, text) in documents {
            fs::write(root.join(relative), text).unwrap();
        }
        let mut state = WorkbenchState::open_for_tests(&root).unwrap();
        let ids = documents
            .iter()
            .map(|(relative, _)| state.open_markdown(relative).unwrap())
            .collect::<Vec<_>>();
        assert!(state.activate(ids[active]));
        let mut runtime = App::new(AppSpec::new(
            "Pica input runtime tests",
            (900.0, 650.0),
            || unreachable!("App::init installs the workbench fixture"),
            view::view,
        ))
        .init(move || state)
        .on_ime(input::ime)
        .args(Vec::<String>::new())
        .headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        // The app runtime must carry a real Rune window key; the fallback in
        // `WindowHost::event_key` is not what these tests exercise.
        assert_eq!(runtime.window_key(), Some(MAIN_WINDOW_KEY));
        runtime.update(|_, tx| assert_eq!(tx.window_key(), Some(MAIN_WINDOW_KEY)));
        runtime.update(|_, tx| tx.focus(EDITOR_KEY, false));
        runtime.frame(0.0);
        assert!(element(&runtime, EDITOR_KEY).focused);
        (
            Self {
                _temp: temp,
                runtime,
            },
            ids,
        )
    }

    fn root(&self) -> std::path::PathBuf {
        self._temp.path().join("workspace")
    }

    fn press(&mut self, event: KeyEvent) {
        self.runtime.key(event);
        self.runtime.frame(1.0 / 60.0);
    }

    fn wait_for_saves(&mut self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while self
            .runtime
            .state
            .windows
            .values()
            .any(|w| w.sub.save_flow.has_in_flight())
            && std::time::Instant::now() < deadline
        {
            self.runtime.update(|s, tx| {
                crate::workbench_host::poll_all(s, MAIN_WINDOW_KEY, tx.clock(), tx);
            });
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        self.runtime.update(|s, tx| {
            crate::workbench_host::poll_all(s, MAIN_WINDOW_KEY, tx.clock(), tx);
        });
        self.runtime.frame(1.0 / 60.0);
    }

    fn ime(&mut self, event: Ime) {
        self.runtime.ime(event);
        self.runtime.frame(1.0 / 60.0);
    }

    fn active(&self) -> DocumentId {
        self.runtime.state.active_document().unwrap()
    }

    fn text(&self, id: DocumentId) -> String {
        self.runtime.state.document_text(id).unwrap()
    }

    fn active_text(&self) -> String {
        self.text(self.active())
    }

    fn selection(&self, id: DocumentId) -> (usize, usize) {
        let (_, pane) = self.runtime.state.document_and_pane(id).unwrap();
        let selection = pane.selections().primary();
        (selection.anchor.get(), selection.head.get())
    }

    fn select(&mut self, range: Range<usize>, extend: bool) {
        self.runtime.update(|state, _| {
            let changed = state.select_buffer_range(
                BufferOffset::new(range.start)..BufferOffset::new(range.end),
                extend,
            );
            assert!(changed);
        });
        self.runtime.frame(1.0 / 60.0);
    }

    /// Opens another native window through the production toolbar button and
    /// opens `relative` in it through the real navigation rail.
    fn open_second_window(&mut self, relative: &str) -> String {
        self.runtime.click(crate::window::NEW_WINDOW_KEY);
        self.runtime.frame(1.0 / 60.0);
        let keys = self.runtime.shared_window_keys();
        assert_eq!(keys.len(), 1, "exactly one secondary window: {keys:?}");
        let key = keys[0].to_owned();
        assert_ne!(
            key, MAIN_WINDOW_KEY,
            "Rune reports the secondary window's own key"
        );
        let row_key =
            crate::files_panel::row_key(&self.runtime.state.workspace.resolve(relative).unwrap());
        self.runtime
            .with_window(&key, |window| {
                window.click(&row_key);
            })
            .expect("secondary window stays open");
        key
    }

    fn window_view(&self, key: &str) -> crate::state::WindowView<'_> {
        self.runtime
            .state
            .view(Some(key))
            .expect("the Rune window key maps to workbench state")
    }

    fn window_active(&self, key: &str) -> Option<DocumentId> {
        self.window_view(key).active_document()
    }

    fn window_selection(&self, key: &str, id: DocumentId) -> (usize, usize) {
        let view = self.window_view(key);
        let (_, pane) = view.document_and_pane(id).unwrap();
        let selection = pane.selections().primary();
        (selection.anchor.get(), selection.head.get())
    }

    fn window_composition(&self, key: &str) -> Option<String> {
        self.window_view(key).composition_text().map(str::to_owned)
    }
}

fn element(runtime: &Runtime<WorkbenchState>, key: &str) -> rune::ElementInfo {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
        .unwrap_or_else(|| panic!("missing live element {key:?}"))
}

fn has_live_element(runtime: &Runtime<WorkbenchState>, key: &str) -> bool {
    runtime
        .elements()
        .iter()
        .any(|element| element.key.as_deref() == Some(key) && !element.exiting)
}

fn pointer_click(runtime: &mut Runtime<WorkbenchState>, key: &str) {
    let (x, y) = runtime
        .find(key)
        .unwrap_or_else(|| panic!("missing pointer target {key:?}"));
    runtime.pointer_move(x, y);
    runtime.pointer_down(x, y);
    runtime.pointer_up(x, y);
    runtime.frame(1.0 / 60.0);
}

fn primary() -> Mods {
    Mods {
        cmd: true,
        ctrl: !cfg!(any(target_os = "macos", target_os = "ios")),
        ..Mods::default()
    }
}

fn command(c: char) -> KeyEvent {
    KeyEvent {
        key: Key::Command(c),
        mods: primary(),
    }
}

fn plain(key: Key) -> KeyEvent {
    key.into()
}

fn shift(key: Key) -> KeyEvent {
    KeyEvent {
        key,
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
    }
}

#[test]
fn focused_editor_routes_typing_arrows_selection_history_and_save() {
    let (mut fixture, ids) = Fixture::new(&[("note.md", "ac")], 0);
    let id = ids[0];

    fixture.press(plain(Key::Text("b".to_owned())));
    assert_eq!(fixture.active_text(), "bac");
    assert_eq!(fixture.selection(id), (1, 1));

    fixture.press(plain(Key::Right));
    fixture.press(plain(Key::Right));
    fixture.press(plain(Key::Right));
    assert_eq!(fixture.selection(id), (3, 3));
    fixture.press(shift(Key::Left));
    assert_eq!(fixture.selection(id), (3, 2));
    assert_eq!(fixture.runtime.state.selected_text().as_deref(), Some("c"));
    assert_eq!(fixture.active_text(), "bac", "selection is not an edit");

    fixture.press(plain(Key::Right));
    assert_eq!(fixture.selection(id), (3, 3));
    assert_eq!(fixture.runtime.state.selected_text(), None);
    fixture.press(plain(Key::Left));
    fixture.press(plain(Key::Left));
    assert_eq!(fixture.selection(id), (1, 1));

    fixture.press(shift(Key::Right));
    assert_eq!(fixture.selection(id), (1, 2));
    assert_eq!(fixture.runtime.state.selected_text().as_deref(), Some("a"));
    fixture.press(plain(Key::Left));
    assert_eq!(fixture.selection(id), (1, 1));
    assert_eq!(fixture.runtime.state.selected_text(), None);

    fixture.press(command('z'));
    assert_eq!(fixture.active_text(), "ac");
    fixture.press(command('y'));
    assert_eq!(fixture.active_text(), "bac");
    fixture.press(command('z'));
    let mut redo = command('z');
    redo.mods.shift = true;
    fixture.press(redo);
    assert_eq!(fixture.active_text(), "bac");
    assert!(fixture.runtime.state.is_dirty());

    fixture.press(command('s'));
    fixture.wait_for_saves();
    assert!(!fixture.runtime.state.is_dirty());
    assert_eq!(
        fs::read_to_string(fixture.root().join("note.md")).unwrap(),
        "bac"
    );
    assert_eq!(fixture.runtime.state.status(), Some("Saved note.md"));
    assert_eq!(
        element(&fixture.runtime, "status-message").text.as_deref(),
        Some("Saved note.md")
    );
    assert!(element(&fixture.runtime, EDITOR_KEY).focused);
}

#[test]
fn runtime_preserves_graphemes_and_crlf_across_editing_and_save() {
    let (mut fixture, ids) = Fixture::new(
        &[(
            "unicode.md",
            "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n尾🙂",
        )],
        0,
    );
    let id = ids[0];
    let original_revision = fixture.runtime.state.document_revision(id).unwrap();
    assert_eq!(original_revision.get(), 0);

    fixture.select(3..28, false);
    assert_eq!(
        fixture.runtime.state.selected_text().as_deref(),
        Some("👨\u{200d}👩\u{200d}👧\u{200d}👦")
    );
    fixture.press(plain(Key::Right));
    assert_eq!(fixture.selection(id), (28, 28));

    // The next Right crosses e + COMBINING ACUTE ACCENT as one grapheme, then
    // CRLF as the following display boundary rather than splitting either byte sequence.
    fixture.press(plain(Key::Right));
    assert_eq!(fixture.selection(id), (31, 31));
    fixture.press(plain(Key::Right));
    assert_eq!(fixture.selection(id), (33, 33));
    fixture.press(plain(Key::Text("新🙂e\u{301}".to_owned())));
    assert_eq!(
        fixture.active_text(),
        "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n新🙂e\u{301}尾🙂"
    );

    fixture.press(command('z'));
    assert_eq!(
        fixture.active_text(),
        "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n尾🙂"
    );
    assert_eq!(
        fixture.runtime.state.document_revision(id),
        Some(original_revision),
        "undo restores the saved snapshot revision, not a newly allocated revision"
    );
    fixture.press(command('y'));
    fixture.press(command('s'));
    fixture.wait_for_saves();
    assert_eq!(
        fs::read(fixture.root().join("unicode.md")).unwrap(),
        "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n新🙂e\u{301}尾🙂".as_bytes()
    );

    // Exercise Enter on the unchanged CRLF buffer after undo restored its revision zero.
    fixture.press(command('z'));
    assert_eq!(
        fixture.runtime.state.document_revision(id),
        Some(original_revision)
    );
    assert_eq!(
        fixture.active_text(),
        "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n尾🙂"
    );
    fixture.select(3..3, false);
    fixture.press(plain(Key::Enter));
    assert_eq!(
        fixture.active_text(),
        "中\r\n👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n尾🙂"
    );
    fixture.press(command('s'));
    fixture.wait_for_saves();
    assert_eq!(
        fs::read(fixture.root().join("unicode.md")).unwrap(),
        "中\r\n👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n尾🙂".as_bytes()
    );
}

#[test]
fn app_runtime_ime_preedit_is_transient_commit_is_single_and_disabled_cancels() {
    let (mut fixture, ids) = Fixture::new(&[("ime.md", "原🙂")], 0);
    let id = ids[0];
    let revision = fixture.runtime.state.document_revision(id).unwrap();

    fixture.ime(Ime::Enabled);
    fixture.ime(Ime::Preedit("にほ".to_owned(), Some((0, 6)), Vec::new()));
    assert_eq!(fixture.runtime.state.composition_text(), Some("にほ"));
    assert_eq!(fixture.active_text(), "原🙂");
    assert_eq!(fixture.runtime.state.document_revision(id), Some(revision));
    assert!(!fixture.runtime.state.is_dirty());
    assert_eq!(
        fixture
            .runtime
            .state
            .document_and_pane(id)
            .unwrap()
            .1
            .marked_range(),
        Some(BufferOffset::ZERO..BufferOffset::ZERO)
    );
    assert!(
        fixture
            .runtime
            .elements()
            .iter()
            .filter_map(|element| element.text.as_deref())
            .any(|text| text.contains("にほ")),
        "the real view draws transient preedit"
    );

    // Rune owns the confirmation key while composing; it must not insert a newline.
    fixture.press(plain(Key::Enter));
    assert_eq!(fixture.active_text(), "原🙂");
    fixture.ime(Ime::Preedit(String::new(), None, Vec::new()));
    fixture.ime(Ime::Commit(
        "日本👨\u{200d}👩\u{200d}👧\u{200d}👦".to_owned(),
    ));
    fixture.ime(Ime::Disabled);
    assert_eq!(fixture.runtime.state.composition_text(), None);
    assert_eq!(
        fixture.active_text(),
        "日本👨\u{200d}👩\u{200d}👧\u{200d}👦原🙂"
    );
    let committed_revision = fixture.runtime.state.document_revision(id).unwrap();
    assert_eq!(committed_revision.get(), revision.get() + 1);
    assert_eq!(
        fixture
            .runtime
            .state
            .document_and_pane(id)
            .unwrap()
            .1
            .marked_range(),
        None
    );
    assert!(
        !fixture
            .runtime
            .elements()
            .iter()
            .filter_map(|element| element.text.as_deref())
            .any(|text| text.contains("にほ"))
    );

    fixture.ime(Ime::Preedit("草稿e\u{301}".to_owned(), None, Vec::new()));
    let before_disabled = fixture.runtime.state.document_revision(id).unwrap();
    // Rune clears app-owned preedit before forwarding Disabled, matching the host contract.
    fixture.ime(Ime::Disabled);
    assert_eq!(fixture.runtime.state.composition_text(), None);
    assert_eq!(
        fixture.runtime.state.document_revision(id),
        Some(before_disabled)
    );
    assert_eq!(
        fixture.active_text(),
        "日本👨\u{200d}👩\u{200d}👧\u{200d}👦原🙂"
    );
    fixture.press(plain(Key::Text("!".to_owned())));
    assert_eq!(
        fixture.active_text(),
        "日本👨\u{200d}👩\u{200d}👧\u{200d}👦!原🙂",
        "Disabled must not swallow later ordinary typing"
    );
    assert_eq!(
        fixture.runtime.state.document_revision(id).unwrap().get(),
        committed_revision.get() + 1
    );
}

#[test]
fn direct_ime_callback_accepts_a_real_tx_without_runtime_focus_state() {
    // Callback-only boundary check: Runtime::default Tx is not OS IME verification.
    // The preceding test covers the public App/Runtime injection path.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("ime.md"), "safe").unwrap();
    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    state.open_markdown("ime.md").unwrap();
    let id = state.active_document().unwrap();
    let mut tx = Tx::default();
    let revision = state.document_revision(id).unwrap();

    assert!(input::ime(
        &mut state,
        &Ime::Preedit("かな".to_owned(), None, Vec::new()),
        &mut tx,
    ));
    assert_eq!(state.composition_text(), Some("かな"));
    assert_eq!(state.document_revision(id), Some(revision));
    assert!(input::ime(
        &mut state,
        &Ime::Commit("仮名e\u{301}🙂".to_owned()),
        &mut tx,
    ));
    assert_eq!(
        state.document_text(id).as_deref(),
        Some("仮名e\u{301}🙂safe")
    );
    assert_eq!(state.composition_text(), None);

    state.ime_preedit("cancel".to_owned());
    assert!(input::ime(&mut state, &Ime::Disabled, &mut tx));
    assert_eq!(state.composition_text(), None);
    assert_eq!(
        state.document_text(id).as_deref(),
        Some("仮名e\u{301}🙂safe")
    );
}

#[test]
fn memory_clipboard_copy_cut_and_command_paste_reach_the_root_once() {
    let (mut fixture, ids) = Fixture::new(&[("clipboard.md", "copy 中文👨\u{200d}👩e\u{301}")], 0);
    let id = ids[0];
    let board = clipboard::memory();
    fixture.runtime.use_clipboard(&board);
    fixture.press(plain(Key::Right));
    fixture.press(plain(Key::Right));
    fixture.press(plain(Key::Right));
    fixture.press(plain(Key::Right));
    fixture.press(plain(Key::Right));
    assert_eq!(fixture.selection(id), (5, 5));

    fixture.select(5..11, false);
    assert_eq!(
        fixture.runtime.state.selected_text().as_deref(),
        Some("中文")
    );
    fixture.press(command('c'));
    assert_eq!(board.text().as_deref().map(String::as_str), Some("中文"));
    assert_eq!(fixture.active_text(), "copy 中文👨\u{200d}👩e\u{301}");

    fixture.press(plain(Key::Left));
    assert_eq!(fixture.selection(id), (5, 5));
    assert_eq!(fixture.runtime.state.selected_text(), None);
    fixture.select(0..4, false);
    assert_eq!(
        fixture.runtime.state.selected_text().as_deref(),
        Some("copy")
    );
    fixture.press(command('x'));
    assert_eq!(board.text().as_deref().map(String::as_str), Some("copy"));
    assert_eq!(fixture.active_text(), " 中文👨\u{200d}👩e\u{301}");

    board.set_text("粘贴👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}");
    fixture.press(command('v'));
    // Native paste is asynchronous; an empty/image clipboard still consumes the
    // chord, so Rune may need another frame to deliver the in-memory read.
    fixture.runtime.frame(1.0 / 60.0);
    assert_eq!(
        fixture.active_text(),
        "粘贴👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301} 中文👨\u{200d}👩e\u{301}"
    );
    fixture.runtime.frame(1.0 / 60.0);
    assert_eq!(
        fixture.active_text(),
        "粘贴👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301} 中文👨\u{200d}👩e\u{301}"
    );
    assert_eq!(
        fixture.selection(id).0,
        "粘贴👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}".len()
    );
}

#[test]
fn modifier_chords_never_become_document_text() {
    let (mut fixture, _) = Fixture::new(&[("chords.md", "same")], 0);
    let modifiers = [
        Mods {
            cmd: true,
            ..Mods::default()
        },
        Mods {
            ctrl: true,
            ..Mods::default()
        },
        Mods {
            alt: true,
            ..Mods::default()
        },
        Mods {
            logo: true,
            ..Mods::default()
        },
        Mods {
            ctrl: true,
            alt: true,
            ..Mods::default()
        },
        Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
        Mods {
            cmd: true,
            alt: true,
            ..Mods::default()
        },
    ];
    let mac = cfg!(any(target_os = "macos", target_os = "ios"));
    for mods in modifiers {
        // A word/line motion chord may have moved the caret in the previous
        // round; restart from a known caret for the no-op assertions below.
        if fixture.selection(fixture.active()) != (0, 0) {
            fixture.select(0..0, false);
        }
        for key in [
            Key::Text("LEAK".to_owned()),
            Key::Enter,
            Key::Backspace,
            Key::Delete,
        ] {
            fixture.press(KeyEvent { key, mods });
            assert_eq!(fixture.active_text(), "same", "leaked chord with {mods:?}");
            assert_eq!(fixture.selection(fixture.active()), (0, 0));
        }
        // Mirrors the input.rs motion mapping: Alt, or Ctrl off macOS, is a
        // word step; Cmd on macOS hops to the row edges. Those chords move
        // the caret by design, but must still never edit the document.
        let horizontal_motion = mods.alt || (!mac && mods.ctrl) || (mac && mods.cmd);
        for (key, expected) in [
            (Key::Left, (0, 0)),
            (
                Key::Right,
                if horizontal_motion {
                    ("same".len(), "same".len())
                } else {
                    (0, 0)
                },
            ),
        ] {
            fixture.press(KeyEvent { key, mods });
            assert_eq!(fixture.active_text(), "same", "leaked chord with {mods:?}");
            assert_eq!(fixture.selection(fixture.active()), expected);
        }
    }
    if fixture.selection(fixture.active()) != (0, 0) {
        fixture.select(0..0, false);
    }
    for event in [
        KeyEvent {
            key: Key::Command('q'),
            mods: primary(),
        },
        KeyEvent {
            key: Key::Command('v'),
            mods: Mods {
                shift: true,
                ..primary()
            },
        },
        plain(Key::Tab),
    ] {
        fixture.press(event);
        assert_eq!(fixture.active_text(), "same");
        assert_eq!(fixture.selection(fixture.active()), (0, 0));
    }
    for (event, expected) in [
        (plain(Key::Up), (0, 0)),
        (plain(Key::Down), (4, 4)),
        (plain(Key::Home), (0, 0)),
        (plain(Key::End), (4, 4)),
    ] {
        fixture.press(event);
        assert_eq!(fixture.active_text(), "same");
        assert_eq!(fixture.selection(fixture.active()), expected);
    }
    assert!(!fixture.runtime.state.is_dirty());
}

#[test]
fn pointer_tab_and_projection_clicks_keep_each_pane_independent() {
    let (mut fixture, ids) = Fixture::new(
        &[
            ("first.md", "first *强调🙂*"),
            ("second.md", "second *二层*"),
        ],
        0,
    );
    let [first, second] = ids[..] else {
        unreachable!()
    };
    let tab = |id: DocumentId| format!("tab-{id:?}");
    let close = |id: DocumentId| format!("close-{id:?}");

    fixture.press(command('a'));
    pointer_click(&mut fixture.runtime, "projection-live");
    assert_eq!(
        fixture.runtime.state.projection(),
        Some(ProjectionPolicy::LiveWysiwyg)
    );
    assert_eq!(
        fixture.runtime.state.selected_text().as_deref(),
        Some("first *强调🙂*")
    );

    pointer_click(&mut fixture.runtime, &tab(second));
    assert_eq!(fixture.active(), second);
    assert_eq!(
        fixture.runtime.state.projection(),
        Some(ProjectionPolicy::RawSource)
    );
    assert_eq!(fixture.runtime.state.selected_text(), None);
    assert_eq!(fixture.selection(second), (0, 0));
    assert_eq!(fixture.selection(first).1, fixture.text(first).len());
    assert!(element(&fixture.runtime, EDITOR_KEY).focused);

    fixture.press(plain(Key::Text("二".to_owned())));
    assert_eq!(fixture.text(second), "二second *二层*");
    assert_eq!(fixture.text(first), "first *强调🙂*");

    pointer_click(&mut fixture.runtime, &tab(first));
    assert_eq!(fixture.active(), first);
    assert_eq!(
        fixture.runtime.state.projection(),
        Some(ProjectionPolicy::LiveWysiwyg)
    );
    assert_eq!(
        fixture.runtime.state.selected_text().as_deref(),
        Some("first *强调🙂*")
    );
    assert_eq!(fixture.selection(second), (3, 3));
    assert_eq!(
        element(&fixture.runtime, "projection-live")
            .label
            .as_deref(),
        Some("Live preview, selected")
    );
    assert_eq!(
        fixture
            .runtime
            .state
            .workspace()
            .document(first)
            .unwrap()
            .pane_ids()
            .count(),
        1
    );
    assert_eq!(
        fixture
            .runtime
            .state
            .workspace()
            .document(second)
            .unwrap()
            .pane_ids()
            .count(),
        1
    );

    pointer_click(&mut fixture.runtime, &tab(second));
    assert_eq!(
        fixture.runtime.state.projection(),
        Some(ProjectionPolicy::RawSource)
    );
    assert_eq!(fixture.selection(second), (3, 3));
    assert_eq!(fixture.text(second), "二second *二层*");
    assert_eq!(
        element(&fixture.runtime, "projection-raw").label.as_deref(),
        Some("Source, selected")
    );
    assert!(has_live_element(&fixture.runtime, &close(first)));
}

#[test]
fn dirty_close_click_keeps_the_real_view_until_save_then_closes() {
    let (mut fixture, ids) = Fixture::new(&[("first.md", "first"), ("dirty.md", "saved")], 1);
    let [first, dirty] = ids[..] else {
        unreachable!()
    };
    fixture
        .runtime
        .state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .settings_panel
        .set_auto_save_mode(pica_settings::AutoSaveMode::Off);
    assert!(
        fixture
            .runtime
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .save()
    );
    let tab = format!("tab-{dirty:?}");
    let close = format!("close-{dirty:?}");

    fixture.press(plain(Key::Text("draft".to_owned())));
    assert!(fixture.runtime.state.is_dirty());
    pointer_click(&mut fixture.runtime, &close);
    assert_eq!(fixture.active(), dirty);
    assert_eq!(fixture.runtime.state.tabs().tabs(), &[first, dirty]);
    assert_eq!(fixture.text(dirty), "draftsaved");
    assert_eq!(
        fs::read_to_string(fixture.root().join("dirty.md")).unwrap(),
        "saved"
    );
    assert_eq!(
        element(&fixture.runtime, "status-message").text.as_deref(),
        Some("save changes before closing: dirty.md")
    );
    assert!(has_live_element(&fixture.runtime, "unsaved-prompt-cancel"));
    pointer_click(&mut fixture.runtime, "unsaved-prompt-cancel");
    assert!(has_live_element(&fixture.runtime, &tab));
    assert!(has_live_element(&fixture.runtime, EDITOR_KEY));

    // The close button took focus. Its tab's actual pointer handler restores editor focus.
    pointer_click(&mut fixture.runtime, &tab);
    assert!(element(&fixture.runtime, EDITOR_KEY).focused);
    fixture.press(command('s'));
    fixture.wait_for_saves();
    assert!(!fixture.runtime.state.is_dirty());
    assert_eq!(
        fs::read_to_string(fixture.root().join("dirty.md")).unwrap(),
        "draftsaved"
    );
    pointer_click(&mut fixture.runtime, &close);
    assert_eq!(fixture.active(), first);
    assert_eq!(fixture.runtime.state.tabs().tabs(), &[first]);
    assert_eq!(fixture.runtime.state.document_text(dirty), None);
    fixture.runtime.settle_all();
    fixture.runtime.frame(1.0 / 60.0);
    assert!(!has_live_element(&fixture.runtime, &tab));
    assert!(!has_live_element(&fixture.runtime, &close));
    assert_eq!(
        element(&fixture.runtime, "document-title").text.as_deref(),
        Some("first.md")
    );
}

#[test]
fn secondary_window_keys_ime_and_paste_edit_only_the_emitting_window() {
    let (mut fixture, ids) = Fixture::new(&[("shared.md", "start")], 0);
    let id = ids[0];
    let key = fixture.open_second_window("shared.md");
    assert_eq!(fixture.window_active(MAIN_WINDOW_KEY), Some(id));
    assert_eq!(fixture.window_active(&key), Some(id));
    assert_eq!(
        fixture
            .runtime
            .state
            .workspace()
            .document(id)
            .unwrap()
            .pane_ids()
            .count(),
        2,
        "both native windows attach their own pane to the shared session"
    );

    // Park the primary caret at the end of the document so a misrouted edit
    // would land visibly in the wrong place (and give the primary pane the
    // committing pane's selection).
    for _ in 0..5 {
        fixture.press(plain(Key::Right));
    }
    assert_eq!(fixture.selection(id), (5, 5));
    assert_eq!(fixture.window_selection(&key, id), (0, 0));

    // Keyboard events inside the secondary Rune window route to its own pane.
    fixture
        .runtime
        .with_window(&key, |window| {
            window.click(EDITOR_KEY);
            assert_eq!(window.window_key(), Some(key.as_str()));
            window.update(|_, tx| assert_eq!(tx.window_key(), Some(key.as_str())));
            window.key(plain(Key::Text("副🙂".to_owned())));
            window.frame(1.0 / 60.0);
        })
        .expect("secondary window stays open");
    assert_eq!(fixture.text(id), "副🙂start");
    assert_eq!(fixture.window_selection(&key, id), (7, 7));
    assert_eq!(
        fixture.selection(id),
        (12, 12),
        "the primary pane only maps through the peer edit; it does not become the committing pane"
    );
    assert_eq!(fixture.window_view(&key).document_is_dirty(id), Some(true));

    // IME preedit and commit in the secondary window stay in its pane.
    fixture
        .runtime
        .with_window(&key, |window| {
            window.ime(Ime::Preedit("かな".to_owned(), None, Vec::new()));
            window.frame(1.0 / 60.0);
        })
        .expect("secondary window stays open");
    assert_eq!(fixture.window_composition(&key).as_deref(), Some("かな"));
    assert_eq!(fixture.window_composition(MAIN_WINDOW_KEY), None);
    assert_eq!(fixture.text(id), "副🙂start");
    fixture
        .runtime
        .with_window(&key, |window| {
            window.ime(Ime::Commit("仮名e\u{301}".to_owned()));
            window.frame(1.0 / 60.0);
        })
        .expect("secondary window stays open");
    assert_eq!(fixture.window_composition(&key), None);
    assert_eq!(fixture.text(id), "副🙂仮名e\u{301}start");
    assert_eq!(fixture.window_selection(&key, id), (16, 16));
    assert_eq!(fixture.selection(id), (21, 21));

    // The root paste hook follows the same window key.
    fixture
        .runtime
        .with_window(&key, |window| {
            window.paste("贴🙂");
            window.frame(1.0 / 60.0);
            window.frame(1.0 / 60.0);
        })
        .expect("secondary window stays open");
    assert_eq!(fixture.text(id), "副🙂仮名e\u{301}贴🙂start");
    assert_eq!(fixture.window_selection(&key, id), (23, 23));
    assert_eq!(fixture.selection(id), (28, 28));

    // The primary window's own input still edits the primary pane only.
    fixture.runtime.click(EDITOR_KEY);
    assert!(element(&fixture.runtime, EDITOR_KEY).focused);
    fixture.press(plain(Key::Text("主".to_owned())));
    assert_eq!(fixture.text(id), "副🙂仮名e\u{301}贴🙂start主");
    assert_eq!(fixture.selection(id), (31, 31));
    assert_eq!(
        fixture.window_selection(&key, id),
        (23, 23),
        "the secondary pane keeps its own caret"
    );
}

#[test]
fn unknown_window_keys_are_refused_instead_of_falling_back_to_main() {
    let (mut fixture, ids) = Fixture::new(&[("note.md", "safe")], 0);
    let id = ids[0];
    let key = fixture.open_second_window("note.md");
    let before = fixture.runtime.state.document_revision(id);
    assert_eq!(fixture.selection(id), (0, 0));
    // Put the secondary caret after the primary's so that the control probe
    // below leaves the primary caret at its mapped position.
    fixture.runtime.state.route(&key, |window| {
        assert!(window.select_buffer_range(BufferOffset::new(4)..BufferOffset::new(4), false));
    });
    assert_eq!(fixture.window_selection(&key, id), (4, 4));
    assert_eq!(
        fixture
            .runtime
            .state
            .workspace()
            .document(id)
            .unwrap()
            .pane_ids()
            .count(),
        2
    );

    fixture
        .runtime
        .with_window(&key, |window| {
            // A Rune window's key that has no workbench state must not be
            // rerouted to the primary window: `WindowHost::route` returns
            // `None`, so every input handler reports the event unhandled.
            window.set_window_key(Some("missing-window"));
            window.update(|state, tx| {
                assert_eq!(tx.window_key(), Some("missing-window"));
                assert!(!input::key(state, &plain(Key::Text("泄漏".to_owned())), tx));
                assert!(!input::ime(
                    state,
                    &Ime::Preedit("もれ".to_owned(), None, Vec::new()),
                    tx
                ));
                assert!(!input::ime(state, &Ime::Commit("漏れ".to_owned()), tx));
                input::paste(state, "貼れ", tx);
            });
            // Rendering the unkeyed window clears editor focus, so the probe
            // below cannot pass merely because `Tx::text_focused` is set.
            window.frame(1.0 / 60.0);
            assert_eq!(window.state.document_revision(id), before);
            assert_eq!(window.state.document_text(id).as_deref(), Some("safe"));
            assert_eq!(window.state.composition_text(), None);

            // Control probe: the same handlers with the window's real key are
            // focused and do perform the edit, so the refusal is routing.
            window.set_window_key(Some(key.as_str()));
            window.update(|state, tx| {
                assert!(!tx.text_focused());
                assert!(input::key(state, &plain(Key::Text("X".to_owned())), tx));
            });
            window.frame(1.0 / 60.0);
        })
        .expect("secondary window stays open");
    assert_eq!(fixture.text(id), "safeX");
    assert_eq!(fixture.window_selection(&key, id), (5, 5));
    assert_eq!(
        fixture.selection(id),
        (0, 0),
        "the primary pane is not the committing pane and its caret maps through only"
    );
    assert_eq!(fixture.window_composition(&key), None);
    assert_eq!(fixture.window_composition(MAIN_WINDOW_KEY), None);
    assert_ne!(fixture.runtime.state.document_revision(id), before);
}

#[test]
fn runtime_key_text_during_active_ime_preedit_freezes_smart_pair_and_commits_once() {
    for policy in [
        pica_editor::ProjectionPolicy::RawSource,
        pica_editor::ProjectionPolicy::LiveWysiwyg,
    ] {
        let (mut fixture, ids) = Fixture::new(&[("ime_pair.md", "()")], 0);
        let id = ids[0];
        fixture.runtime.state.set_projection(policy);
        fixture.select(1..1, false);

        // Interleave active CJK/emoji preedit with delimiter `Key::Text("(")`.
        fixture.ime(Ime::Enabled);
        fixture.ime(Ime::Preedit("か🙂".to_owned(), Some((0, 7)), Vec::new()));
        assert_eq!(fixture.runtime.state.composition_text(), Some("か🙂"));
        assert_eq!(
            fixture
                .runtime
                .state
                .document_and_pane(id)
                .unwrap()
                .1
                .marked_range(),
            Some(BufferOffset::new(1)..BufferOffset::new(1))
        );

        fixture.press(plain(Key::Text("(".to_owned())));
        assert_eq!(
            fixture.active_text(),
            "(()",
            "{policy:?}: Key::Text delimiter during active IME preedit must not auto-pair"
        );
        assert_eq!(fixture.runtime.state.composition_text(), None);
        assert_eq!(
            fixture
                .runtime
                .state
                .document_and_pane(id)
                .unwrap()
                .1
                .marked_range(),
            None
        );

        // Markdown delimiter `*` during active preedit inserts literal `*` once.
        fixture.ime(Ime::Preedit("星".to_owned(), None, Vec::new()));
        fixture.press(plain(Key::Text("*".to_owned())));
        assert_eq!(
            fixture.active_text(),
            "((*)",
            "{policy:?}: Markdown delimiter during active IME preedit must not auto-pair"
        );
        assert_eq!(fixture.runtime.state.composition_text(), None);

        // Disabled cancels preedit cleanly, after which ordinary typing resumes auto-pair.
        fixture.ime(Ime::Preedit("消".to_owned(), None, Vec::new()));
        fixture.ime(Ime::Disabled);
        assert_eq!(fixture.runtime.state.composition_text(), None);
        assert_eq!(fixture.active_text(), "((*)");
        fixture.press(plain(Key::Text("[".to_owned())));
        assert_eq!(
            fixture.active_text(),
            "((*[])",
            "{policy:?}: after Disabled cancels IME, normal auto-pair resumes"
        );

        // Escape routed directly into `input::key` also cancels preedit without mutating text.
        fixture.ime(Ime::Preedit("取".to_owned(), None, Vec::new()));
        assert_eq!(fixture.runtime.state.composition_text(), Some("取"));
        fixture.runtime.update(|state, tx| {
            assert!(input::key(state, &plain(Key::Escape), tx));
        });
        assert_eq!(fixture.runtime.state.composition_text(), None);
        assert_eq!(fixture.active_text(), "((*[])");
    }
}
