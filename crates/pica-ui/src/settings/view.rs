use gpui::{
    App, AppContext, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use pica_settings::{
    FONT_SIZE_MAX, FONT_SIZE_MIN, LEAF_SPACING_MAX, LEAF_SPACING_MIN, LETTER_SPACING_MAX,
    LETTER_SPACING_MIN, LINE_HEIGHT_MAX, LINE_HEIGHT_MIN, PARAGRAPH_SPACING_MAX,
    PARAGRAPH_SPACING_MIN, Settings, ThemeSetting,
};

use super::SettingsManager;
use crate::components::{TextInput, TextInputEvent};
use crate::shell::widgets::toggle;
use crate::theme::Theme;

/// What the settings page asks its workbench to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPanelEvent {
    /// Close the page after cancellation or the close button.
    Close,
}

/// One window's editable settings draft. The committed value is shared by the
/// application-wide [`SettingsManager`].
pub struct SettingsPanel {
    manager: Entity<SettingsManager>,
    theme: ThemeSetting,
    font_size: Entity<TextInput>,
    line_height: Entity<TextInput>,
    paragraph_spacing: Entity<TextInput>,
    leaf_spacing: Entity<TextInput>,
    letter_spacing: Entity<TextInput>,
    error: Option<SharedString>,
    status: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SettingsPanelEvent> for SettingsPanel {}

impl SettingsPanel {
    /// Creates a draft from the committed settings and follows other windows.
    pub fn new(
        manager: Entity<SettingsManager>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let font_size = number_field("16", "Body font size", window, cx);
        let line_height = number_field("1.6", "Line height", window, cx);
        let paragraph_spacing = number_field("6", "Paragraph spacing", window, cx);
        let leaf_spacing = number_field("3", "Leaf spacing", window, cx);
        let letter_spacing = number_field("0", "Letter spacing", window, cx);
        let mut subscriptions =
            vec![
                cx.subscribe_in(&manager, window, |this, _, event, window, cx| {
                    let super::SettingsEvent::Changed(change) = event;
                    this.load(change.current.clone(), window, cx);
                    this.status = Some("Saved".into());
                }),
            ];
        for field in [
            &font_size,
            &line_height,
            &paragraph_spacing,
            &leaf_spacing,
            &letter_spacing,
        ] {
            subscriptions.push(cx.subscribe_in(
                field,
                window,
                |this, _, event: &TextInputEvent, window, cx| match event {
                    TextInputEvent::Changed => {}
                    TextInputEvent::Submitted { .. } => {
                        this.save(cx);
                    }
                    TextInputEvent::Cancelled => this.cancel(window, cx),
                },
            ));
        }
        let mut panel = Self {
            manager,
            theme: ThemeSetting::Light,
            font_size,
            line_height,
            paragraph_spacing,
            leaf_spacing,
            letter_spacing,
            error: None,
            status: None,
            _subscriptions: subscriptions,
        };
        panel.reload(window, cx);
        panel
    }

    /// Focuses the first setting field.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.font_size
            .update(cx, |field, cx| field.focus(window, cx));
    }

    /// The draft's selected theme.
    #[must_use]
    pub fn draft_theme(&self) -> ThemeSetting {
        self.theme
    }

    /// The body-size input.
    #[must_use]
    pub fn font_size(&self) -> &Entity<TextInput> {
        &self.font_size
    }

    /// The line-height input.
    #[must_use]
    pub fn line_height(&self) -> &Entity<TextInput> {
        &self.line_height
    }

    /// The paragraph-spacing input.
    #[must_use]
    pub fn paragraph_spacing(&self) -> &Entity<TextInput> {
        &self.paragraph_spacing
    }

    /// The spacing input for leaves inside one block.
    #[must_use]
    pub fn leaf_spacing(&self) -> &Entity<TextInput> {
        &self.leaf_spacing
    }

    /// The per-grapheme tracking input.
    #[must_use]
    pub fn letter_spacing(&self) -> &Entity<TextInput> {
        &self.letter_spacing
    }

