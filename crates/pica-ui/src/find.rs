//! Rune-native find and replace for the workbench.
//!
//! Matching, replacement and match bookkeeping are `pica_editor::FindState`'s:
//! every match is a UTF-8 `Range<BufferOffset>` over the one shared `Rope`, so
//! CJK, emoji and CRLF text need no copying, normalization or a second parser.
//! Rune's `TextEdit` is used only for the query and replacement chrome fields;
//! it never holds document text.
//!
//! [`FindPanel`] is per Rune window (like [`crate::files_panel::FilesPanel`]).
//! It stores the chrome queries, their options, a derived match-count snapshot
//! and the last compile error. The live matches stay in the pane's `FindState`
//! on the `DocumentSession`.
//!
//! # Host integration
//!
//! The host owns registration (`mod find;` in `lib.rs`, which this module does
//! not edit), one `FindPanel` per window, and the callbacks that reach the
//! active document:
//!
//! 1. Add `find: FindPanel` to the per-window state (`WindowState`) and
//!    return it from a lens such as
//!    `|state: &mut WorkbenchState| &mut state.window_mut(key).find`.
//! 2. Render, only while `panel.is_open()`, near the document header:
//!
//!    ```ignore
//!    find::view(
//!        panel,
//!        crate::settings_host::applied_theme(&view, cx.system_dark()),
//!        lens,
//!        find::FindActions::new(next, previous, replace, replace_all, search, close),
//!    );
//!    ```
//!
//! 3. Route open/close from keys: `Cmd/Ctrl+F` calls `panel.open()` then
//!    `tx.focus(find::QUERY_KEY, false)`; closing calls `panel.close()` then
//!    `tx.focus(crate::view::EDITOR_KEY, false)`.
//!
//! The host callbacks must:
//!
//! * `search`: take the active document and this window's pane, then call
//!   [`FindPanel::search`] with `document.text()`, `document.revision()` and
//!   the primary caret. When it returns a range, select it with
//!   [`crate::state::WindowViewMut::select_buffer_range`] and reveal it with
//!   `tx.scroll_into_view(crate::view::EDITOR_CARET)`.
//! * `next` / `previous`: pass the primary selection's end (for next) or start
//!   (for previous) to [`FindPanel::next`] / [`FindPanel::previous`] and select
//!   and reveal a returned range the same way.
//! * `replace` / `replace_all`: call [`FindPanel::replace`] /
//!   [`FindPanel::replace_all`], commit the returned [`FindEdit`] transaction
//!   with `DocumentSession::commit(Some(pane), &edit.transaction,
//!   Some(edit.revision), timestamp)`, then search again and select the next
//!   match. Both are one undo step in the shared history.
//! * `close`: call [`FindPanel::close`], then `tx.focus(crate::view::EDITOR_KEY,
//!   false)`. Opening calls [`FindPanel::open`] and
//!   `tx.focus(find::QUERY_KEY, false)`.
//!
//! Mutations apply to the one `Rope` through a `Transaction`; the pane's
//! Markdown CST is updated by the existing `DocumentSession` commit, and no
//! second buffer or parser is involved.
//!
//! Matches are guarded by revision: before any use, the model re-searches when
//! the pane's `FindState::searched_revision` is not the document's current
//! revision, so a stale byte offset is never selected or replaced.
//!
//! IME: Rune keeps preedit out of `TextEdit::text`, and mid-composition Enter
//! and Escape are handled by the input method before `on_input_key`, so a query
//! is only ever searched once its characters are committed.

use std::ops::Range;
use std::rc::Rc;

use pica_buffer::{BufferOffset, Revision, Rope, Transaction};
use pica_editor::{FindOptions, FindState, PaneState};
use rune::{Color, El, InputMode, TextEdit, col, el, icon, row, text, text_input};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, glyphs};

use crate::theme::{WorkbenchTheme, focus_color};

