//! The read-only Rune workbench view.

use rune::tok::{self, Theme, type_};
use rune::{Color, Cx, El, ScrollSpec, col, row, text};

use crate::state::WorkbenchState;
use pica_workspace::DocumentId;

/// Builds the workbench element tree for the current headless state.
///
/// This first vertical slice deliberately paints plain source text. It does not
/// parse Markdown or provide editing, and the scrolling text is not virtualized.
pub fn view(state: &WorkbenchState, cx: &mut Cx<WorkbenchState>) -> El {
    let theme = tok::theme(cx.system_dark());
    let accent = tok::accent(0, cx.system_dark());
    let active = state.active_document();
    let mut tabs = row()
        .key("document-tabs")
        .role("tablist")
        .label("Open documents")
        .w_full()
        .gap(6.0)
        .scroll_x();

    for (index, &id) in state.tabs().tabs().iter().enumerate() {
        let path = state
            .document_path(id)
            .map_or("Unknown document", |path| path.as_str());
        let title = state
            .document_path(id)
            .map_or("Unknown document", |path| path.file_name());
        let is_active = active == Some(id);
        let tab = row()
            .key(tab_key(id))
            .role("tab")
            .label(path)
            .checked(is_active)
            .position_in_set(index + 1, state.tabs().tabs().len())
            .focusable(true)
            .h(32.0)
            .px(12.0)
            .center_y()
            .radius(6.0)
            .fill(if is_active {
                accent.alpha(0.18)
            } else {
                Color::TRANSPARENT
            })
            .hover(theme.hover)
            .press(theme.press)
            .on_press(move |state: &mut WorkbenchState| {
                state.activate(id);
            })
            .child(
                text(title)
                    .font(type_::LABEL)
                    .color(if is_active { accent } else { theme.text })
                    .a11y_hidden(),
            );
        let close = row()
            .key(close_key(id))
            .role("button")
            .label(format!("Close {path}"))
            .focusable(true)
            .size(28.0, 28.0)
            .center()
            .radius(6.0)
            .hover(theme.hover)
            .press(theme.press)
            .on_press(move |state: &mut WorkbenchState| {
                let _ = state.close(id);
            })
            .child(
                text("×")
                    .font(type_::BODY)
                    .color(theme.text_secondary)
                    .a11y_hidden(),
            );
        tabs = tabs.child(
            row()
                .key(tab_item_key(id))
                .center_y()
                .gap(2.0)
                .child(tab)
                .child(close),
        );
    }

    let content = active.map_or_else(|| empty_state(theme), |id| document_view(state, id, theme));

    col()
        .key("workbench")
        .label("Pica workbench")
        .w_full()
        .h_full()
        .padding(20.0)
        .gap(16.0)
        .fill(theme.bg)
        .child(
            text("Pica RUNEUI")
                .key("app-header")
                .font(type_::LABEL)
                .color(theme.text_secondary),
        )
        .child(tabs)
        .child(content)
}

fn empty_state(theme: Theme) -> El {
    col()
        .key("empty-state")
        .w_full()
        .grow(1.0)
        .center()
        .gap(8.0)
        .child(
            text("No document open")
                .key("empty-title")
                .font(type_::TITLE)
                .color(theme.text),
        )
        .child(
            text("Open a Markdown document from the workspace to read it here.")
                .key("empty-message")
                .font(type_::BODY)
                .color(theme.text_secondary),
        )
}