    /// A validation or persistence error; the committed value is unchanged.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_ref().map(SharedString::as_ref)
    }

    /// A successful-save indication.
    #[must_use]
    pub fn status(&self) -> Option<&str> {
        self.status.as_ref().map(SharedString::as_ref)
    }

    /// Selects the draft theme without applying it before Save.
    pub fn set_theme(&mut self, theme: ThemeSetting, cx: &mut Context<Self>) {
        self.theme = theme;
        self.status = None;
        cx.notify();
    }

    /// Resets every draft field to the committed value.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.manager.read(cx).settings().clone();
        self.load(settings, window, cx);
    }

    /// Cancels the draft, restores its committed values and closes the page.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload(window, cx);
        cx.emit(SettingsPanelEvent::Close);
    }

    /// Loads defaults into the draft. Nothing is applied until Save.
    pub fn restore_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load(Settings::default(), window, cx);
        self.status = None;
        cx.notify();
    }

    /// Validates, persists and applies the draft. Returns false and leaves the
    /// committed value unchanged when parsing, ranges or atomic I/O fail.
    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        let mut next = match self.candidate(cx) {
            Ok(settings) => settings,
            Err(error) => return self.reject(error, cx),
        };
        next.theme = self.theme;
        match self
            .manager
            .update(cx, |manager, cx| manager.save(next, cx))
        {
            Ok(_) => {
                self.error = None;
                self.status = Some("Saved".into());
                cx.notify();
                true
            }
            Err(error) => self.reject(error.to_string(), cx),
        }
    }

    fn candidate(&self, cx: &App) -> Result<Settings, String> {
        fn number(field: &Entity<TextInput>, name: &str, cx: &App) -> Result<f32, String> {
            let text = field.read(cx).value(cx);
            text.trim()
                .parse::<f32>()
                .map_err(|_| format!("{name} must be a number, got {text:?}"))
        }
        let mut settings = Settings::default();
        settings.typography.font_size = number(&self.font_size, "Body font size", cx)?;
        settings.typography.line_height = number(&self.line_height, "Line height", cx)?;
        settings.typography.paragraph_spacing =
            number(&self.paragraph_spacing, "Paragraph spacing", cx)?;
        settings.typography.leaf_spacing = number(&self.leaf_spacing, "Leaf spacing", cx)?;
        settings.typography.letter_spacing = number(&self.letter_spacing, "Letter spacing", cx)?;
        Ok(settings)
    }

    fn reject(&mut self, error: String, cx: &mut Context<Self>) -> bool {
        self.error = Some(error.into());
        self.status = None;
        cx.notify();
        false
    }

    fn load(&mut self, settings: Settings, window: &mut Window, cx: &mut Context<Self>) {
        self.theme = settings.theme;
        self.font_size.update(cx, |field, cx| {
            field.set_text(settings.typography.font_size.to_string(), window, cx)
        });
        self.line_height.update(cx, |field, cx| {
            field.set_text(settings.typography.line_height.to_string(), window, cx)
        });
        self.paragraph_spacing.update(cx, |field, cx| {
            field.set_text(
                settings.typography.paragraph_spacing.to_string(),
                window,
                cx,
            )
        });
        self.leaf_spacing.update(cx, |field, cx| {
            field.set_text(settings.typography.leaf_spacing.to_string(), window, cx)
        });
        self.letter_spacing.update(cx, |field, cx| {
            field.set_text(settings.typography.letter_spacing.to_string(), window, cx)
        });
        self.error = None;
        self.status = None;
        cx.notify();
    }
}