/// Root key of the find panel.
pub const FIND_PANEL_KEY: &str = "find";
/// Key of the native find query field.
pub const QUERY_KEY: &str = "find-query";
/// Key of the native replacement field.
pub const REPLACEMENT_KEY: &str = "find-replacement";
/// Key of the match-count and error status line.
pub const STATUS_KEY: &str = "find-status";
/// Key of the previous-match button.
pub const PREVIOUS_KEY: &str = "find-previous";
/// Key of the next-match button.
pub const NEXT_KEY: &str = "find-next";
/// Key of the case-sensitive toggle.
pub const CASE_KEY: &str = "find-case";
/// Key of the whole-word toggle.
pub const WORD_KEY: &str = "find-whole-word";
/// Key of the regular-expression toggle.
pub const REGEX_KEY: &str = "find-regex";
/// Key of the replace-active-match button.
pub const REPLACE_KEY: &str = "find-replace";
/// Key of the replace-all button.
pub const REPLACE_ALL_KEY: &str = "find-replace-all";
/// Key of the close button.
pub const CLOSE_KEY: &str = "find-close";

/// A transaction produced by replace, and the revision it is valid for.
///
/// The host commits it with `expected_revision = Some(revision)` so a
/// concurrent edit cannot apply the replacement to moved bytes.
pub struct FindEdit {
    /// The replacement edits, already validated against the current text.
    pub transaction: Transaction,
    /// The document revision the transaction was built against.
    pub revision: Revision,
}

/// A find movement dispatched by the query field or match buttons.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FindStep {
    /// Select the first match at or after the caret.
    Search,
    /// Select the next match after the selection.
    Next,
    /// Select the previous match before the selection.
    Previous,
}

/// Find and replace state for one Rune window.
///
/// The query and replacement are chrome-only `TextEdit`s. Document text and
/// matches remain in the pane's `FindState`; `total` and `active` here are a
/// derived snapshot for painting the match counter.
#[derive(Default)]
pub struct FindPanel {
    visible: bool,
    query: TextEdit,
    replacement: TextEdit,
    options: FindOptions,
    error: Option<String>,
    total: usize,
    active: Option<usize>,
}

impl FindPanel {
    /// Creates a closed panel with an empty query.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Shows the panel, keeping the previous query and options.
    pub fn open(&mut self) {
        self.visible = true;
    }

    /// Hides the panel and drops a stale compile error. Matches stay in the
    /// pane's `FindState` until the next search.
    pub fn close(&mut self) {
        self.visible = false;
        self.error = None;
    }

