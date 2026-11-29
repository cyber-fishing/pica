//! The registered-action command palette. Files belong to Quick Open; every
//! row here is resolved from the closed ActionRegistry.

mod model;

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    HighlightStyle, InteractiveElement, IntoElement, KeyBinding, ParentElement, Render,
    ScrollHandle, StatefulInteractiveElement, Styled, StyledText, Subscription, Window, div, px,
};

use crate::action_registry::ResolvedAction;
use crate::components::{EmptyState, ListRow, Palette, TextInput, TextInputEvent};
use crate::i18n;
use crate::keymap::{QuickOpenNext, QuickOpenPrevious};
use crate::theme::Theme;

use model::{Candidate, ROW_LIMIT, Row, highlight_ranges, rows_for, step};

const KEY_CONTEXT: &str = "PicaCommandPalette";
const VISIBLE_ROWS: f32 = 9.0;

/// Binds palette-local next/previous chords without claiming file Quick Open.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings());
}

/// The command palette's own bindings.
#[must_use]
pub fn bindings() -> Vec<KeyBinding> {
    let context = Some("PicaCommandPalette > Input");
    vec![
        KeyBinding::new("ctrl-n", QuickOpenNext, context),
        KeyBinding::new("ctrl-p", QuickOpenPrevious, context),
    ]
}

/// What the palette asks its workbench host to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandPaletteEvent {
    /// Execute this stable registered action ID after re-resolving its target.
    Execute(&'static str),
    /// Close without executing.
    Close,
}

/// A searchable list of ActionRegistry entries.
pub struct CommandPalette {
    input: Entity<TextInput>,
    actions: Vec<ResolvedAction<'static>>,
    candidates: Vec<Candidate>,
    recent: Vec<&'static str>,
    rows: Vec<Row>,
    selected: usize,
    scroll: ScrollHandle,
    _field_events: Subscription,
    _focus_out: Subscription,
}

impl EventEmitter<CommandPaletteEvent> for CommandPalette {}

impl CommandPalette {
    /// Builds a palette over already resolved registry actions and takes focus.
    pub fn new(
        actions: Vec<ResolvedAction<'static>>,
        recent: Vec<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.weak_entity();
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .aria_label(i18n::tr("command_palette.title"))
                .on_vertical_arrow(move |down, _, cx| {
                    this.update(cx, |this, cx| this.move_selection(down, cx))
                        .ok();
                })
        });
        input.update(cx, |input, cx| {
            input.set_placeholder(i18n::tr("command_palette.placeholder"), window, cx);
            input.focus(window, cx);
        });
        let field_events =
            cx.subscribe(&input, |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => this.refresh(cx),
                TextInputEvent::Submitted { .. } => this.confirm(cx),
                TextInputEvent::Cancelled => cx.emit(CommandPaletteEvent::Close),
            });
        let focus_out = cx.on_focus_out(&input.focus_handle(cx), window, |_, _, _, cx| {
            cx.emit(CommandPaletteEvent::Close);
        });
        let candidates = actions
            .iter()
            .map(|action| Candidate {
                id: action.descriptor().id(),
                title: action.title().to_string(),
            })
            .collect();
        let mut palette = Self {
            input,
            actions,
            candidates,
            recent,
            rows: Vec::new(),
            selected: 0,
            scroll: ScrollHandle::new(),
            _field_events: field_events,
            _focus_out: focus_out,
        };
        palette.refresh(cx);
        palette
    }

    /// Stable IDs in display order, for integration tests and host diagnostics.
    #[must_use]
    pub fn listed(&self) -> Vec<&'static str> {
        self.rows
            .iter()
            .map(|row| self.actions[row.action].descriptor().id())
            .collect()
    }

    /// The highlighted row index.
    #[must_use]
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Whether the highlighted command can execute in the captured context.
    #[must_use]
    pub fn selected_enabled(&self) -> bool {
        self.rows
            .get(self.selected)
            .is_some_and(|row| self.actions[row.action].enabled())
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value(cx);
        self.rows = rows_for(&query, &self.candidates, &self.recent, ROW_LIMIT);
        self.selected = 0;
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn move_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        self.selected = step(self.selected, self.rows.len(), down);
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(self.selected) else {
            return;
        };
        let action = &self.actions[row.action];
        if action.enabled() {
            cx.emit(CommandPaletteEvent::Execute(action.descriptor().id()));
        }
    }

    fn render_row(&self, index: usize, cx: &mut Context<Self>) -> ListRow {
        let row = &self.rows[index];
        let action = &self.actions[row.action];
        let shell = Theme::current(cx).shell;
        let title = action.title().to_string();
        let matched = HighlightStyle {
            color: Some(shell.accent),
            font_weight: Some(FontWeight::BOLD),
            ..HighlightStyle::default()
        };
        let styled = StyledText::new(title.clone()).with_highlights(
            highlight_ranges(&title, &row.positions)
                .into_iter()
                .map(|range| (range, matched)),
        );
        let reason = action.unavailable_message();
        let mut content = div()
            .flex()
            .flex_row()
            .items_baseline()
            .gap(px(shell.space_sm))
            .min_w_0()
            .child(div().min_w_0().truncate().child(styled));
        if let Some(reason) = &reason {
            content = content.child(crate::components::test_target(
                div()
                    .id(("command-palette-reason", index))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.text_muted)
                    .child(reason.clone()),
            ));
        }
        let mut row = ListRow::new(("command-palette-row", index), action.accessibility_name())
            .icon(action.icon())
            .rich_content(content)
            .active(index == self.selected)
            .muted(!action.enabled())
            .disabled(!action.enabled())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = index;
                this.confirm(cx);
            }));
        if let Some(shortcut) = action.current_shortcut(cx) {
            row = row.detail(crate::components::test_target(
                div()
                    .id(("command-palette-shortcut", index))
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.text_muted)
                    .child(shortcut),
            ));
        }
        if let Some(reason) = reason {
            row = row.tooltip(reason);
        }
        row
    }
}

