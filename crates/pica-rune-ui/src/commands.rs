//! The Rune-native command palette over the existing workbench window state.
//!
//! The registry is closed: every stable ID maps to an existing [`WindowHost`]
//! transition or to a [`CommandEffect`] the native shell performs (open a
//! window, show find/search, run quit consent). The palette owns only its
//! query, ranking and selection; document text, tabs, history and window
//! opening stay in `pica-workbench` and the host.

use std::rc::Rc;

use pica_editor::ProjectionPolicy;
use pica_workspace::fuzzy_match;
use rune::{
    Color, Cx, El, InputMode, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text,
    text_input,
};

use crate::state::{WindowHost, WorkbenchRead};
use crate::theme::{WorkbenchTheme, focus_color};

/// Root overlay key of the palette.
pub const PALETTE_KEY: &str = "command-palette";
/// Key of the palette's search field.
pub const QUERY_KEY: &str = "command-palette-query";
/// Key of the scrolled command list.
pub const LIST_KEY: &str = "command-palette-list";
/// Key of the no-match guidance.
pub const EMPTY_KEY: &str = "command-palette-empty";
/// Why document commands are unavailable.
pub const NO_DOCUMENT_REASON: &str = "Open a Markdown document first.";
/// Why Undo is unavailable.
pub const NOTHING_TO_UNDO_REASON: &str = "Nothing to undo.";
/// Why Redo is unavailable.
pub const NOTHING_TO_REDO_REASON: &str = "Nothing to redo.";

/// A stable command identity; IDs never change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandId {
    /// Save the active document.
    Save,
    /// Open another window on this workspace.
    NewWindow,
    /// Show raw Markdown source.
    SourceProjection,
    /// Show the live WYSIWYG projection.
    LiveProjection,
    /// Undo the active document.
    Undo,
    /// Redo the active document.
    Redo,
    /// Select the active document's whole buffer.
    SelectAll,
    /// Open workspace search.
    WorkspaceSearch,
    /// Find in the active document.
    Find,
    /// Open the settings page.
    Settings,
    /// Close the active tab.
    CloseTab,
    /// Ask the host for a quit request.
    Quit,
}

impl CommandId {
    /// Every command in palette order.
    pub const ALL: [Self; 12] = [
        Self::Save,
        Self::NewWindow,
        Self::SourceProjection,
        Self::LiveProjection,
        Self::Undo,
        Self::Redo,
        Self::SelectAll,
        Self::WorkspaceSearch,
        Self::Find,
        Self::Settings,
        Self::CloseTab,
        Self::Quit,
    ];

    /// The exact, stable command ID.
    pub fn id(self) -> &'static str {
        match self {
            Self::Save => "workbench.save_document",
            Self::NewWindow => "workbench.new_window",
            Self::SourceProjection => "editor.projection.source",
            Self::LiveProjection => "editor.projection.live",
            Self::Undo => "edit.undo",
            Self::Redo => "edit.redo",
            Self::SelectAll => "edit.select_all",
            Self::WorkspaceSearch => "workbench.search_workspace",
            Self::Find => "editor.find",
            Self::Settings => "workbench.settings",
            Self::CloseTab => "workbench.close_tab",
            Self::Quit => "workbench.quit",
        }
    }

    /// Resolves an exact ID, case-insensitively, around surrounding whitespace.
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|command| command.id().eq_ignore_ascii_case(id.trim()))
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|&c| c == self).unwrap_or(0)
    }
}

/// Immutable registry metadata: identity, English title, searchable aliases
/// (including CJK terms) and per-platform shortcut labels.
#[derive(Clone, Copy, Debug)]
pub struct CommandSpec {
    /// The registered identity.
    pub command: CommandId,
    /// The visible English title.
    pub title: &'static str,
    /// Aliases searched beside the title.
    pub keywords: &'static str,
    /// macOS shortcut label, empty when unbound.
    pub mac: &'static str,
    /// Linux/Windows shortcut label, empty when unbound.
    pub other: &'static str,
}