/// A settings value field. The text is kept as typed and checked on save, so
/// an out-of-range or malformed value is reported rather than corrected.
fn number_field(
    placeholder: &'static str,
    name: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> Entity<TextInput> {
    cx.new(|cx| {
        TextInput::new(window, cx)
            .placeholder(placeholder, window, cx)
            .aria_label(name)
    })
}

fn field_row(
    label: &str,
    range: &str,
    field: &Entity<TextInput>,
    theme: &Theme,
) -> impl IntoElement {
    let shell = theme.shell;
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(shell.gap))
        .child(
            div()
                .debug_selector(|| format!("settings-label-{label}"))
                .w(px(210.0))
                .child(label.to_owned()),
        )
        .child(
            div()
                .w(px(110.0))
                .h(px(shell.field_height))
                .px(px(shell.gap))
                .rounded(px(theme.corner_radius))
                .border_1()
                .border_color(shell.border)
                .bg(theme.editor_background)
                .child(field.clone()),
        )
        .child(div().text_color(theme.text_muted).child(range.to_owned()))
}

impl Render for SettingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let notice = self
            .manager
            .read(cx)
            .store()
            .notice()
            .map(|notice| notice.message.clone());
        div()
            .size_full()
            .bg(shell.sidebar_background)
            .flex()
            .justify_center()
            .child(
                div()
                    .w(px(590.0))
                    .max_w_full()
                    .p(px(shell.panel_padding * 2.0))
                    .flex()
                    .flex_col()
                    .gap(px(shell.panel_padding))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(div().text_size(px(theme.heading_size(2))).child("Settings"))
                            .child(toggle("settings-close", "Close", false, &theme).on_click(
                                cx.listener(|_, _, _, cx| {
                                    cx.emit(SettingsPanelEvent::Close);
                                }),
                            )),
                    )
                    .children(notice.map(|notice| div().text_color(theme.math_error).child(notice)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(shell.gap))
                            .child(div().w(px(210.0)).child("Theme"))
                            .child(
                                toggle(
                                    "settings-theme-light",
                                    "Light",
                                    self.theme == ThemeSetting::Light,
                                    &theme,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.set_theme(ThemeSetting::Light, cx);
                                    },
                                )),
                            )
                            .child(
                                toggle(
                                    "settings-theme-dark",
                                    "Dark",
                                    self.theme == ThemeSetting::Dark,
                                    &theme,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.set_theme(ThemeSetting::Dark, cx);
                                    },
                                )),
                            ),
                    )
                    .child(field_row(
                        "Body font size",
                        &format!("px, {FONT_SIZE_MIN}–{FONT_SIZE_MAX}"),
                        &self.font_size,
                        &theme,
                    ))
                    .child(field_row(
                        "Line height",
                        &format!("multiplier, {LINE_HEIGHT_MIN}–{LINE_HEIGHT_MAX}"),
                        &self.line_height,
                        &theme,
                    ))
                    .child(field_row(
                        "Paragraph spacing",
                        &format!("px, {PARAGRAPH_SPACING_MIN}–{PARAGRAPH_SPACING_MAX}"),
                        &self.paragraph_spacing,
                        &theme,
                    ))
                    .child(field_row(
                        "Leaf spacing",
                        &format!("px, {LEAF_SPACING_MIN}–{LEAF_SPACING_MAX}"),
                        &self.leaf_spacing,
                        &theme,
                    ))
                    .child(field_row(
                        "Letter spacing",
                        &format!("px, {LETTER_SPACING_MIN}–{LETTER_SPACING_MAX}"),
                        &self.letter_spacing,
                        &theme,
                    ))
                    .children(
                        self.error
                            .clone()
                            .map(|error| div().text_color(theme.math_error).child(error)),
                    )
                    .children(
                        self.status
                            .clone()
                            .map(|status| div().text_color(theme.callout_tip).child(status)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(shell.gap))
                            .child(
                                toggle("settings-defaults", "Restore defaults", false, &theme)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.restore_defaults(window, cx);
                                    })),
                            )
                            .child(toggle("settings-cancel", "Cancel", false, &theme).on_click(
                                cx.listener(|this, _, window, cx| this.cancel(window, cx)),
                            ))
                            .child(toggle("settings-save", "Save", true, &theme).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.save(cx);
                                }),
                            )),
                    ),
            )
    }
}
