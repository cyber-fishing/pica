//! Rune-native Markdown navigation backed by the workspace's file listing.
//!
//! The model retains only the quick-open query and a refreshable snapshot of
//! `WorkspaceSession::markdown_files`. Document contents, Markdown parsing and
//! the decision to open a file remain with the existing workspace/session.

use std::rc::Rc;

use pica_workspace::{DocumentId, WorkspacePath};
use rune::{Color, Cx, El, InputMode, ScrollSpec, TextEdit, col, el, row, text, text_input};

#[cfg(test)]
use crate::state::WorkbenchState;
use crate::state::{WorkbenchError, WorkbenchRead};
use crate::theme::{WorkbenchTheme, focus_color};

/// Root key of the navigation rail.
pub const NAVIGATION_KEY: &str = "navigation";
/// Key of the native single-line quick-open text field.
pub const QUICK_OPEN_KEY: &str = "quick-open";
/// Key of the list containing the currently matching files.
pub const FILE_LIST_KEY: &str = "markdown-file-list";
/// Key of the empty-workspace guidance.
pub const EMPTY_WORKSPACE_KEY: &str = "empty-workspace";
/// Key of the no-matching-files guidance.
pub const NO_MATCHES_KEY: &str = "no-matching-files";

/// A stable element key for one workspace-relative file path.
#[must_use]
pub fn file_key(path: &WorkspacePath) -> String {
    format!("navigation-file-{}", path.as_str())
}

/// A stable element key for a file's active-document marker.
#[must_use]
pub fn marker_key(path: &WorkspacePath) -> String {
    format!("navigation-marker-{}", path.as_str())
}

/// Quick-open state and a refreshable view of the workspace's Markdown files.
///
/// Filtering is case-insensitive substring matching over the complete UTF-8
/// workspace-relative path. Whitespace-separated query terms must all match;
/// results retain the path order supplied by the workspace. No file contents
/// are read and no Markdown parser is involved.
pub struct Navigation {
    query: TextEdit,
    files: Vec<WorkspacePath>,
    visible: Vec<usize>,
}

impl Navigation {
    pub(crate) fn new(
        workspace: &pica_workspace::WorkspaceSession,
    ) -> Result<Self, WorkbenchError> {
        let files = workspace.markdown_files()?;
        let visible = (0..files.len()).collect();
        Ok(Self {
            query: TextEdit::default(),
            files,
            visible,
        })
    }

    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self {
            query: TextEdit::default(),
            files: Vec::new(),
            visible: Vec::new(),
        }
    }

    /// Replaces the file snapshot from `WorkspaceSession::markdown_files` and
    /// reapplies the current query without resetting its editing state.
    ///
    /// # Errors
    ///
    /// Returns a workspace error if the Markdown file listing cannot be read.
    #[cfg(test)]
    fn refresh(&mut self, state: &WorkbenchState) -> Result<(), WorkbenchError> {
        self.files = state.workspace().markdown_files()?;
        self.refilter();
        Ok(())
    }

    /// Recomputes matches after the native quick-open field changes.
    ///
    /// The view calls this from Rune's `on_input_change`; hosts changing the
    /// query programmatically should call it as well.
    pub fn refilter(&mut self) {
        let query = self.query.text.trim().to_lowercase();
        if query.is_empty() {
            self.visible = (0..self.files.len()).collect();
            return;
        }
        let terms = query.split_whitespace().collect::<Vec<_>>();
        self.visible = self
            .files
            .iter()
            .enumerate()
            .filter_map(|(index, path)| {
                let path = path.as_str().to_lowercase();
                terms
                    .iter()
                    .all(|term| path.contains(term))
                    .then_some(index)
            })
            .collect();
    }

    /// The current quick-open query as plain text.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query.text
    }

    /// The native short-text model to bind to Rune's `text_input`.
    ///
    /// This is chrome state only, never a document editing buffer.
    pub fn query_edit(&mut self) -> &mut TextEdit {
        &mut self.query
    }

    /// All files in the current workspace snapshot, independent of the query.
    #[must_use]
    pub fn files(&self) -> &[WorkspacePath] {
        &self.files
    }

    /// Matching files in the workspace's original path order.
    pub fn matches(&self) -> impl Iterator<Item = &WorkspacePath> {
        self.visible.iter().map(|&index| &self.files[index])
    }
}

type NavigationLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut Navigation>;
type OpenFile<S> = Rc<dyn Fn(&mut S, &str, &mut rune::Tx) -> Result<DocumentId, WorkbenchError>>;
type ReportError<S> = Rc<dyn Fn(&mut S, WorkbenchError, &mut rune::Tx)>;

/// Builds an accessible Markdown file rail and path-filtered quick-open.
///
/// `navigation_lens` locates the [`Navigation`] inside the runtime state.
/// `open` must call [`WorkbenchState::open_markdown`] (or [`open_markdown`])
/// with the supplied workspace-relative path. Its errors are passed to `report`, which
/// the main shell can connect to its existing status surface. Successful opens
/// return focus to the editor; failed opens leave focus and report the error.
///
/// This generic adapter keeps the module usable by the shell without adding
/// navigation fields to `WorkbenchState` itself.
pub fn view<S: 'static>(
    state: &impl WorkbenchRead,
    navigation: &Navigation,
    cx: &mut Cx<S>,
    navigation_lens: impl for<'a> Fn(&'a mut S) -> &'a mut Navigation + 'static,
    open: impl Fn(&mut S, &str, &mut rune::Tx) -> Result<DocumentId, WorkbenchError> + 'static,
    report: impl Fn(&mut S, WorkbenchError, &mut rune::Tx) + 'static,
) -> El {
    let theme = crate::settings_host::applied_theme(state, cx.system_dark());
    let lens: NavigationLens<S> = Rc::new(navigation_lens);
    let open: OpenFile<S> = Rc::new(open);
    let report: ReportError<S> = Rc::new(report);
    let total = navigation.files().len();
    let matches = navigation.matches().collect::<Vec<_>>();

    let field = text_input(navigation.query_edit_text(), theme.ui)
        .key(QUICK_OPEN_KEY)
        .role("textbox")
        .label("Filter Markdown files by path")
        .help("Type file or folder names. Press Enter to open the first match.")
        .placeholder("Filter by path", theme.muted)
        .single_line()
        .input_mode(InputMode::Search)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .min_h(36.0)
        .px(10.0)
        .fill(theme.paper)
        .outline(1.0, 0.0, theme.rule)
        .radius(4.0)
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
            let open = Rc::clone(&open);
            let report = Rc::clone(&report);
            move |host, tx| {
                let first = lens(host)
                    .matches()
                    .next()
                    .map(|path| path.as_str().to_owned());
                if let Some(path) = first
                    && activate(host, &path, &open, &report, tx)
                {
                    tx.focus(crate::view::EDITOR_KEY, false);
                }
            }
        });

    let mut list = col().key("markdown-file-rows").w_full();
    if navigation.files().is_empty() {
        list = list.child(empty_workspace(theme));
    } else if matches.is_empty() {
        list = list.child(no_matches(navigation.query(), theme));
    } else {
        let count = matches.len();
        for (index, path) in matches.into_iter().enumerate() {
            let active = state
                .active_document()
                .and_then(|id| state.document_path(id))
                == Some(path);
            list = list.child(file_row(
                path,
                active,
                index,
                count,
                theme,
                Rc::clone(&open),
                Rc::clone(&report),
            ));
        }
    }

    col()
        .key(NAVIGATION_KEY)
        .role("region")
        .label("Markdown file navigation")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(theme.canvas)
        .child(
            row()
                .w_full()
                .px(14.0)
                .pt(14.0)
                .pb(10.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(text("Files").font(theme.ui).color(theme.ink))
                .child(
                    text(format!("{} of {total}", navigation.visible.len()))
                        .key("markdown-file-count")
                        .font(theme.detail)
                        .color(theme.muted)
                        .label(format!(
                            "{} matching files out of {total}",
                            navigation.visible.len()
                        )),
                ),
        )
        .child(row().w_full().px(14.0).pb(12.0).child(field))
        .child(el().w_full().h(1.0).fill(theme.rule))
        .child(
            col()
                .key(FILE_LIST_KEY)
                .role("listbox")
                .label("Markdown files")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(8.0)
                .py(8.0)
                .scroll(ScrollSpec::default())
                .scroll_anchor()
                .child(list),
        )
}