impl Focusable for CommandPalette {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let rows: Vec<_> = (0..self.rows.len())
            .map(|index| self.render_row(index, cx))
            .collect();
        let list = if rows.is_empty() {
            div()
                .py(px(shell.space_lg))
                .child(EmptyState::new(
                    crate::components::Icon::Search,
                    i18n::tr("command_palette.empty"),
                ))
                .into_any_element()
        } else {
            crate::components::test_target(
                div()
                    .id("command-palette-rows")
                    .max_h(px(shell.row_height * VISIBLE_ROWS))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .children(rows),
            )
            .into_any_element()
        };
        let this = cx.weak_entity();
        div()
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &QuickOpenNext, _, cx| {
                this.move_selection(true, cx);
            }))
            .on_action(cx.listener(|this, _: &QuickOpenPrevious, _, cx| {
                this.move_selection(false, cx);
            }))
            .absolute()
            .inset_0()
            .child(
                Palette::new(move |_, cx| {
                    this.update(cx, |_, cx| cx.emit(CommandPaletteEvent::Close))
                        .ok();
                })
                .child(self.input.clone())
                .child(list),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{TestAppContext, VisualTestContext, size};

    use super::*;
    use crate::action_registry::{self, ActionTarget, OPEN_SETTINGS_ID};
    use crate::components;

    #[gpui::test]
    fn ime_composition_does_not_confirm_or_cancel_and_commits_cjk_search(cx: &mut TestAppContext) {
        cx.update(|cx| {
            Theme::light().install(cx);
            components::init(cx);
            crate::keymap::install(cx);
            i18n::set_locale("zh-CN", cx);
        });
        let expected_commands = action_registry::registry()
            .visible_actions(
                crate::action_registry::ActionSurface::CommandPalette,
                &ActionTarget::NoDocument,
            )
            .len();
        let slot = Rc::new(RefCell::new(None));
        let built = Rc::clone(&slot);
        let (_, visual) = cx.add_window_view(move |window, cx| {
            let actions = action_registry::registry().visible_actions(
                crate::action_registry::ActionSurface::CommandPalette,
                &ActionTarget::NoDocument,
            );
            let palette = cx.new(|cx| CommandPalette::new(actions, Vec::new(), window, cx));
            *built.borrow_mut() = Some(palette.clone());
            components::window_root(palette, window, cx)
        });
        visual.simulate_resize(size(px(700.0), px(500.0)));
        visual.update(|window, _| window.activate_window());
        visual.run_until_parked();
        let palette = slot.borrow_mut().take().expect("palette");
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&events);
        visual.update(|_, cx| {
            cx.subscribe(&palette, move |_, event: &CommandPaletteEvent, _| {
                sink.borrow_mut().push(event.clone());
            })
            .detach();
        });
        let field = palette.read_with(visual, |palette, _| palette.input.clone());
        let ime = |visual: &mut VisualTestContext, operation: &str| {
            visual.update(|window, cx| {
                let field = field.read(cx);
                let mut input = components::test_input(field, window);
                match operation {
                    "compose" => input.compose_text(None, "she", Some(3..3), cx),
                    "compose-cjk" => input.compose_text(Some(0..3), "设置", Some(2..2), cx),
                    "commit" => input.commit_text("设置", cx),
                    _ => unreachable!("unknown IME operation"),
                }
            });
        };
        ime(visual, "compose");
        visual.simulate_keystrokes("enter");
        assert!(
            events.borrow().is_empty(),
            "composition Enter does not execute"
        );
        assert_eq!(
            palette
                .read_with(visual, |palette, _| palette.listed())
                .len(),
            expected_commands
        );
        visual.simulate_keystrokes("escape");
        assert!(
            events.borrow().is_empty(),
            "composition Escape does not close"
        );
        ime(visual, "compose-cjk");
        ime(visual, "commit");
        visual.run_until_parked();
        let query = palette.read_with(visual, |palette, cx| {
            palette.input.read(cx).value(cx).to_string()
        });
        assert_eq!(
            palette.read_with(visual, |palette, _| palette.listed()),
            [OPEN_SETTINGS_ID],
            "query after commit: {query:?}"
        );
        visual.simulate_keystrokes("enter");
        assert_eq!(
            events.borrow().as_slice(),
            [CommandPaletteEvent::Execute(OPEN_SETTINGS_ID)]
        );
    }
}