impl CommandSpec {
    /// The shortcut label for this platform, or `None` when unbound.
    pub fn shortcut(&self) -> Option<&'static str> {
        let label = if cfg!(any(target_os = "macos", target_os = "ios")) {
            self.mac
        } else {
            self.other
        };
        (!label.is_empty()).then_some(label)
    }

    fn haystack(&self) -> String {
        format!("{} {} {}", self.title, self.keywords, self.command.id())
    }
}

const fn spec(
    command: CommandId,
    title: &'static str,
    keywords: &'static str,
    mac: &'static str,
    other: &'static str,
) -> CommandSpec {
    CommandSpec {
        command,
        title,
        keywords,
        mac,
        other,
    }
}

macro_rules! registry {
    ($($command:ident: $title:literal, $keywords:literal, $mac:literal, $other:literal;)+) => {
        [$(spec(CommandId::$command, $title, $keywords, $mac, $other)),+]
    };
}

/// The closed command registry, in display order.
pub static COMMANDS: [CommandSpec; 12] = registry![
    Save: "Save", "保存 save persist", "⌘S", "Ctrl+S";
    NewWindow: "New window", "新建窗口 window", "", "";
    SourceProjection: "Source projection", "源码 原文 source raw", "", "";
    LiveProjection: "Live projection", "实时 预览 live preview wysiwyg", "", "";
    Undo: "Undo", "撤销 undo", "⌘Z", "Ctrl+Z";
    Redo: "Redo", "重做 redo", "⇧⌘Z", "Ctrl+Shift+Z";
    SelectAll: "Select all", "全选 select all", "⌘A", "Ctrl+A";
    WorkspaceSearch: "Search workspace", "工作区搜索 搜索 search", "", "";
    Find: "Find in document", "查找 find search", "⌘F", "Ctrl+F";
    Settings: "Settings", "设置 偏好 settings preferences", "", "";
    CloseTab: "Close tab", "关闭标签 close tab", "⌘W", "Ctrl+W";
    Quit: "Quit Pica", "退出 quit exit", "⌘Q", "Ctrl+Q";
];

/// Host work requested by the palette instead of performed by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandEffect {
    /// Open another native window on the same workspace.
    NewWindow,
    /// Show workspace search.
    WorkspaceSearch,
    /// Show find for the active document.
    Find,
    /// Show the settings page.
    Settings,
    /// Ask the host to run its existing quit-consent flow.
    Quit,
}

/// Resolves a command against the active window's real session state:
/// `Ok(())` when it may run, otherwise the reason it is inert.
pub fn availability(state: &impl WorkbenchRead, command: CommandId) -> Result<(), &'static str> {
    let document = state
        .active_document()
        .and_then(|id| state.document_and_pane(id))
        .map(|(document, _)| document);
    let Some(document) = document else {
        return match command {
            CommandId::NewWindow
            | CommandId::WorkspaceSearch
            | CommandId::Settings
            | CommandId::Quit => Ok(()),
            _ => Err(NO_DOCUMENT_REASON),
        };
    };
    match command {
        CommandId::Undo if !document.can_undo() => Err(NOTHING_TO_UNDO_REASON),
        CommandId::Redo if !document.can_redo() => Err(NOTHING_TO_REDO_REASON),
        _ => Ok(()),
    }
}

fn ignore<T>(_: T) {}

