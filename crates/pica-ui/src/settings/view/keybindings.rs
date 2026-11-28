//! The Keybindings category: one row per rebindable registered action, with
//! recording, explicit conflict resolution and reset. Unlike the other
//! categories these apply and persist immediately (`keybindings.toml`), so the
//! page's Save and Cancel do not involve them.

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, Keystroke, ParentElement as _,
    SharedString, Styled as _, Subscription, div, px,
};

use super::{SettingsPanel, choice_row};
use crate::action_registry::{ActionDescriptor, registry};
use crate::components::{Button, ButtonKind};
use crate::i18n;
use crate::keybindings::{
    AssignError, Chord, ChordError, Conflict, KeybindingsManager, chord_error, conflict_message,
    describe,
};
use crate::keymap::CURRENT_PLATFORM;
use crate::theme::Theme;

/// A chord waiting for the user to decide whether it may take over a shortcut
/// that a registered action currently has.
struct Pending {
    id: &'static str,
    chord: Chord,
    conflicts: Vec<Conflict>,
}

/// While a row records, every keystroke is intercepted before it can run its
/// action; dropping this releases the interception.
struct Recording {
    id: &'static str,
    _interceptor: Subscription,
}

/// The page-local state of the Keybindings category.
#[derive(Default)]
pub(super) struct KeybindingsState {
    recording: Option<Recording>,
    pending: Option<Pending>,
}

impl KeybindingsState {
    /// Leaves recording and drops an unanswered conflict.
    pub(super) fn cancel(&mut self) {
        self.recording = None;
        self.pending = None;
    }
}

/// What one row shows, read from the manager before the view is built.
struct RowView {
    current: SharedString,
    default: SharedString,
    bound: bool,
}

impl RowView {
    fn new(descriptor: &ActionDescriptor, manager: &KeybindingsManager) -> Self {
        let chord = manager.chord(descriptor.id());
        Self {
            current: chord.map_or_else(|| i18n::tr("keybindings.unbound"), |c| c.label().into()),
            default: manager.default_chord(descriptor).map_or_else(
                || i18n::tr("keybindings.no_default"),
                |chord| {
                    i18n::text(
                        "keybindings.default_is",
                        &[("chord".to_owned(), chord.label())],
                        &chord.label(),
                    )
                },
            ),
            bound: chord.is_some(),
        }
    }
}

fn element_id(prefix: &str, id: &str) -> SharedString {
    SharedString::from(format!("{prefix}-{id}"))
}

fn rebindable() -> impl Iterator<Item = &'static ActionDescriptor> {
    registry()
        .descriptors()
        .iter()
        .filter(|descriptor| descriptor.rebindable())
}

fn descriptor(id: &str) -> Option<&'static ActionDescriptor> {
    rebindable().find(|descriptor| descriptor.id() == id)
}

impl SettingsPanel {
    /// Whether the category's rows match a lower-case search `query`.
    pub(super) fn keybindings_match(&self, query: &str) -> bool {
        [
            i18n::tr("keybindings.section_title"),
            i18n::tr("keybindings.hint"),
        ]
        .into_iter()
        .chain(rebindable().map(ActionDescriptor::title))
        .any(|text| text.to_lowercase().contains(query))
    }