impl Navigation {
    fn query_edit_text(&self) -> &TextEdit {
        &self.query
    }
}

fn activate<S>(
    host: &mut S,
    path: &str,
    open: &OpenFile<S>,
    report: &ReportError<S>,
    tx: &mut rune::Tx,
) -> bool {
    match open(host, path, tx) {
        Ok(_) => true,
        Err(error) => {
            report(host, error, tx);
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn file_row<S: 'static>(
    path: &WorkspacePath,
    active: bool,
    index: usize,
    count: usize,
    theme: WorkbenchTheme,
    open: OpenFile<S>,
    report: ReportError<S>,
) -> El {
    let relative = path.as_str();
    let open_path = relative.to_owned();
    let folder = path.parent().map_or_else(
        || "Workspace".to_owned(),
        |parent| parent.as_str().to_owned(),
    );
    row()
        .key(file_key(path))
        .role("option")
        .label(if active {
            format!("{relative}, active document")
        } else {
            format!("Open {relative}")
        })
        .checked(active)
        .position_in_set(index + 1, count)
        .focusable(true)
        .w_full()
        .min_h(52.0)
        .px(10.0)
        .gap(10.0)
        .items_center()
        .radius(4.0)
        .fill(if active {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .hover(theme.hover)
        .press(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |host, tx| {
            if activate(host, &open_path, &open, &report, tx) {
                tx.focus(crate::view::EDITOR_KEY, false);
            }
        })
        .child(
            el().key(marker_key(path))
                .size(3.0, 22.0)
                .radius(1.5)
                .fill(if active {
                    theme.accent
                } else {
                    Color::TRANSPARENT
                })
                .label(if active {
                    "Active document"
                } else {
                    "Not the active document"
                })
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(path.file_name())
                        .font(theme.ui)
                        .color(if active { theme.ink } else { theme.muted })
                        .truncate()
                        .a11y_hidden(),
                )
                .child(
                    text(folder)
                        .font(theme.detail)
                        .color(theme.muted)
                        .truncate()
                        .a11y_hidden(),
                ),
        )
}

fn empty_workspace(theme: WorkbenchTheme) -> El {
    col()
        .key(EMPTY_WORKSPACE_KEY)
        .role("status")
        .label("No Markdown files yet. Add a .md or .markdown file to this workspace.")
        .w_full()
        .px(12.0)
        .py(22.0)
        .gap(8.0)
        .child(
            text("No Markdown files yet")
                .font(theme.ui)
                .color(theme.ink)
                .wrap()
                .a11y_hidden(),
        )
        .child(
            text("Add a .md or .markdown file to this workspace, then refresh the file list.")
                .font(theme.detail)
                .color(theme.muted)
                .wrap()
                .a11y_hidden(),
        )
}

fn no_matches(query: &str, theme: WorkbenchTheme) -> El {
    let title = format!("No files match “{}”", query.trim());
    col()
        .key(NO_MATCHES_KEY)
        .role("status")
        .label(format!("{title}. Try another path or clear the filter."))
        .w_full()
        .px(12.0)
        .py(22.0)
        .gap(8.0)
        .child(
            text(title)
                .font(theme.ui)
                .color(theme.ink)
                .wrap()
                .a11y_hidden(),
        )
        .child(
            text("Try a file or folder name, or clear the filter.")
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

    use rune::{ElementInfo, Env, Key, KeyEvent, Runtime};
    use tempfile::TempDir;

    use super::*;

    struct NavigationApp {
        workbench: WorkbenchState,
        navigation: Navigation,
        error: Option<String>,
    }

    fn workspace() -> (TempDir, WorkbenchState) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let state = WorkbenchState::open_for_tests(&root).unwrap();
        (temp, state)
    }

    fn write(temp: &TempDir, relative: &str) {
        let path = temp.path().join("workspace").join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, "# 测试 🙂\r\n").unwrap();
    }

    fn app(state: WorkbenchState) -> NavigationApp {
        let navigation = Navigation {
            query: TextEdit::default(),
            files: state.workspace().markdown_files().unwrap(),
            visible: Vec::new(),
        };
        let mut navigation = navigation;
        navigation.refilter();
        NavigationApp {
            workbench: state,
            navigation,
            error: None,
        }
    }

    fn app_view(state: &NavigationApp, cx: &mut Cx<NavigationApp>) -> El {
        view(
            &state.workbench,
            &state.navigation,
            cx,
            |state| &mut state.navigation,
            |state, path, _tx| state.workbench.open_markdown(path),
            |state, error, _tx| state.error = Some(error.to_string()),
        )
    }

    fn runtime(state: WorkbenchState) -> Runtime<NavigationApp> {
        let mut runtime = Runtime::new(app(state), app_view, (320.0, 640.0), Env::new(false, 1.0));
        runtime.frame(0.0);
        runtime
    }

    fn element(runtime: &Runtime<NavigationApp>, key: &str) -> ElementInfo {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
            .unwrap_or_else(|| panic!("missing element {key:?}"))
    }

    fn paths(navigation: &Navigation) -> Vec<&str> {
        navigation.matches().map(WorkspacePath::as_str).collect()
    }

    #[test]
    fn path_filter_preserves_cjk_emoji_and_workspace_order() {
        let (temp, state) = workspace();
        write(&temp, "笔记/旅程 🙂.md");
        write(&temp, "笔记/其他.markdown");
        write(&temp, "notes/🙂 roadmap.md");
        let mut navigation = Navigation::empty();
        navigation.refresh(&state).unwrap();
        assert_eq!(
            paths(&navigation),
            [
                "notes/🙂 roadmap.md",
                "笔记/其他.markdown",
                "笔记/旅程 🙂.md"
            ]
        );

        *navigation.query_edit() = TextEdit::new("旅程 🙂");
        navigation.refilter();
        assert_eq!(navigation.query(), "旅程 🙂");
        assert_eq!(paths(&navigation), ["笔记/旅程 🙂.md"]);

        *navigation.query_edit() = TextEdit::new("笔记");
        navigation.refilter();
        assert_eq!(
            paths(&navigation),
            ["笔记/其他.markdown", "笔记/旅程 🙂.md"]
        );

        *navigation.query_edit() = TextEdit::new("ROADMAP");
        navigation.refilter();
        assert_eq!(paths(&navigation), ["notes/🙂 roadmap.md"]);

        *navigation.query_edit() = TextEdit::new("不存在 🦀");
        navigation.refilter();
        assert!(navigation.matches().next().is_none());

        *navigation.query_edit() = TextEdit::new("  🙂  ");
        navigation.refilter();
        assert_eq!(
            paths(&navigation),
            ["notes/🙂 roadmap.md", "笔记/旅程 🙂.md"]
        );
    }

    #[test]
    fn empty_and_no_match_states_explain_the_next_action() {
        let (_temp, state) = workspace();
        let empty_runtime = runtime(state);
        assert_eq!(element(&empty_runtime, NAVIGATION_KEY).role, "region");
        assert_eq!(
            element(&empty_runtime, EMPTY_WORKSPACE_KEY)
                .label
                .as_deref(),
            Some("No Markdown files yet. Add a .md or .markdown file to this workspace.")
        );

        let (temp, state) = workspace();
        write(&temp, "present.md");
        let mut runtime = runtime(state);
        *runtime.state.navigation.query_edit() = TextEdit::new("missing 🙂");
        runtime.state.navigation.refilter();
        runtime.invalidate();
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            element(&runtime, NO_MATCHES_KEY).label.as_deref(),
            Some("No files match “missing 🙂”. Try another path or clear the filter.")
        );
    }

    #[test]
    fn active_marker_and_clicks_use_real_workspace_paths() {
        let (temp, mut state) = workspace();
        write(&temp, "第一篇.md");
        write(&temp, "nested/🙂.markdown");
        let first = state.open_markdown("第一篇.md").unwrap();
        let second_path = state.workspace().resolve("nested/🙂.markdown").unwrap();
        let first_path = state.document_path(first).unwrap().clone();
        let mut runtime = runtime(state);

        let first_row = element(&runtime, &file_key(&first_path));
        assert_eq!(first_row.role, "option");
        assert_eq!(
            first_row.label.as_deref(),
            Some("第一篇.md, active document")
        );
        assert_eq!(
            element(&runtime, &marker_key(&first_path)).label.as_deref(),
            Some("Active document")
        );
        assert_eq!(
            element(&runtime, &marker_key(&second_path))
                .label
                .as_deref(),
            Some("Not the active document")
        );

        runtime.click(&file_key(&second_path));
        let active = runtime.state.workbench.active_document().unwrap();
        assert_eq!(
            runtime.state.workbench.document_path(active),
            Some(&second_path)
        );
        assert_eq!(runtime.state.error, None);
        assert_eq!(
            element(&runtime, &marker_key(&second_path))
                .label
                .as_deref(),
            Some("Active document")
        );
        assert_eq!(
            element(&runtime, &marker_key(&first_path)).label.as_deref(),
            Some("Not the active document")
        );

        runtime.click(&file_key(&first_path));
        assert_eq!(runtime.state.workbench.active_document(), Some(first));
        assert_eq!(runtime.state.workbench.tabs().tabs(), &[first, active]);
    }

    #[test]
    fn native_filter_enter_opens_the_first_unicode_match() {
        let (temp, state) = workspace();
        write(&temp, "notes/english.md");
        write(&temp, "笔记/旅程 🙂.md");
        let mut runtime = runtime(state);

        runtime.click(QUICK_OPEN_KEY);
        runtime.key(KeyEvent::from(Key::Text("旅程 🙂".to_owned())));
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.navigation.query(), "旅程 🙂");
        assert_eq!(paths(&runtime.state.navigation), ["笔记/旅程 🙂.md"]);
        assert_eq!(
            element(&runtime, "markdown-file-count").text.as_deref(),
            Some("1 of 2")
        );

        runtime.key(KeyEvent::from(Key::Enter));
        runtime.frame(1.0 / 60.0);
        let active = runtime.state.workbench.active_document().unwrap();
        assert_eq!(
            runtime
                .state
                .workbench
                .document_path(active)
                .map(WorkspacePath::as_str),
            Some("笔记/旅程 🙂.md")
        );
        assert_eq!(runtime.state.error, None);
    }

    #[test]
    fn click_returns_open_errors_to_the_host() {
        let (temp, state) = workspace();
        write(&temp, "deleted.md");
        let path = state.workspace().resolve("deleted.md").unwrap();
        let mut runtime = runtime(state);
        fs::remove_file(temp.path().join("workspace/deleted.md")).unwrap();

        runtime.click(&file_key(&path));
        assert_eq!(runtime.state.workbench.active_document(), None);
        assert!(
            runtime
                .state
                .error
                .as_deref()
                .is_some_and(|error| error.contains("deleted.md"))
        );

        let result = runtime.state.workbench.open_markdown("deleted.md");
        assert!(result.is_err());
    }
}