/// Runs one command in the emitting Rune window.
///
/// Local commands use the existing [`WindowHost`] transitions, so dirty-close
/// protection and session errors stay exactly those of the workbench. Host
/// effects are returned for the shell; the palette never opens a window,
/// search, find or quits on its own. Disabled commands are inert.
pub fn execute<S: WindowHost>(
    state: &mut S,
    tx: &mut Tx,
    command: CommandId,
) -> Option<CommandEffect> {
    let key = S::event_key(tx).to_owned();
    state
        .route(&key, |window| {
            if availability(&*window, command).is_err() {
                return None;
            }
            match command {
                CommandId::Save => ignore(window.save_active()),
                CommandId::SourceProjection => {
                    ignore(window.set_projection(ProjectionPolicy::RawSource));
                }
                CommandId::LiveProjection => {
                    ignore(window.set_projection(ProjectionPolicy::LiveWysiwyg));
                }
                CommandId::Undo => ignore(window.undo()),
                CommandId::Redo => ignore(window.redo()),
                CommandId::SelectAll => ignore(window.select_all()),
                CommandId::CloseTab => {
                    if let Some(id) = window.active_document() {
                        ignore(window.close(id));
                    }
                }
                CommandId::NewWindow => return Some(CommandEffect::NewWindow),
                CommandId::WorkspaceSearch => return Some(CommandEffect::WorkspaceSearch),
                CommandId::Find => return Some(CommandEffect::Find),
                CommandId::Settings => return Some(CommandEffect::Settings),
                CommandId::Quit => return Some(CommandEffect::Quit),
            }
            None
        })
        .flatten()
}

/// A stable element key for one command row.
pub fn row_key(command: CommandId) -> String {
    format!("command-palette-row-{}", command.id())
}

/// The palette's query, filtered rows and keyboard selection.
#[derive(Default)]
pub struct Palette {
    open: bool,
    query: TextEdit,
    visible: Vec<usize>,
    selected: usize,
}

impl Palette {
    /// Opens the palette with an empty query and the full registry.
    pub fn open(&mut self) {
        self.open = true;
        self.query = TextEdit::default();
        self.refilter();
    }

    /// Closes the palette without executing anything.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Whether the host should mount [`view`].
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The native short-text model for the query; never document text.
    pub fn query_edit(&mut self) -> &mut TextEdit {
        &mut self.query
    }

    /// Recomputes visible commands after the native field changes.
    ///
    /// A trimmed exact ID selects exactly that command. Otherwise titles,
    /// CJK/emoji aliases and IDs are ranked with the shared workspace fuzzy
    /// matcher; equal scores keep registry order and the selection resets.
    pub fn refilter(&mut self) {
        self.selected = 0;
        let query = self.query.text.trim();
        if query.is_empty() {
            self.visible = (0..COMMANDS.len()).collect();
        } else if let Some(command) = CommandId::from_id(query) {
            self.visible = vec![command.index()];
        } else {
            let mut ranked = (0..COMMANDS.len())
                .filter_map(|index| {
                    fuzzy_match(query, &COMMANDS[index].haystack())
                        .map(|matched| (matched.score, index))
                })
                .collect::<Vec<_>>();
            ranked.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.cmp(&right.1)));
            self.visible = ranked.into_iter().map(|(_, index)| index).collect();
        }
    }

    /// Matching commands in rank order.
    pub fn matches(&self) -> impl Iterator<Item = &'static CommandSpec> + '_ {
        self.visible.iter().map(|&index| &COMMANDS[index])
    }

    /// The highlighted command, if any row matches.
    pub fn selected_id(&self) -> Option<CommandId> {
        self.visible
            .get(self.selected)
            .map(|&index| COMMANDS[index].command)
    }

    /// Moves the highlight, wrapping at either end.
    pub fn step(&mut self, down: bool) {
        let len = self.visible.len();
        self.selected = if len == 0 {
            0
        } else if down {
            (self.selected + 1) % len
        } else {
            (self.selected + len - 1) % len
        };
    }
}

type Lens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut Palette>;
type Sink<S> = Rc<dyn Fn(&mut S, CommandEffect, &mut Tx)>;

fn run<S: WindowHost>(
    state: &mut S,
    tx: &mut Tx,
    command: CommandId,
    lens: &Lens<S>,
    sink: &Sink<S>,
) {
    let key = S::event_key(tx).to_owned();
    let enabled = state
        .view(Some(key.as_str()))
        .is_some_and(|view| availability(&view, command).is_ok());
    if !enabled {
        return;
    }
    lens(state).close();
    if let Some(effect) = execute(state, tx, command) {
        sink(state, effect, tx);
    }
}