    /// Whether the host should render [`view`] this frame.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.visible
    }

    #[cfg(test)]
    /// The query exactly as typed; whitespace is significant.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query.text
    }

    /// The native model to bind to the query `text_input`.
    pub fn query_edit(&mut self) -> &mut TextEdit {
        &mut self.query
    }

    /// The native model to bind to the replacement `text_input`.
    pub fn replacement_edit(&mut self) -> &mut TextEdit {
        &mut self.replacement
    }

    /// The matching options.
    #[must_use]
    pub fn options(&self) -> FindOptions {
        self.options
    }

    /// The last query compile error, if the current query is invalid.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    /// Number of matches in the snapshot the last model call produced.
    #[must_use]
    pub fn total(&self) -> usize {
        self.total
    }

    #[cfg(test)]
    /// One-based index of the active match, or `None` before navigation.
    #[must_use]
    pub fn active(&self) -> Option<usize> {
        self.active
    }

    /// Enables or disables case-sensitive matching and returns the new value.
    pub fn toggle_case_sensitive(&mut self) -> bool {
        self.options.case_sensitive = !self.options.case_sensitive;
        self.options.case_sensitive
    }

    /// Enables or disables whole-word matching and returns the new value.
    pub fn toggle_whole_word(&mut self) -> bool {
        self.options.whole_word = !self.options.whole_word;
        self.options.whole_word
    }

    /// Enables or disables regular-expression matching and returns the new
    /// value.
    pub fn toggle_regex(&mut self) -> bool {
        self.options.regex = !self.options.regex;
        self.options.regex
    }

    /// The counter or error shown next to the query.
    #[must_use]
    pub fn status_text(&self) -> String {
        if let Some(error) = &self.error {
            return error.clone();
        }
        if self.query.text.is_empty() {
            return crate::i18n::tr("find.type_to_find");
        }
        match (self.total, self.active) {
            (0, _) => crate::i18n::tr("find.no_results"),
            (total, Some(active)) => crate::i18n::text(
                "find.of_total",
                &[
                    ("active".to_owned(), active.to_string()),
                    ("total".to_owned(), total.to_string()),
                ],
                &format!("{active} of {total}"),
            ),
            (total, None) => crate::i18n::text(
                "find.found",
                &[("total".to_owned(), total.to_string())],
                &format!("{total} found"),
            ),
        }
    }

    /// Searches for the current query and activates the first match at or
    /// after `caret` (wrapping to the document start), returning its range for
    /// the host to select and reveal.
    ///
    /// This re-scans whenever the pane's matches are not current for
    /// `revision` or were produced by another query. On an invalid regex the
    /// error is kept in [`FindPanel::error`], the previous matches stay in the
    /// pane, and `None` is returned. An empty query clears the matches.
    pub fn search(
        &mut self,
        pane: &mut PaneState,
        text: &Rope,
        revision: Revision,
        caret: BufferOffset,
    ) -> Option<Range<BufferOffset>> {
        self.refresh_matches(pane, text, revision);
        if self.error.is_some() {
            return None;
        }
        let find = pane.find_mut();
        let range = find.select_next(caret);
        self.sync_counts(find);
        range
    }

    /// Activates the match starting at or after `from` (wrapping), searching
    /// again first when the matches are stale. The host passes the primary
    /// selection's end so repeated calls advance.
    pub fn next(
        &mut self,
        pane: &mut PaneState,
        text: &Rope,
        revision: Revision,
        from: BufferOffset,
    ) -> Option<Range<BufferOffset>> {
        if self.is_stale(pane, revision) {
            self.refresh_matches(pane, text, revision);
        }
        if self.error.is_some() {
            return None;
        }
        let find = pane.find_mut();
        let range = find.select_next(from);
        self.sync_counts(find);
        range
    }

    /// Activates the last match ending at or before `from` (wrapping),
    /// searching again first when the matches are stale. The host passes the
    /// primary selection's start.
    pub fn previous(
        &mut self,
        pane: &mut PaneState,
        text: &Rope,
        revision: Revision,
        from: BufferOffset,
    ) -> Option<Range<BufferOffset>> {
        if self.is_stale(pane, revision) {
            self.refresh_matches(pane, text, revision);
        }
        if self.error.is_some() {
            return None;
        }
        let find = pane.find_mut();
        let range = find.select_previous(from);
        self.sync_counts(find);
        range
    }

    /// Builds a transaction replacing the active match (activating the first
    /// one when none is active), or `None` when the current query has no match
    /// or does not compile.
    ///
    /// The transaction is valid for the `revision` argument; the host commits
    /// it with that revision as `expected_revision`.
    pub fn replace(
        &mut self,
        pane: &mut PaneState,
        text: &Rope,
        revision: Revision,
    ) -> Option<FindEdit> {
        if self.is_stale(pane, revision) {
            self.refresh_matches(pane, text, revision);
        }
        if self.error.is_some() {
            return None;
        }
        let replacement = self.replacement.text.clone();
        let find = pane.find_mut();
        if find.active().is_none() {
            find.select_next(BufferOffset::ZERO);
        }
        let transaction = find.replace_active(text, &replacement);
        self.sync_counts(find);
        transaction.map(|transaction| FindEdit {
            transaction,
            revision,
        })
    }

    /// Builds ONE transaction replacing every current match, or `None` when
    /// there is nothing to replace or the query does not compile. The host
    /// commits it as a single undo step with `expected_revision = revision`.
    pub fn replace_all(
        &mut self,
        pane: &mut PaneState,
        text: &Rope,
        revision: Revision,
    ) -> Option<FindEdit> {
        if self.is_stale(pane, revision) {
            self.refresh_matches(pane, text, revision);
        }
        if self.error.is_some() {
            return None;
        }
        let replacement = self.replacement.text.clone();
        let find = pane.find_mut();
        let transaction = find.replace_all(text, &replacement);
        self.sync_counts(find);
        transaction.map(|transaction| FindEdit {
            transaction,
            revision,
        })
    }

    /// Whether the pane's matches were produced by another query or another
    /// text revision.
    fn is_stale(&self, pane: &PaneState, revision: Revision) -> bool {
        let find = pane.find();
        find.query() != self.query.text || find.searched_revision() != Some(revision)
    }

    /// Compiles the query and installs freshly scanned matches without
    /// changing the active match.
    fn refresh_matches(&mut self, pane: &mut PaneState, text: &Rope, revision: Revision) {
        let query = self.query.text.clone();
        let options = self.options;
        let find = pane.find_mut();
        self.error = None;
        if query.is_empty() {
            if let Err(error) = find.set_query("", options) {
                self.error = Some(error.to_string());
            }
            find.search(text, revision);
        } else {
            match find.begin_query(&query, options) {
                Ok(job) => {
                    let matches = job.scan(text, || false).unwrap_or_default();
                    find.publish(matches, revision);
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        self.sync_counts(find);
    }

    fn sync_counts(&mut self, find: &FindState) {
        self.total = find.matches().len();
        self.active = find.active().map(|index| index + 1);
    }
}

type FindLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut FindPanel>;
type Action<S> = Rc<dyn Fn(&mut S, &mut rune::Tx)>;

/// The host callbacks the find panel dispatches to, one per user action.
///
/// Every callback receives the runtime state and the event's `Tx`; a state
/// shared by several Rune windows routes with
/// `S::event_key(tx)` exactly like the navigation rail.
pub struct FindActions<S> {
    next: Action<S>,
    previous: Action<S>,
    replace: Action<S>,
    replace_all: Action<S>,
    search: Action<S>,
    close: Action<S>,
}

impl<S: 'static> FindActions<S> {
    /// Builds the callback set from the six host operations documented at the
    /// module level: next, previous, replace, replace all, search, close.
    pub fn new(
        next: impl Fn(&mut S, &mut rune::Tx) + 'static,
        previous: impl Fn(&mut S, &mut rune::Tx) + 'static,
        replace: impl Fn(&mut S, &mut rune::Tx) + 'static,
        replace_all: impl Fn(&mut S, &mut rune::Tx) + 'static,
        search: impl Fn(&mut S, &mut rune::Tx) + 'static,
        close: impl Fn(&mut S, &mut rune::Tx) + 'static,
    ) -> Self {
        Self {
            next: Rc::new(next),
            previous: Rc::new(previous),
            replace: Rc::new(replace),
            replace_all: Rc::new(replace_all),
            search: Rc::new(search),
            close: Rc::new(close),
        }
    }
}

/// Builds the find and replace rows.
///
/// `lens` selects the panel of the Rune window that emitted an event; render
/// this element only while [`FindPanel::is_open`] is true. `theme` comes from
/// the host ([`crate::settings_host::applied_theme`]), so the panel follows a
/// settings theme preview like every other surface.
///
/// Keys: Enter in the query finds the next match, Shift+Enter the previous
/// one; Enter in the replacement field replaces the active match and
/// Shift+Enter replaces all. Escape closes the panel from either field; an
/// input method's own Escape and Enter are delivered to the IME first.
pub fn view<S: 'static>(
    panel: &FindPanel,
    theme: WorkbenchTheme,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut FindPanel + 'static,
    actions: FindActions<S>,
) -> El {
    let lens: FindLens<S> = Rc::new(lens);
    let next = Rc::clone(&actions.next);
    let previous = Rc::clone(&actions.previous);
    let replace = Rc::clone(&actions.replace);
    let replace_all = Rc::clone(&actions.replace_all);
    let search = Rc::clone(&actions.search);
    let close = Rc::clone(&actions.close);

    let kit = theme.kit();
    let query_input = text_input(&panel.query, theme.ui)
        .key(QUERY_KEY)
        .role("textbox")
        .label(crate::i18n::tr("find.placeholder_find"))
        .help(crate::i18n::tr("find.next"))
        .placeholder(crate::i18n::tr("find.placeholder_find_doc"), theme.muted)
        .single_line()
        .input_mode(InputMode::Search)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .autofocus()
        .grow(1.0)
        .min_w(0.0)
        .py(5.0)
        .on_edit({
            let lens = Rc::clone(&lens);
            move |host| lens(host).query_edit()
        })
        .on_input_change({
            let search = Rc::clone(&search);
            move |host, tx| search(host, tx)
        })
        .on_input_key({
            let previous = Rc::clone(&previous);
            let close = Rc::clone(&close);
            move |host, event: &rune::KeyEvent, tx| match &event.key {
                _ if matches!(&event.key, rune::Key::Escape) => {
                    close(host, tx);
                    true
                }
                rune::Key::Enter if event.mods.shift => {
                    previous(host, tx);
                    true
                }
                _ => false,
            }
        })
        .on_submit({
            let next = Rc::clone(&next);
            move |host, tx| next(host, tx)
        });
    let query = row()
        .grow(1.0)
        .min_w(0.0)
        .h(30.0)
        .px(9.0)
        .gap(6.0)
        .items_center()
        .radius(6.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
        .child(icon(&glyphs::SEARCH, 13.0).color(theme.muted).a11y_hidden())
        .child(query_input);

    let replacement_input = text_input(&panel.replacement, theme.ui)
        .key(REPLACEMENT_KEY)
        .role("textbox")
        .label(crate::i18n::tr("find.placeholder_replace"))
        .help(crate::i18n::tr("find.replace_tooltip"))
        .placeholder(
            crate::i18n::tr("find.placeholder_replace_with"),
            theme.muted,
        )
        .single_line()
        .input_mode(InputMode::Text)
        .spellcheck(!panel.options.regex)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .grow(1.0)
        .min_w(0.0)
        .py(5.0)
        .on_edit({
            let lens = Rc::clone(&lens);
            move |host| lens(host).replacement_edit()
        })
        .on_input_key({
            let replace_all = Rc::clone(&replace_all);
            let close = Rc::clone(&close);
            move |host, event: &rune::KeyEvent, tx| match &event.key {
                _ if matches!(&event.key, rune::Key::Escape) => {
                    close(host, tx);
                    true
                }
                rune::Key::Enter if event.mods.shift => {
                    replace_all(host, tx);
                    true
                }
                _ => false,
            }
        })
        .on_submit({
            let replace = Rc::clone(&replace);
            move |host, tx| replace(host, tx)
        });
    let replacement = row()
        .grow(1.0)
        .min_w(0.0)
        .h(30.0)
        .px(9.0)
        .items_center()
        .radius(6.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
        .child(replacement_input);

    let status = panel.status_text();
    let status_color = if panel.error().is_some() {
        theme.error
    } else {
        theme.muted
    };
    let options = panel.options();

    let find_row = row()
        .w_full()
        .items_center()
        .gap(5.0)
        .child(query)
        .child(
            text(status.clone())
                .key(STATUS_KEY)
                .role("status")
                .label(status)
                .font(theme.detail)
                .color(status_color)
                .px(4.0)
                .a11y_hidden(),
        )
        .child(
            IconButton::new(&glyphs::CHEVRON_UP)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label(crate::i18n::tr("find.previous"))
                .on_press_tx(move |host, tx| previous(host, tx))
                .build(&kit)
                .key(PREVIOUS_KEY),
        )
        .child(
            IconButton::new(&glyphs::CHEVRON_DOWN)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label(crate::i18n::tr("find.next"))
                .on_press_tx(move |host, tx| next(host, tx))
                .build(&kit)
                .key(NEXT_KEY),
        )
        .child(el().w(1.0).h(16.0).mx(2.0).fill(theme.rule).a11y_hidden())
        .child(toggle_button::<S>(
            CASE_KEY,
            "Aa",
            crate::i18n::tr("find.case"),
            options.case_sensitive,
            theme,
            Rc::clone(&lens),
            Rc::clone(&search),
            FindPanel::toggle_case_sensitive,
        ))
        .child(toggle_button::<S>(
            WORD_KEY,
            "Ab",
            crate::i18n::tr("find.whole_word"),
            options.whole_word,
            theme,
            Rc::clone(&lens),
            Rc::clone(&search),
            FindPanel::toggle_whole_word,
        ))
        .child(toggle_button::<S>(
            REGEX_KEY,
            ".*",
            crate::i18n::tr("find.regex"),
            options.regex,
            theme,
            Rc::clone(&lens),
            Rc::clone(&search),
            FindPanel::toggle_regex,
        ))
        .child(
            IconButton::new(&glyphs::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label(crate::i18n::tr("find.close"))
                .on_press_tx(move |host, tx| close(host, tx))
                .build(&kit)
                .key(CLOSE_KEY),
        );

    let replace_row = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(replacement)
        .child(
            Button::new(crate::i18n::tr("find.replace"))
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .help(crate::i18n::tr("find.replace_tooltip"))
                .on_press_tx(move |host, tx| replace(host, tx))
                .build(&kit)
                .key(REPLACE_KEY),
        )
        .child(
            Button::new(crate::i18n::tr("find.replace_all_label"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help(crate::i18n::tr("find.replace_all_tooltip"))
                .on_press_tx(move |host, tx| replace_all(host, tx))
                .build(&kit)
                .key(REPLACE_ALL_KEY),
        );

    row()
        .key(FIND_PANEL_KEY)
        .role("search")
        .label("Find and replace in the active document")
        .w_full()
        .px(20.0)
        .py(8.0)
        .justify_center()
        .fill(theme.canvas)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            col()
                .w_full()
                .max_w(720.0)
                .gap(6.0)
                .child(find_row)
                .child(replace_row),
        )
}

#[allow(clippy::too_many_arguments)]
fn toggle_button<S: 'static>(
    key: &'static str,
    glyph: &'static str,
    name: String,
    checked: bool,
    theme: WorkbenchTheme,
    lens: FindLens<S>,
    search: Action<S>,
    toggle: fn(&mut FindPanel) -> bool,
) -> El {
    let description = format!("{name}, {}", if checked { "on" } else { "off" });
    row()
        .key(key)
        .role("button")
        .label(description)
        .checked(checked)
        .focusable(true)
        .size(26.0, 26.0)
        .center()
        .radius(5.0)
        .fill(if checked {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if checked {
                theme.accent.alpha(0.45)
            } else {
                Color::TRANSPARENT
            },
        )
        .hover(theme.hover)
        .press(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |host, tx| {
            toggle(lens(host));
            search(host, tx);
        })
        .child(
            text(glyph)
                .font(theme.detail)
                .color(if checked { theme.accent } else { theme.muted })
                .a11y_hidden(),
        )
}

#[cfg(test)]
#[path = "find_tests.rs"]
mod tests;