    /// The action whose row is waiting for a keystroke.
    #[must_use]
    pub fn recording_keybinding(&self) -> Option<&'static str> {
        self.keybindings
            .recording
            .as_ref()
            .map(|recording| recording.id)
    }

    /// Whether a conflict is waiting for Replace or Cancel.
    #[must_use]
    pub fn keybinding_conflict_pending(&self) -> bool {
        self.keybindings.pending.is_some()
    }

    /// Starts listening for the next chord for action `id`. Every key,
    /// including ones that would run a command, is captured until a chord is
    /// accepted or Escape cancels.
    pub fn record_keybinding(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if descriptor(id).is_none() {
            return;
        }
        let panel = cx.weak_entity();
        let interceptor = cx.intercept_keystrokes(move |event, _, cx| {
            cx.stop_propagation();
            let stroke = event.keystroke.clone();
            panel
                .update(cx, |this, cx| this.keystroke_recorded(&stroke, cx))
                .ok();
        });
        self.keybindings.pending = None;
        self.keybindings.recording = Some(Recording {
            id,
            _interceptor: interceptor,
        });
        self.error = None;
        self.status = None;
        cx.notify();
    }

    /// Stops recording without changing anything.
    pub fn cancel_keybinding_recording(&mut self, cx: &mut Context<Self>) {
        self.keybindings.cancel();
        cx.notify();
    }

    fn keystroke_recorded(&mut self, stroke: &Keystroke, cx: &mut Context<Self>) {
        let Some(id) = self.recording_keybinding() else {
            return;
        };
        if stroke.key == "escape" && !stroke.modifiers.modified() {
            self.cancel_keybinding_recording(cx);
            return;
        }
        match Chord::from_keystroke(stroke, CURRENT_PLATFORM) {
            // A lone modifier is the start of a chord, not a chord.
            Err(ChordError::Syntax | ChordError::Empty) => {}
            Err(error) => {
                self.error = Some(chord_error(error));
                cx.notify();
            }
            Ok(chord) => self.propose_keybinding(id, chord, cx),
        }
    }

    /// Binds `id` to `chord` unless something already uses it: then a
    /// replaceable registered action waits for an explicit decision, and a
    /// built-in binding is refused.
    fn propose_keybinding(&mut self, id: &'static str, chord: Chord, cx: &mut Context<Self>) {
        let Some(descriptor) = descriptor(id) else {
            return;
        };
        self.keybindings.recording = None;
        match KeybindingsManager::assign(descriptor, &chord, false, cx) {
            Ok(()) => self.keybinding_saved(cx),
            Err(AssignError::Conflicts(conflicts)) => {
                if conflicts
                    .iter()
                    .any(|conflict| matches!(conflict, Conflict::Fixed { .. }))
                {
                    self.error = Some(conflict_message(&chord.label(), &conflicts));
                } else {
                    self.keybindings.pending = Some(Pending {
                        id,
                        chord,
                        conflicts,
                    });
                }
            }
            Err(AssignError::Save(error)) => self.error = Some(error.to_string().into()),
        }
        cx.notify();
    }

    /// Takes the pending chord over from the action that uses it, which
    /// loses its shortcut.
    pub fn replace_conflicting_keybinding(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.keybindings.pending.take() else {
            return;
        };
        let Some(descriptor) = descriptor(pending.id) else {
            return;
        };
        match KeybindingsManager::assign(descriptor, &pending.chord, true, cx) {
            Ok(()) => self.keybinding_saved(cx),
            Err(AssignError::Conflicts(conflicts)) => {
                self.error = Some(conflict_message(&pending.chord.label(), &conflicts));
            }
            Err(AssignError::Save(error)) => self.error = Some(error.to_string().into()),
        }
        cx.notify();
    }

    /// Drops the pending chord and keeps both actions as they were.
    pub fn keep_conflicting_keybinding(&mut self, cx: &mut Context<Self>) {
        self.keybindings.pending = None;
        cx.notify();
    }

    /// Removes the shortcut of action `id`.
    pub fn unbind_keybinding(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if let Some(descriptor) = descriptor(id) {
            let result = KeybindingsManager::unbind(descriptor, cx);
            self.keybinding_result(result, cx);
        }
    }

    /// Returns action `id` to its default shortcut.
    pub fn reset_keybinding(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if let Some(descriptor) = descriptor(id) {
            let result = KeybindingsManager::reset(descriptor, cx);
            self.keybinding_result(result, cx);
        }
    }

    /// Returns every action to its default shortcut.
    pub fn reset_all_keybindings(&mut self, cx: &mut Context<Self>) {
        let result = KeybindingsManager::reset_all(cx);
        self.keybinding_result(result, cx);
    }

    fn keybinding_result(
        &mut self,
        result: Result<(), pica_settings::SettingsError>,
        cx: &mut Context<Self>,
    ) {
        self.keybindings.cancel();
        match result {
            Ok(()) => self.keybinding_saved(cx),
            Err(error) => self.error = Some(error.to_string().into()),
        }
        cx.notify();
    }

    fn keybinding_saved(&mut self, cx: &mut Context<Self>) {
        self.keybindings.cancel();
        self.error = None;
        self.status = Some(i18n::tr("keybindings.applied"));
        cx.notify();
    }

    pub(super) fn keybindings_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let manager = KeybindingsManager::global(cx);
        let views: Vec<(&'static ActionDescriptor, RowView)> = rebindable()
            .map(|descriptor| (descriptor, RowView::new(descriptor, manager)))
            .collect();
        let problems: Vec<SharedString> = manager.problems().iter().map(describe).collect();
        let location = manager.path().map(|path| {
            i18n::text(
                "keybindings.file_location",
                &[("path".to_owned(), path.display().to_string())],
                &path.display().to_string(),
            )
        });
        let any_override = manager.has_overrides();
        let rows: Vec<AnyElement> = views
            .into_iter()
            .map(|(descriptor, view)| self.keybinding_row(descriptor, view, &theme, cx))
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(shell.space_md))
            .children(rows)
            .children(problems.into_iter().enumerate().map(|(index, message)| {
                let selector = format!("settings-keybinding-problem:{message}");
                div()
                    .id(("settings-keybinding-problem", index))
                    .debug_selector(move || selector)
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.warning)
                    .child(message)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(shell.space_sm))
                    .child(
                        Button::new("settings-keybindings-reset-all")
                            .label(i18n::tr("keybindings.reset_all"))
                            .kind(ButtonKind::Ghost)
                            .small()
                            .disabled(!any_override)
                            .on_click(cx.listener(|this, _, _, cx| this.reset_all_keybindings(cx))),
                    )
                    .children(location.map(|location| {
                        div()
                            .text_size(px(shell.ui_font_size_small))
                            .text_color(shell.text_muted)
                            .child(location)
                    })),
            )
            .into_any_element()
    }

    fn keybinding_row(
        &self,
        descriptor: &'static ActionDescriptor,
        view: RowView,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = theme.shell;
        let id = descriptor.id();
        let recording = self.recording_keybinding() == Some(id);
        let RowView {
            current,
            default,
            bound,
        } = view;
        let mut controls = div().flex().items_center().gap(px(shell.space_sm));
        controls = if recording {
            controls
                .child(
                    div()
                        .id(element_id("settings-keybinding-recording", id))
                        .text_color(shell.accent)
                        .child(i18n::tr("keybindings.recording")),
                )
                .child(
                    Button::new(element_id("settings-keybinding-cancel", id))
                        .label(i18n::tr("keybindings.cancel"))
                        .kind(ButtonKind::Ghost)
                        .small()
                        .on_click(
                            cx.listener(|this, _, _, cx| this.cancel_keybinding_recording(cx)),
                        ),
                )
        } else {
            let selector = format!("settings-keybinding:{id}:{current}");
            controls
                .child(
                    div()
                        .id(element_id("settings-keybinding", id))
                        .debug_selector(move || selector)
                        .min_w(px(shell.space_lg * 4.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(current),
                )
                .child(
                    Button::new(element_id("settings-keybinding-change", id))
                        .label(i18n::tr("keybindings.change"))
                        .small()
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.record_keybinding(id, cx)),
                        ),
                )
                .child(
                    Button::new(element_id("settings-keybinding-remove", id))
                        .label(i18n::tr("keybindings.remove"))
                        .kind(ButtonKind::Ghost)
                        .small()
                        .disabled(!bound)
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.unbind_keybinding(id, cx)),
                        ),
                )
        };
        let mut control = div()
            .flex()
            .flex_col()
            .gap(px(shell.space_sm))
            .child(controls);
        if let Some(pending) = self.keybindings.pending.as_ref().filter(|p| p.id == id) {
            control = control.child(self.conflict_prompt(pending, theme, cx));
        }
        choice_row(
            id,
            descriptor.title(),
            default,
            control.into_any_element(),
            theme,
            cx.listener(move |this, _, _, cx| this.reset_keybinding(id, cx)),
        )
    }

    fn conflict_prompt(
        &self,
        pending: &Pending,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = theme.shell;
        let message = conflict_message(&pending.chord.label(), &pending.conflicts);
        let selector = format!("settings-keybinding-conflict:{message}");
        div()
            .flex()
            .flex_col()
            .gap(px(shell.space_sm))
            .child(
                div()
                    .id("settings-keybinding-conflict")
                    .debug_selector(move || selector)
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.warning)
                    .child(message),
            )
            .child(
                div()
                    .flex()
                    .gap(px(shell.space_sm))
                    .child(
                        Button::new("settings-keybinding-replace")
                            .label(i18n::tr("keybindings.replace"))
                            .primary()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.replace_conflicting_keybinding(cx);
                            })),
                    )
                    .child(
                        Button::new("settings-keybinding-keep")
                            .label(i18n::tr("keybindings.keep"))
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.keep_conflicting_keybinding(cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}