/// Builds the modal palette over the current window.
///
/// `lens` locates the host-owned [`Palette`]; `on_effect` must perform the
/// returned host work (open a shared window, show find/search, run the quit
/// consent flow) and may be a no-op in tests. The host mounts this element
/// only while [`Palette::is_open`] and routes Cmd/Ctrl+Shift+P to
/// [`Palette::open`]. Escape or an outside press closes it, Up/Down move the
/// highlight, and Enter runs the selected row.
pub fn view<S: WindowHost>(
    state: &impl WorkbenchRead,
    palette: &Palette,
    cx: &mut Cx<S>,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut Palette + 'static,
    on_effect: impl Fn(&mut S, CommandEffect, &mut Tx) + 'static,
) -> El {
    let theme = crate::settings_host::applied_theme(state, cx.system_dark());
    let lens: Lens<S> = Rc::new(lens);
    let sink: Sink<S> = Rc::new(on_effect);
    let matches = palette.matches().collect::<Vec<_>>();

    let field = text_input(&palette.query, theme.ui)
        .key(QUERY_KEY)
        .role("textbox")
        .label("Search commands")
        .help("Type a command name, alias or exact ID. Enter runs the first match.")
        .placeholder("Search commands", theme.muted)
        .single_line()
        .input_mode(InputMode::Search)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .autofocus()
        .w_full()
        .min_h(38.0)
        .px(12.0)
        .fill(theme.paper)
        .outline(1.0, 0.0, theme.rule)
        .radius(6.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit({
            let lens = Rc::clone(&lens);
            move |host| lens(host).query_edit()
        })
        .on_input_change({
            let lens = Rc::clone(&lens);
            move |host, _tx| lens(host).refilter()
        })
        .on_submit({
            let lens = Rc::clone(&lens);
            let sink = Rc::clone(&sink);
            move |host, tx| {
                if let Some(command) = lens(host).selected_id() {
                    run(host, tx, command, &lens, &sink);
                }
            }
        });

    let mut list = col()
        .key(LIST_KEY)
        .role("listbox")
        .label("Commands")
        .w_full()
        .max_h(320.0)
        .gap(2.0)
        .scroll(ScrollSpec::default())
        .scroll_anchor();
    if matches.is_empty() {
        list = list.child(no_matches(palette.query.text.trim(), theme));
    } else {
        for (index, spec) in matches.into_iter().enumerate() {
            list = list.child(command_row::<S>(
                state,
                spec,
                palette.selected == index,
                theme,
                Rc::clone(&lens),
                Rc::clone(&sink),
            ));
        }
    }

    col()
        .key(PALETTE_KEY)
        .role("dialog")
        .label("Command palette")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .fill(Color::BLACK.alpha(0.28))
        .modal(true, {
            let lens = Rc::clone(&lens);
            move |host: &mut S| lens(host).close()
        })
        .on_key_preview({
            let lens = Rc::clone(&lens);
            move |host: &mut S, event: &KeyEvent, tx: &mut Tx| match &event.key {
                Key::Up | Key::Down => {
                    let command = {
                        let palette = lens(host);
                        palette.step(event.key == Key::Down);
                        palette.selected_id()
                    };
                    if let Some(command) = command {
                        tx.scroll_into_view(row_key(command));
                    }
                    true
                }
                Key::Escape if !tx.key_repeat() => {
                    lens(host).close();
                    true
                }
                _ => false,
            }
        })
        .child(
            col()
                .key("command-palette-panel")
                .w(560.0)
                .max_h(460.0)
                .px(10.0)
                .py(10.0)
                .gap(8.0)
                .fill(theme.paper)
                .outline(1.0, 0.0, theme.rule)
                .radius(10.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .px(4.0)
                        .child(text("Commands").font(theme.detail).color(theme.muted))
                        .child(
                            text(format!("{} of {}", palette.visible.len(), COMMANDS.len()))
                                .key("command-palette-count")
                                .font(theme.detail)
                                .color(theme.muted),
                        ),
                )
                .child(field)
                .child(el().w_full().h(1.0).fill(theme.rule))
                .child(list),
        )
}

fn command_row<S: WindowHost>(
    state: &impl WorkbenchRead,
    spec: &'static CommandSpec,
    selected: bool,
    theme: WorkbenchTheme,
    lens: Lens<S>,
    sink: Sink<S>,
) -> El {
    let command = spec.command;
    let reason = availability(state, command).err();
    let enabled = reason.is_none();
    let label = reason.map_or_else(
        || spec.title.to_owned(),
        |reason| format!("{}, unavailable: {reason}", spec.title),
    );
    let trailing = reason.map_or_else(
        || spec.shortcut().unwrap_or_default().to_owned(),
        str::to_owned,
    );
    row()
        .key(row_key(command))
        .role("option")
        .label(label)
        .checked(selected)
        .focusable(enabled)
        .disabled(!enabled)
        .w_full()
        .min_h(34.0)
        .px(10.0)
        .gap(12.0)
        .items_center()
        .radius(5.0)
        .fill(if selected {
            theme.hover
        } else {
            Color::TRANSPARENT
        })
        .hover(theme.hover)
        .press(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |host: &mut S, tx| run(host, tx, command, &lens, &sink))
        .child(
            text(spec.title)
                .font(theme.ui)
                .color(if enabled { theme.ink } else { theme.muted })
                .truncate()
                .a11y_hidden(),
        )
        .child(el().grow(1.0).min_w(0.0))
        .child(
            text(trailing)
                .font(theme.detail)
                .color(if enabled { theme.muted } else { theme.error })
                .truncate()
                .a11y_hidden(),
        )
}

fn no_matches(query: &str, theme: WorkbenchTheme) -> El {
    col()
        .key(EMPTY_KEY)
        .role("status")
        .label(format!(
            "No commands match “{query}”. Try a command name, alias or exact ID."
        ))
        .w_full()
        .px(12.0)
        .py(22.0)
        .child(
            text(format!("No commands match “{query}”"))
                .font(theme.ui)
                .color(theme.ink)
                .wrap(),
        )
        .child(
            text("Try a command name, alias or exact ID.")
                .font(theme.detail)
                .color(theme.muted)
                .wrap()
                .a11y_hidden(),
        )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;

    use rune::{ElementInfo, Env, Runtime};
    use tempfile::TempDir;

    use super::*;
    use crate::find::FindPanel;
    use crate::navigation::Navigation;
    use crate::state::{WindowView, WindowViewMut, WorkbenchState};

    fn workspace() -> (TempDir, WorkbenchState) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let state = WorkbenchState::open_for_tests(&root).unwrap();
        (temp, state)
    }

    fn note(temp: &TempDir, contents: &str) {
        fs::write(temp.path().join("workspace/note.md"), contents).unwrap();
    }

    fn ids(palette: &Palette) -> Vec<CommandId> {
        palette.matches().map(|spec| spec.command).collect()
    }

    #[test]
    fn exact_ids_and_cjk_queries_select_the_expected_commands() {
        let mut palette = Palette::default();
        palette.open();
        assert_eq!(ids(&palette), CommandId::ALL);
        for (query, expected) in [
            ("保存", CommandId::Save),
            ("关闭", CommandId::CloseTab),
            ("editor.projection.live", CommandId::LiveProjection),
            ("Find", CommandId::Find),
        ] {
            *palette.query_edit() = TextEdit::new(query);
            palette.refilter();
            assert_eq!(ids(&palette), [expected], "query {query:?}");
        }
        *palette.query_edit() = TextEdit::new("  🙂  ");
        palette.refilter();
        assert_eq!(palette.selected_id(), None);
        palette.step(true);
        *palette.query_edit() = TextEdit::new("window");
        palette.refilter();
        assert_eq!(ids(&palette), [CommandId::NewWindow]);
        palette.open();
        palette.step(true);
        assert_eq!(palette.selected_id(), Some(CommandId::NewWindow));
        palette.step(false);
        assert_eq!(palette.selected_id(), Some(CommandId::Save));
        assert_eq!(CommandId::from_id("EDIT.UNDO"), Some(CommandId::Undo));
        assert_eq!(CommandId::from_id("edit.un"), None);
    }

    #[test]
    fn availability_and_dirty_close_use_the_real_session() {
        let (temp, mut state) = workspace();
        note(&temp, "saved");
        let mut tx = Tx::default();
        assert_eq!(
            availability(&state, CommandId::Find),
            Err(NO_DOCUMENT_REASON)
        );
        assert_eq!(execute(&mut state, &mut tx, CommandId::Save), None);
        assert_eq!(state.status(), None);

        let id = state.open_markdown("note.md").unwrap();
        assert_eq!(
            availability(&state, CommandId::Undo),
            Err(NOTHING_TO_UNDO_REASON)
        );
        assert_eq!(
            execute(&mut state, &mut tx, CommandId::Find),
            Some(CommandEffect::Find)
        );
        assert!(state.insert_text("draft "));
        assert_eq!(
            availability(&state, CommandId::Redo),
            Err(NOTHING_TO_REDO_REASON)
        );
        assert_eq!(execute(&mut state, &mut tx, CommandId::Undo), None);
        assert_eq!(state.document_text(id).as_deref(), Some("saved"));
        assert_eq!(execute(&mut state, &mut tx, CommandId::Redo), None);
        assert_eq!(state.document_text(id).as_deref(), Some("draft saved"));

        // A dirty close is refused by the workbench itself: the tab survives,
        // its shared session is intact, and the usual status explains why.
        assert_eq!(execute(&mut state, &mut tx, CommandId::CloseTab), None);
        assert_eq!(state.tabs().tabs(), &[id]);
        assert!(
            state
                .status()
                .is_some_and(|status| status.starts_with("save changes before closing: note.md"))
        );
        assert_eq!(
            execute(&mut state, &mut tx, CommandId::LiveProjection),
            None
        );
        assert_eq!(state.projection(), Some(ProjectionPolicy::LiveWysiwyg));
        assert_eq!(
            execute(&mut state, &mut tx, CommandId::SourceProjection),
            None
        );
        assert_eq!(state.projection(), Some(ProjectionPolicy::RawSource));
        assert_eq!(execute(&mut state, &mut tx, CommandId::SelectAll), None);
        assert_eq!(state.selected_text().as_deref(), Some("draft saved"));
        assert_eq!(
            execute(&mut state, &mut tx, CommandId::NewWindow),
            Some(CommandEffect::NewWindow)
        );
        assert_eq!(
            execute(&mut state, &mut tx, CommandId::Quit),
            Some(CommandEffect::Quit)
        );

        assert_eq!(execute(&mut state, &mut tx, CommandId::Save), None);
        assert_eq!(state.status(), Some("Saved note.md"));
        assert_eq!(execute(&mut state, &mut tx, CommandId::CloseTab), None);
        assert!(state.tabs().is_empty());
        assert!(state.workspace().document(id).is_none());
    }

    struct Harness {
        workbench: WorkbenchState,
        palette: Palette,
        effects: Vec<CommandEffect>,
    }

    impl WindowHost for Harness {
        fn view(&self, key: Option<&str>) -> Option<WindowView<'_>> {
            self.workbench.view(key)
        }
        fn navigation_mut(&mut self, key: &str) -> Option<&mut Navigation> {
            self.workbench.navigation_mut(key)
        }
        fn find_mut(&mut self, key: &str) -> Option<&mut FindPanel> {
            self.workbench.find_mut(key)
        }
        fn palette_mut(&mut self, _key: &str) -> Option<&mut Palette> {
            Some(&mut self.palette)
        }
        fn search_mut(
            &mut self,
            key: &str,
        ) -> Option<&mut crate::workspace_search::WorkspaceSearch> {
            self.workbench.search_mut(key)
        }
        fn settings_panel_mut(&mut self, key: &str) -> Option<&mut crate::settings::SettingsPanel> {
            self.workbench.settings_panel_mut(key)
        }
        fn command_effect(&mut self, effect: CommandEffect, _tx: &mut Tx) {
            self.effects.push(effect);
        }
        fn route<R>(
            &mut self,
            key: &str,
            operation: impl FnOnce(&mut WindowViewMut<'_>) -> R,
        ) -> Option<R> {
            self.workbench.route(key, operation)
        }
    }

    fn harness_view(state: &Harness, cx: &mut Cx<Harness>) -> El {
        let mut root = col().key("harness-root");
        if state.palette.is_open() {
            root = root.child(view(
                &state.workbench,
                &state.palette,
                cx,
                |state| &mut state.palette,
                |state, effect, _tx| state.effects.push(effect),
            ));
        }
        root
    }

    fn runtime(mut harness: Harness) -> Runtime<Harness> {
        harness.palette.open();
        let mut runtime = Runtime::new(harness, harness_view, (900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime
    }

    fn live(runtime: &Runtime<Harness>, key: &str) -> Option<ElementInfo> {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
    }

    #[test]
    fn runtime_filters_cjk_submits_and_dirty_close_stays_refused() {
        let (temp, mut workbench) = workspace();
        note(&temp, "saved");
        let id = workbench.open_markdown("note.md").unwrap();
        workbench.insert_text("draft ");
        let mut runtime = runtime(Harness {
            workbench,
            palette: Palette::default(),
            effects: Vec::new(),
        });
        runtime.click(QUERY_KEY);
        runtime.key(KeyEvent::from(Key::Text("关闭".to_owned())));
        runtime.frame(1.0 / 60.0);
        assert_eq!(ids(&runtime.state.palette), [CommandId::CloseTab]);
        assert_eq!(
            live(&runtime, &row_key(CommandId::CloseTab)).map(|row| row.role),
            Some("option")
        );
        assert!(live(&runtime, &row_key(CommandId::Save)).is_none());

        runtime.key(KeyEvent::from(Key::Enter));
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.palette.is_open());
        assert_eq!(runtime.state.workbench.tabs().tabs(), &[id]);
        assert!(
            runtime
                .state
                .workbench
                .status()
                .is_some_and(|status| status.starts_with("save changes before closing: note.md"))
        );
        assert!(runtime.state.effects.is_empty());

        runtime.state.palette.open();
        runtime.invalidate();
        runtime.frame(1.0 / 60.0);
        runtime.click(QUERY_KEY);
        runtime.key(KeyEvent::from(Key::Escape));
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.palette.is_open());
        assert!(live(&runtime, QUERY_KEY).is_none());
    }

    #[test]
    fn runtime_rows_emit_host_effects_and_skip_disabled_commands() {
        let (_temp, workbench) = workspace();
        let mut runtime = runtime(Harness {
            workbench,
            palette: Palette::default(),
            effects: Vec::new(),
        });
        runtime.click(&row_key(CommandId::Undo));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.palette.is_open());
        assert!(runtime.state.effects.is_empty());

        runtime.state.palette.open();
        *runtime.state.palette.query_edit() = TextEdit::new("new window");
        runtime.state.palette.refilter();
        runtime.invalidate();
        runtime.frame(1.0 / 60.0);
        runtime.click(QUERY_KEY);
        runtime.key(KeyEvent::from(Key::Enter));
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.palette.is_open());
        assert_eq!(runtime.state.effects, [CommandEffect::NewWindow]);
        assert!(runtime.state.workbench.tabs().is_empty());
    }
}