fn document_view(state: &WorkbenchState, id: DocumentId, theme: Theme) -> El {
    let path = state
        .document_path(id)
        .map_or("Unknown document", |path| path.as_str());
    let revision = state.document_revision(id).map_or_else(
        || "unknown".to_owned(),
        |revision| revision.get().to_string(),
    );
    let contents = state.document_text(id).unwrap_or_default();

    col()
        .key("document")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(12.0)
        .child(
            text(format!("{path} · Revision {revision}"))
                .key("document-metadata")
                .font(type_::LABEL)
                .color(theme.text_secondary),
        )
        .child(
            col()
                .key("document-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .padding(16.0)
                .radius(8.0)
                .fill(theme.card)
                .scroll(ScrollSpec::default())
                .child(
                    text(contents)
                        .key(document_text_key(id))
                        .label(format!("Read-only document: {path}"))
                        .font(type_::BODY.lh(22.0).mono())
                        .color(theme.text)
                        .w_full()
                        .selectable(true),
                ),
        )
}

fn document_key(id: DocumentId) -> String {
    format!("{id:?}")
}

fn tab_item_key(id: DocumentId) -> String {
    format!("tab-item-{}", document_key(id))
}

fn tab_key(id: DocumentId) -> String {
    format!("tab-{}", document_key(id))
}

fn close_key(id: DocumentId) -> String {
    format!("close-{}", document_key(id))
}

fn document_text_key(id: DocumentId) -> String {
    format!("document-text-{}", document_key(id))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rune::{ElementInfo, Env, Runtime};
    use tempfile::TempDir;

    use super::*;

    fn workspace() -> (TempDir, WorkbenchState) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let state = WorkbenchState::open(&root).unwrap();
        (temp, state)
    }

    fn write(temp: &TempDir, relative: &str, contents: &str) {
        let path = temp.path().join("workspace").join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    fn runtime(state: WorkbenchState) -> Runtime<WorkbenchState> {
        let mut runtime = Runtime::new(
            state,
            view,
            (900.0, 600.0),
            Env {
                system_dark: true,
                scale: 1.0,
            },
        );
        runtime.frame(0.0);
        runtime
    }

    fn element(runtime: &Runtime<WorkbenchState>, key: &str) -> ElementInfo {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element {key:?}"))
    }

    fn has_key(runtime: &Runtime<WorkbenchState>, key: &str) -> bool {
        runtime
            .elements()
            .iter()
            .any(|element| element.key.as_deref() == Some(key))
    }

    fn click(runtime: &mut Runtime<WorkbenchState>, key: &str) {
        runtime.click(key);
    }

    fn settle(runtime: &mut Runtime<WorkbenchState>) {
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
    }

    #[test]
    fn empty_workspace_explains_how_to_begin() {
        let (_temp, state) = workspace();
        let runtime = runtime(state);

        assert_eq!(
            element(&runtime, "app-header").text.as_deref(),
            Some("Pica RUNEUI")
        );
        assert_eq!(
            element(&runtime, "empty-title").text.as_deref(),
            Some("No document open")
        );
        assert_eq!(
            element(&runtime, "empty-message").text.as_deref(),
            Some("Open a Markdown document from the workspace to read it here.")
        );
    }

    #[test]
    fn tabs_switch_and_close_through_pointer_events_preserving_unicode_text() {
        let (temp, mut state) = workspace();
        let first_text = "# 第一篇\r\n\r\n你好，Rune！🦀🙂\r\n";
        let second_text = "# Second\n\nNested 中文 🙂\n";
        write(&temp, "第一篇.md", first_text);
        write(&temp, "nested/second.markdown", second_text);
        let first = state.open_markdown("第一篇.md").unwrap();
        let second = state.open_markdown("nested/second.markdown").unwrap();
        let mut runtime = runtime(state);

        assert_eq!(
            element(&runtime, &document_text_key(second))
                .text
                .as_deref(),
            Some(second_text)
        );
        assert_eq!(
            element(&runtime, "document-metadata").text.as_deref(),
            Some("nested/second.markdown · Revision 0")
        );
        assert_eq!(element(&runtime, &tab_key(second)).role, "tab");
        assert_eq!(
            element(&runtime, &close_key(second)).label.as_deref(),
            Some("Close nested/second.markdown")
        );

        click(&mut runtime, &tab_key(first));
        assert_eq!(runtime.state.active_document(), Some(first));
        assert_eq!(
            element(&runtime, &document_text_key(first)).text.as_deref(),
            Some(first_text)
        );
        assert!(has_key(&runtime, &document_text_key(first)));

        click(&mut runtime, &close_key(first));
        assert_eq!(runtime.state.active_document(), Some(second));
        assert!(runtime.find(&tab_key(first)).is_none());
        let closed_tab = element(&runtime, &tab_key(first));
        assert!(closed_tab.exiting && closed_tab.inert);

        // Rune retires removed keyed elements through its default opacity exit.
        // Once that exit lands, the closed tab must leave the presented tree too.
        settle(&mut runtime);
        assert!(
            !has_key(&runtime, &tab_key(first)),
            "closed tab remains after its exit settles: {:?}",
            runtime
                .elements()
                .iter()
                .map(|element| {
                    (
                        element.key.as_deref(),
                        element.exiting,
                        element.inert,
                        element.focused,
                    )
                })
                .collect::<Vec<_>>()
        );
        assert_eq!(
            element(&runtime, &document_text_key(second))
                .text
                .as_deref(),
            Some(second_text)
        );

        click(&mut runtime, &close_key(second));
        assert_eq!(runtime.state.active_document(), None);
        assert!(runtime.state.tabs().is_empty());
        assert_eq!(
            element(&runtime, "empty-title").text.as_deref(),
            Some("No document open")
        );
    }
}
