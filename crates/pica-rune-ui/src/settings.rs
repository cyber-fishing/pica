//! Rune-native settings page and the per-window draft behind it.
//!
//! The durable model is `pica-settings`: this module never copies its ranges,
//! defaults or validation. A panel keeps a per-window draft; the shared
//! [`SettingsSession`] holds the committed store plus at most one validated
//! preview. The preview's owner is the Rune window key that applied it, so
//! another window's reload cannot discard it. Only Save calls
//! [`SettingsStore::save`], which validates again and writes atomically; every
//! other edit is a preview that disappears when its owner reloads.
//!
//! Colours stay Rune-native: [`workbench_theme`] resolves the built-in
//! light/dark/system choice against the host appearance and maps document
//! typography onto the Rune [`WorkbenchTheme`]. There is no GPUI adapter.
//!
//! The host installs one [`SharedSettings`] per application (start with
//! [`user_settings`]), gives each window a [`SettingsPanel`], and mounts
//! [`view`] through `crate::settings_host`, which owns the window toggle and
//! the window-keyed panel lookup. Every other workbench surface should paint
//! with [`workbench_theme`] instead of `WorkbenchTheme::new`.

use std::cell::RefCell;
use std::rc::Rc;

use pica_settings::{
    FONT_SIZE_DEFAULT, Settings, SettingsChange, SettingsError, SettingsNotice, SettingsStore,
    ThemeSetting, TypographySettings,
};
use rune::{
    Color, Cx, El, InputMode, LiveRegion, Orientation, ScrollSpec, TextEdit, TextStyle, col, el,
    row, text, text_input,
};

use crate::theme::{WorkbenchTheme, focus_color};

const SETTINGS_PANEL_KEY: &str = "settings-panel";
const SETTINGS_BODY_KEY: &str = "settings-body";
const SETTINGS_MESSAGE_KEY: &str = "settings-message";
const SETTINGS_PREVIEW_NOTE_KEY: &str = "settings-preview-note";
const SETTINGS_LOAD_NOTICE_KEY: &str = "settings-load-notice";
const SETTINGS_SAVE_KEY: &str = "settings-save";
const SETTINGS_CANCEL_KEY: &str = "settings-cancel";
const SETTINGS_CLOSE_KEY: &str = "settings-close";
const THEME_GROUP_KEY: &str = "settings-theme-group";
const TYPOGRAPHY_SAMPLE_KEY: &str = "settings-typography-sample";

/// Stable keys of the page's controls, shared with the host's tests.
#[cfg(test)]
pub(crate) const PANEL_KEY: &str = SETTINGS_PANEL_KEY;
/// The Save control's stable key, shared with the host's tests.
#[cfg(test)]
pub(crate) const SAVE_KEY: &str = SETTINGS_SAVE_KEY;
/// The Cancel control's stable key, shared with the host's tests.
#[cfg(test)]
pub(crate) const CANCEL_KEY: &str = SETTINGS_CANCEL_KEY;
/// The preview note's stable key, shared with the host's tests.
#[cfg(test)]
pub(crate) const PREVIEW_NOTE_KEY: &str = SETTINGS_PREVIEW_NOTE_KEY;
/// The dark theme radio's stable key, shared with the host's tests.
#[cfg(test)]
pub(crate) const THEME_DARK_KEY: &str = THEME_CHOICES[2].1;

const TYPOGRAPHY_SAMPLE: &str =
    "潮水退去后，石阶露出了一行水印。At low tide the steps reappear. 🙂";

/// Theme choices in display order, with their stable element keys.
const THEME_CHOICES: [(ThemeSetting, &str, &str); 3] = [
    (ThemeSetting::System, "settings-theme-system", "System"),
    (ThemeSetting::Light, "settings-theme-light", "Light"),
    (ThemeSetting::Dark, "settings-theme-dark", "Dark"),
];

/// The shared handle installed once per application and cloned into panels.
pub(crate) type SharedSettings = Rc<RefCell<SettingsSession>>;

/// Creates the application's shared session from the platform user config.
///
/// Load warnings stay non-destructive: they surface through
/// [`SettingsSession::notice`] and nothing is written until Save.
pub(crate) fn user_settings() -> SharedSettings {
    Rc::new(RefCell::new(SettingsSession::user()))
}

/// A test session over one explicit settings file, so tests never touch the
/// platform user configuration.
#[cfg(test)]
pub(crate) fn session_at(path: impl Into<std::path::PathBuf>) -> SharedSettings {
    Rc::new(RefCell::new(SettingsSession::load(path)))
}

/// A test session without a durable file, for UI tests that never save.
#[cfg(test)]
pub(crate) fn in_memory_session() -> SharedSettings {
    Rc::new(RefCell::new(SettingsSession::in_memory()))
}

/// The committed settings store plus the one applied but unsaved preview.
///
/// The application owns one session and shares a [`SharedSettings`] handle with
/// every window's panel. Only [`Self::save`] persists; previews are validated
/// in memory and never create or modify the settings file.
pub(crate) struct SettingsSession {
    store: SettingsStore,
    preview: Option<Preview>,
}

/// One validated preview and the Rune window key that applied it.
struct Preview {
    owner: String,
    settings: Settings,
}

impl SettingsSession {
    fn user() -> Self {
        Self::from_store(SettingsStore::user())
    }

    #[cfg(test)]
    fn load(path: impl Into<std::path::PathBuf>) -> Self {
        Self::from_store(SettingsStore::load(path))
    }

    #[cfg(test)]
    fn in_memory() -> Self {
        Self::from_store(SettingsStore::in_memory())
    }

    fn from_store(store: SettingsStore) -> Self {
        Self {
            store,
            preview: None,
        }
    }

    /// The committed, already persisted settings.
    pub(crate) fn settings(&self) -> &Settings {
        self.store.settings()
    }

    /// The settings currently in effect: the preview when one is applied.
    pub(crate) fn applied(&self) -> &Settings {
        self.preview
            .as_ref()
            .map_or_else(|| self.store.settings(), |preview| &preview.settings)
    }

    /// The window key owning the applied preview, if any.
    pub(crate) fn preview_owner(&self) -> Option<&str> {
        self.preview.as_ref().map(|preview| preview.owner.as_str())
    }

    /// The non-destructive load warning from the store, if any.
    pub(crate) fn notice(&self) -> Option<&SettingsNotice> {
        self.store.notice()
    }

    /// Validates `next` with `pica-settings` and applies it in memory only.
    ///
    /// The latest preview takes ownership, including one from another window;
    /// only that owner can release it. Previewing the committed values applies
    /// nothing and releases any previous preview.
    ///
    /// # Errors
    ///
    /// Returns the store's validation failure without changing the applied
    /// settings.
    pub(crate) fn preview(
        &mut self,
        owner: impl Into<String>,
        next: Settings,
    ) -> Result<(), SettingsError> {
        next.validate()?;
        if next == *self.store.settings() {
            self.preview = None;
            return Ok(());
        }
        self.preview = Some(Preview {
            owner: owner.into(),
            settings: next,
        });
        Ok(())
    }

    /// Releases this owner's preview and restores the committed settings.
    ///
    /// Another window's preview is left untouched and `false` is returned.
    pub(crate) fn cancel_preview(&mut self, owner: &str) -> bool {
        if self.preview_owner() != Some(owner) {
            return false;
        }
        self.preview = None;
        true
    }

    /// Atomically persists `next` through [`SettingsStore::save`], the only
    /// validation and write path. On failure the committed value, the applied
    /// preview and the file stay untouched.
    ///
    /// # Errors
    ///
    /// Returns the store's validation or persistence failure.
    pub(crate) fn save(&mut self, next: Settings) -> Result<SettingsChange, SettingsError> {
        let change = self.store.save(next)?;
        self.preview = None;
        Ok(change)
    }
}

/// The persisted typography values this page edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NumberField {
    /// Body font size in logical pixels.
    FontSize,
    /// Line height as a multiple of the font size.
    LineHeight,
    /// Space after top-level blocks.
    ParagraphSpacing,
    /// Space between leaves of one block.
    LeafSpacing,
    /// Extra advance between grapheme clusters.
    LetterSpacing,
}

impl NumberField {
    /// Every typography field, in reading order.
    pub(crate) const ALL: [Self; 5] = [
        Self::FontSize,
        Self::LineHeight,
        Self::ParagraphSpacing,
        Self::LeafSpacing,
        Self::LetterSpacing,
    ];

    /// Stable index into a panel's fields row.
    fn index(self) -> usize {
        match self {
            Self::FontSize => 0,
            Self::LineHeight => 1,
            Self::ParagraphSpacing => 2,
            Self::LeafSpacing => 3,
            Self::LetterSpacing => 4,
        }
    }

    /// Stable Rune element key.
    fn key(self) -> &'static str {
        match self {
            Self::FontSize => "settings-font-size",
            Self::LineHeight => "settings-line-height",
            Self::ParagraphSpacing => "settings-paragraph-spacing",
            Self::LeafSpacing => "settings-leaf-spacing",
            Self::LetterSpacing => "settings-letter-spacing",
        }
    }

    /// Human-readable label.
    fn label(self) -> &'static str {
        match self {
            Self::FontSize => "Font size",
            Self::LineHeight => "Line height",
            Self::ParagraphSpacing => "Paragraph spacing",
            Self::LeafSpacing => "Leaf spacing",
            Self::LetterSpacing => "Letter spacing",
        }
    }

    /// Dotted name used by `pica-settings` errors.
    fn path(self) -> &'static str {
        match self {
            Self::FontSize => "typography.font_size",
            Self::LineHeight => "typography.line_height",
            Self::ParagraphSpacing => "typography.paragraph_spacing",
            Self::LeafSpacing => "typography.leaf_spacing",
            Self::LetterSpacing => "typography.letter_spacing",
        }
    }

    fn value(self, typography: &TypographySettings) -> f32 {
        match self {
            Self::FontSize => typography.font_size,
            Self::LineHeight => typography.line_height,
            Self::ParagraphSpacing => typography.paragraph_spacing,
            Self::LeafSpacing => typography.leaf_spacing,
            Self::LetterSpacing => typography.letter_spacing,
        }
    }

    fn set(self, typography: &mut TypographySettings, value: f32) {
        match self {
            Self::FontSize => typography.font_size = value,
            Self::LineHeight => typography.line_height = value,
            Self::ParagraphSpacing => typography.paragraph_spacing = value,
            Self::LeafSpacing => typography.leaf_spacing = value,
            Self::LetterSpacing => typography.letter_spacing = value,
        }
    }

    /// Parses short numeric text. Range and finiteness remain the store's
    /// validation; this only rejects text that is not a number at all.
    fn parse(self, text: &str) -> Result<f32, String> {
        text.trim()
            .parse::<f32>()
            .map_err(|_| format!("{} must be a number, got “{}”", self.path(), text.trim()))
    }
}

/// The Rune palette for a resolved theme preference and the committed or
/// previewed typography.
///
/// Chrome type scales with the body size relative to [`FONT_SIZE_DEFAULT`];
/// document source text uses the configured size, line height and letter
/// spacing. This is a direct derivation from the Rune tokens in
/// [`WorkbenchTheme`], not a GPUI theme translation.
#[must_use]
pub(crate) fn workbench_theme(settings: &Settings, system_dark: bool) -> WorkbenchTheme {
    let mut theme = WorkbenchTheme::new(resolved_dark(settings.appearance.theme, system_dark));
    let typography = settings.typography;
    let scale = typography.font_size / FONT_SIZE_DEFAULT;
    theme.title = TextStyle::new(23.0 * scale, 520.0).lh(31.0 * scale);
    theme.ui = TextStyle::new(13.0 * scale, 480.0).lh(19.0 * scale);
    theme.detail = TextStyle::new(12.0 * scale, 400.0).lh(18.0 * scale);
    theme.source = TextStyle::new(typography.font_size, 400.0)
        .lh(typography.font_size * typography.line_height)
        .tracking(typography.letter_spacing)
        .mono();
    theme
}

/// Resolves the persisted theme choice against the host's current appearance.
///
/// An explicit Light or Dark choice ignores the system; System follows it.
#[must_use]
pub(crate) fn resolved_dark(preference: ThemeSetting, system_dark: bool) -> bool {
    match preference {
        ThemeSetting::Light => false,
        ThemeSetting::Dark => true,
        ThemeSetting::System => system_dark,
    }
}

/// One window's editable settings draft.
///
/// The draft starts from the committed settings. Theme and the five typography
/// numbers are owned by this panel; every other section follows the committed
/// value. A draft edit is validated and previewed through the shared session;
/// Save persists it and Cancel (or [`Self::reload`]) restores the committed
/// value and releases only this panel's preview.
pub(crate) struct SettingsPanel {
    owner: String,
    session: SharedSettings,
    /// Whether this window currently shows the settings page.
    open: bool,
    draft: Settings,
    numbers: [TextEdit; 5],
    error: Option<String>,
    status: Option<String>,
}

impl SettingsPanel {
    /// Creates a draft for the Rune window key `owner`.
    pub(crate) fn new(owner: impl Into<String>, session: SharedSettings) -> Self {
        let committed = { session.borrow().settings().clone() };
        let numbers = NumberField::ALL
            .map(|field| TextEdit::new(number_text(field.value(&committed.typography))));
        Self {
            owner: owner.into(),
            session,
            open: false,
            draft: committed,
            numbers,
            error: None,
            status: None,
        }
    }

    /// Whether this window shows the settings page instead of its document.
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Shows or hides the settings page. Closing keeps the draft so a reopen
    /// neither discards edits nor drops this window's preview.
    pub(crate) fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    /// The committed settings as the shared session holds them now, so a save
    /// from another window is visible immediately.
    fn committed(&self) -> Settings {
        self.session.borrow().settings().clone()
    }

    /// The draft settings, including edits not yet saved.
    pub(crate) fn draft(&self) -> &Settings {
        &self.draft
    }

    /// Whether the draft differs from the committed settings on a value this
    /// page shows, including one another window saved since this panel last
    /// refreshed.
    pub(crate) fn dirty(&self) -> bool {
        let committed = self.committed();
        self.draft.appearance != committed.appearance
            || self.draft.typography != committed.typography
    }

    /// The last rejected draft or save, if any.
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The last successful save notice, if any.
    pub(crate) fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// The short-text model for one typography field. These are chrome
    /// fields, never document buffers.
    pub(crate) fn number_edit(&mut self, field: NumberField) -> &mut TextEdit {
        &mut self.numbers[field.index()]
    }

    fn number_text(&self, field: NumberField) -> &str {
        &self.numbers[field.index()].text
    }

    fn number_edit_text(&self, field: NumberField) -> &TextEdit {
        &self.numbers[field.index()]
    }

    /// The settings currently applied, including this or another window's
    /// preview.
    pub(crate) fn applied_settings(&self) -> Settings {
        self.session.borrow().applied().clone()
    }

    /// A short explanation of the applied preview, if any.
    pub(crate) fn preview_note(&self) -> Option<String> {
        let session = self.session.borrow();
        session.preview_owner().map(|owner| {
            if owner == self.owner {
                "Previewing unsaved changes.".to_owned()
            } else {
                "Another window is previewing unsaved settings. Save here to replace it.".to_owned()
            }
        })
    }

    /// The store's non-destructive load warning, if any.
    pub(crate) fn notice(&self) -> Option<SettingsNotice> {
        self.session.borrow().notice().cloned()
    }

    /// Selects a theme choice and validates the whole draft as a preview.
    pub(crate) fn set_theme(&mut self, theme: ThemeSetting) -> bool {
        self.draft.appearance.theme = theme;
        self.preview_draft()
    }

    /// Parses the short-text fields, sets them on the draft and validates and
    /// applies the result as a preview without writing the settings file.
    ///
    /// A non-numeric field or a value rejected by `pica-settings` leaves the
    /// applied preview and the committed settings untouched and records the
    /// error on this panel.
    pub(crate) fn preview_draft(&mut self) -> bool {
        let next = match self.draft_from_fields() {
            Ok(next) => next,
            Err(error) => {
                self.reject(error);
                return false;
            }
        };
        let owner = self.owner.clone();
        let result = self.session.borrow_mut().preview(owner, next.clone());
        match result {
            Ok(()) => {
                self.draft = next;
                self.error = None;
                self.status = None;
                true
            }
            Err(error) => {
                self.reject(error.to_string());
                false
            }
        }
    }

    /// Validates and atomically persists the draft through the shared store.
    ///
    /// Returns `true` only when the file and the committed value now hold the
    /// draft. A rejection keeps the committed value and the applied preview.
    pub(crate) fn save(&mut self) -> bool {
        let next = match self.draft_from_fields() {
            Ok(next) => next,
            Err(error) => {
                self.reject(error);
                return false;
            }
        };
        // A save is a new baseline: rebuild the short-text models from the
        // persisted values rather than from stale intermediate text.
        let result = self.session.borrow_mut().save(next);
        match result {
            Ok(change) => {
                self.draft = change.current;
                self.refresh_numbers();
                self.error = None;
                self.status = Some("Settings saved.".to_owned());
                true
            }
            Err(error) => {
                self.reject(error.to_string());
                false
            }
        }
    }

    /// Restores this panel's draft from the committed settings and releases
    /// only this panel's preview.
    pub(crate) fn reload(&mut self) {
        let committed = self.committed();
        self.session.borrow_mut().cancel_preview(&self.owner);
        self.draft = committed;
        self.refresh_numbers();
        self.error = None;
        self.status = None;
    }

    /// Validates the page's owned values on top of the settings committed
    /// right now, so a save from another window is never reverted on the
    /// sections this page does not show.
    fn draft_from_fields(&self) -> Result<Settings, String> {
        let mut next = self.committed();
        next.appearance = self.draft.appearance;
        for field in NumberField::ALL {
            let value = field.parse(self.number_text(field))?;
            field.set(&mut next.typography, value);
        }
        Ok(next)
    }

    fn refresh_numbers(&mut self) {
        for field in NumberField::ALL {
            let text = number_text(field.value(&self.draft.typography));
            self.numbers[field.index()] = TextEdit::new(text);
        }
    }

    fn reject(&mut self, message: String) {
        self.error = Some(message);
        self.status = None;
    }
}

impl Drop for SettingsPanel {
    /// A closed window must not leave its preview applied with no owner left
    /// to cancel it; another window's preview is untouched.
    fn drop(&mut self) {
        if let Ok(mut session) = self.session.try_borrow_mut() {
            session.cancel_preview(&self.owner);
        }
    }
}

fn number_text(value: f32) -> String {
    format!("{value}")
}

type PanelLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut SettingsPanel>;

/// Builds the Rune settings page for one window.
///
/// `lens` locates this window's panel inside the host state; it is called from
/// press and text-change handlers. The page previews through the shared
/// session and only Save persists.
pub(crate) fn view<S: 'static>(
    panel: &SettingsPanel,
    cx: &mut Cx<S>,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsPanel + 'static,
) -> El {
    let lens: PanelLens<S> = Rc::new(lens);
    let applied = panel.applied_settings();
    let theme = workbench_theme(&applied, cx.system_dark());
    let current_theme = panel.draft().appearance.theme;

    let mut choices = row()
        .key(THEME_GROUP_KEY)
        .role("radiogroup")
        .label("Theme")
        .orientation(Orientation::Horizontal)
        .focus_group()
        .gap(2.0);
    let count = THEME_CHOICES.len();
    for (index, (setting, key, label)) in THEME_CHOICES.into_iter().enumerate() {
        choices = choices.child(theme_option(
            setting,
            key,
            label,
            index,
            count,
            current_theme,
            theme,
            Rc::clone(&lens),
        ));
    }

    let mut numbers = col().w_full().gap(10.0);
    for field in NumberField::ALL {
        numbers = numbers.child(number_row(field, panel, theme, Rc::clone(&lens)));
    }

    let sample = col()
        .w_full()
        .gap(applied.typography.paragraph_spacing.max(0.0))
        .child(
            text(TYPOGRAPHY_SAMPLE)
                .key(TYPOGRAPHY_SAMPLE_KEY)
                .font(theme.source)
                .color(theme.ink)
                .wrap(),
        )
        .child(
            text("Typography preview")
                .font(theme.detail)
                .color(theme.muted)
                .a11y_hidden(),
        );

    let mut body = col()
        .key(SETTINGS_BODY_KEY)
        .role("region")
        .label("Settings sections")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(22.0)
        .scroll(ScrollSpec::default())
        .child(section(
            "Appearance",
            "Follow the system appearance, or keep light or dark explicitly.",
            theme,
        ))
        .child(choices)
        .child(section(
            "Typography",
            "Persisted document metrics; every value is validated by pica-settings.",
            theme,
        ))
        .child(numbers)
        .child(sample);
    if let Some(notice) = panel.notice() {
        body = body.child(
            text(notice.message)
                .key(SETTINGS_LOAD_NOTICE_KEY)
                .font(theme.detail)
                .color(theme.muted)
                .wrap(),
        );
    }

    let mut footer = col().w_full().gap(8.0);
    if let Some(note) = panel.preview_note() {
        footer = footer.child(
            text(note)
                .key(SETTINGS_PREVIEW_NOTE_KEY)
                .font(theme.detail)
                .color(theme.muted)
                .wrap(),
        );
    }
    if let Some(error) = panel.error() {
        footer = footer.child(
            text(error.to_owned())
                .key(SETTINGS_MESSAGE_KEY)
                .role("alert")
                .font(theme.detail)
                .color(theme.error)
                .wrap(),
        );
    } else if let Some(status) = panel.status() {
        footer = footer.child(
            text(status.to_owned())
                .key(SETTINGS_MESSAGE_KEY)
                .role("status")
                .font(theme.detail)
                .color(theme.saved)
                .wrap(),
        );
    }

    let save_lens = Rc::clone(&lens);
    let save = control_button(SETTINGS_SAVE_KEY, "Save settings", theme)
        .default_button()
        .on_press_tx(move |host, tx| {
            let panel = save_lens(host);
            if panel.save() {
                tx.announce("Settings saved", LiveRegion::Polite);
            } else if let Some(error) = panel.error() {
                let message = error.to_owned();
                tx.announce(message, LiveRegion::Assertive);
            }
        });
    let cancel_lens = Rc::clone(&lens);
    let cancel = control_button(SETTINGS_CANCEL_KEY, "Cancel", theme)
        .on_press_tx(move |host, _tx| cancel_lens(host).reload());
    let close_lens = Rc::clone(&lens);
    let close = control_button(SETTINGS_CLOSE_KEY, "Close settings", theme)
        .on_press_tx(move |host, _tx| close_lens(host).set_open(false));

    col()
        .key(SETTINGS_PANEL_KEY)
        .role("region")
        .label("Settings")
        .w_full()
        .h_full()
        .fill(theme.canvas)
        .px(24.0)
        .py(20.0)
        .gap(16.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(16.0)
                .child(
                    text("Settings")
                        .key("settings-title")
                        .role("heading")
                        .level(1)
                        .font(theme.title)
                        .color(theme.ink),
                )
                .child(
                    row()
                        .items_center()
                        .gap(12.0)
                        .child(
                            text(if panel.dirty() {
                                "Unsaved changes"
                            } else {
                                "Up to date"
                            })
                            .font(theme.detail)
                            .color(theme.muted)
                            .a11y_hidden(),
                        )
                        .child(close),
                ),
        )
        .child(body)
        .child(
            footer
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(save)
                        .child(cancel),
                )
                .child(el().w_full().h(1.0).fill(theme.rule)),
        )
}

fn section(title: &'static str, description: &'static str, theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .gap(4.0)
        .child(text(title).font(theme.ui).color(theme.ink))
        .child(
            text(description)
                .font(theme.detail)
                .color(theme.muted)
                .wrap(),
        )
}

#[allow(clippy::too_many_arguments)]
fn theme_option<S: 'static>(
    setting: ThemeSetting,
    key: &'static str,
    label: &'static str,
    index: usize,
    count: usize,
    current: ThemeSetting,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let selected = setting == current;
    row()
        .key(key)
        .role("radio")
        .label(label)
        .checked(selected)
        .focus_selected(selected)
        .position_in_set(index + 1, count)
        .focusable(true)
        .min_h(30.0)
        .px(12.0)
        .center()
        .radius(4.0)
        .fill(if selected {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .hover(theme.hover)
        .press(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .press_on_return()
        .on_press_tx(move |host, _tx| {
            lens(host).set_theme(setting);
        })
        .child(
            text(label)
                .font(theme.detail)
                .color(if selected { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
}

fn number_row<S: 'static>(
    field: NumberField,
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let edit_lens = Rc::clone(&lens);
    let change_lens = Rc::clone(&lens);
    let submit_lens = Rc::clone(&lens);
    let input = text_input(panel.number_edit_text(field), theme.ui)
        .key(field.key())
        .role("textbox")
        .label(field.label())
        .help("Validated when applied; invalid values are not saved.")
        .single_line()
        .input_mode(InputMode::Decimal)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w(120.0)
        .h(30.0)
        .px(8.0)
        .fill(theme.paper)
        .outline(1.0, 0.0, theme.rule)
        .radius(4.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(move |host| edit_lens(host).number_edit(field))
        .on_input_change(move |host, _tx| {
            change_lens(host).preview_draft();
        })
        .on_submit(move |host, _tx| {
            submit_lens(host).save();
        });
    row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(16.0)
        .child(text(field.label()).font(theme.detail).color(theme.ink))
        .child(input)
}

fn control_button(key: &'static str, label: &'static str, theme: WorkbenchTheme) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .min_h(32.0)
        .px(14.0)
        .center()
        .radius(4.0)
        .fill(theme.active_tab)
        .hover(theme.hover)
        .press(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .child(
            text(label)
                .font(theme.detail)
                .color(theme.ink)
                .a11y_hidden(),
        )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use rune::{ElementInfo, Env, Key, KeyEvent, Runtime};
    use tempfile::tempdir;

    use super::*;

    fn session() -> SharedSettings {
        Rc::new(RefCell::new(SettingsSession::in_memory()))
    }

    fn panel(owner: &str, session: &SharedSettings) -> SettingsPanel {
        SettingsPanel::new(owner, Rc::clone(session))
    }

    #[test]
    fn theme_preference_resolves_explicitly_and_through_the_system() {
        assert!(!resolved_dark(ThemeSetting::Light, true));
        assert!(!resolved_dark(ThemeSetting::Light, false));
        assert!(resolved_dark(ThemeSetting::Dark, true));
        assert!(resolved_dark(ThemeSetting::Dark, false));
        assert!(resolved_dark(ThemeSetting::System, true));
        assert!(!resolved_dark(ThemeSetting::System, false));
    }

    #[test]
    fn workbench_theme_uses_the_resolved_palette_and_typography() {
        let mut settings = Settings::default();
        settings.typography.font_size = 20.0;
        settings.typography.line_height = 2.0;
        settings.typography.letter_spacing = 1.5;

        let light = workbench_theme(&settings, true);
        assert_eq!(light.paper, WorkbenchTheme::new(false).paper);
        assert_eq!(light.source.size, 20.0);
        assert_eq!(light.source.line_px(), 40.0);
        assert_eq!(light.source.tracking, 1.5);
        assert_eq!(light.ui.size, 13.0 * 20.0 / FONT_SIZE_DEFAULT);

        settings.appearance.theme = ThemeSetting::Dark;
        assert_eq!(
            workbench_theme(&settings, false).canvas,
            WorkbenchTheme::new(true).canvas
        );

        settings.appearance.theme = ThemeSetting::System;
        assert_eq!(
            workbench_theme(&settings, true).canvas,
            WorkbenchTheme::new(true).canvas
        );
        assert_eq!(
            workbench_theme(&settings, false).canvas,
            WorkbenchTheme::new(false).canvas
        );
    }

    #[test]
    fn a_valid_draft_previews_and_saves_through_the_store() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let session = Rc::new(RefCell::new(SettingsSession::load(&path)));
        let mut panel = panel("main", &session);

        panel.number_edit(NumberField::FontSize).replace_text("20");
        assert!(panel.preview_draft());
        assert_eq!(session.borrow().applied().typography.font_size, 20.0);
        assert_eq!(session.borrow().settings().typography.font_size, 16.0);
        assert_eq!(session.borrow().preview_owner(), Some("main"));
        assert!(panel.dirty());

        assert!(panel.save());
        assert_eq!(session.borrow().settings().typography.font_size, 20.0);
        assert_eq!(session.borrow().preview_owner(), None);
        assert_eq!(panel.status(), Some("Settings saved."));
        assert!(!panel.dirty());
        assert_eq!(
            SettingsStore::load(&path).settings().typography.font_size,
            20.0
        );
    }

    #[test]
    fn an_out_of_range_draft_is_rejected_by_pica_settings_validation() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let session = Rc::new(RefCell::new(SettingsSession::load(&path)));
        let mut panel = panel("main", &session);
        let committed = session.borrow().settings().clone();

        panel.number_edit(NumberField::FontSize).replace_text("40");
        assert!(!panel.preview_draft());
        let error = panel.error().unwrap().to_owned();
        assert!(error.contains("typography.font_size"), "{error}");
        assert_eq!(session.borrow().applied(), &committed);
        assert_eq!(session.borrow().preview_owner(), None);

        assert!(!panel.save());
        assert_eq!(session.borrow().settings(), &committed);
        assert!(
            !path.exists(),
            "a rejected draft never creates the settings file"
        );
    }

    #[test]
    fn non_numeric_and_non_finite_text_are_rejected() {
        let session = session();
        let mut panel = panel("main", &session);

        panel
            .number_edit(NumberField::LineHeight)
            .replace_text("wide");
        assert!(!panel.preview_draft());
        assert!(
            panel
                .error()
                .is_some_and(|error| error.contains("typography.line_height")
                    && error.contains("must be a number"))
        );

        panel
            .number_edit(NumberField::LineHeight)
            .replace_text("NaN");
        assert!(!panel.preview_draft());
        assert!(
            panel
                .error()
                .is_some_and(|error| error.contains("typography.line_height"))
        );
        assert_eq!(session.borrow().preview_owner(), None);
    }

    #[test]
    fn preview_ownership_transfers_and_only_the_owner_can_cancel() {
        let session = session();
        let mut first = panel("workspace-1", &session);
        let mut second = panel("workspace-2", &session);

        assert!(first.set_theme(ThemeSetting::Dark));
        assert_eq!(session.borrow().preview_owner(), Some("workspace-1"));
        assert_eq!(
            session.borrow().applied().appearance.theme,
            ThemeSetting::Dark
        );

        assert!(second.set_theme(ThemeSetting::System));
        assert_eq!(session.borrow().preview_owner(), Some("workspace-2"));
        first.reload();
        assert_eq!(session.borrow().preview_owner(), Some("workspace-2"));
        assert_eq!(
            session.borrow().applied().appearance.theme,
            ThemeSetting::System
        );

        second.reload();
        assert_eq!(session.borrow().preview_owner(), None);
        assert_eq!(
            session.borrow().applied().appearance.theme,
            Settings::default().appearance.theme
        );
    }

    struct App {
        panel: SettingsPanel,
    }

    fn app_view(state: &App, cx: &mut Cx<App>) -> El {
        view(&state.panel, cx, |state| &mut state.panel)
    }

    fn runtime(panel: SettingsPanel) -> Runtime<App> {
        let mut runtime =
            Runtime::new(App { panel }, app_view, (900.0, 700.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime
    }

    fn element(runtime: &Runtime<App>, key: &str) -> ElementInfo {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
            .unwrap_or_else(|| panic!("missing element {key:?}"))
    }

    /// Runs queued handlers, then lets colour and layout springs settle so
    /// assertions see the presented end state instead of a transition frame.
    fn settle(runtime: &mut Runtime<App>) {
        runtime.frame(1.0 / 60.0);
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
    }

    #[test]
    fn view_selects_dark_saves_and_repaints_with_rune_tokens() {
        let session = session();
        let mut runtime = runtime(panel("main", &session));
        assert!(element(&runtime, "settings-theme-light").item_selected);
        assert_eq!(
            element(&runtime, SETTINGS_PANEL_KEY).fill,
            WorkbenchTheme::new(false).canvas
        );

        runtime.click("settings-theme-dark");
        settle(&mut runtime);
        assert_eq!(
            runtime.state.panel.draft().appearance.theme,
            ThemeSetting::Dark
        );
        assert!(element(&runtime, "settings-theme-dark").item_selected);
        assert!(!element(&runtime, "settings-theme-light").item_selected);
        assert_eq!(
            element(&runtime, SETTINGS_PANEL_KEY).fill,
            WorkbenchTheme::new(true).canvas
        );
        assert_eq!(session.borrow().preview_owner(), Some("main"));

        runtime.click("settings-save");
        settle(&mut runtime);
        assert_eq!(
            session.borrow().settings().appearance.theme,
            ThemeSetting::Dark
        );
        assert_eq!(session.borrow().preview_owner(), None);
        assert_eq!(runtime.state.panel.status(), Some("Settings saved."));
        assert_eq!(element(&runtime, SETTINGS_MESSAGE_KEY).role, "status");
    }

    #[test]
    fn view_follows_the_system_choice_and_shows_the_typography_preview() {
        let session = session();
        let mut runtime = runtime(panel("main", &session));
        runtime.click("settings-theme-system");
        settle(&mut runtime);
        assert_eq!(
            runtime.state.panel.draft().appearance.theme,
            ThemeSetting::System
        );
        assert_eq!(
            element(&runtime, SETTINGS_PANEL_KEY).fill,
            WorkbenchTheme::new(true).canvas,
            "the headless host reports a dark system appearance"
        );
        let sample = element(&runtime, TYPOGRAPHY_SAMPLE_KEY);
        assert_eq!(sample.text.as_deref(), Some(TYPOGRAPHY_SAMPLE));
        assert_eq!(
            sample.text_style.map(|style| style.size),
            Some(runtime.state.panel.applied_settings().typography.font_size)
        );
    }

    #[test]
    fn view_rejects_invalid_short_text_through_rune_events() {
        let session = session();
        let mut runtime = runtime(panel("main", &session));
        runtime
            .state
            .panel
            .number_edit(NumberField::FontSize)
            .replace_text("");
        runtime.invalidate();
        runtime.frame(0.0);

        runtime.click("settings-font-size");
        runtime.key(KeyEvent::from(Key::Text("0".to_owned())));
        settle(&mut runtime);

        let message = element(&runtime, SETTINGS_MESSAGE_KEY);
        assert_eq!(message.role, "alert");
        assert!(
            message
                .text
                .as_deref()
                .is_some_and(|text| text.contains("typography.font_size"))
        );
        assert_eq!(session.borrow().applied().typography.font_size, 16.0);
        assert_eq!(session.borrow().preview_owner(), None);

        runtime.click("settings-save");
        settle(&mut runtime);
        assert_eq!(session.borrow().settings().typography.font_size, 16.0);
        assert!(
            runtime
                .state
                .panel
                .error()
                .is_some_and(|error| error.contains("typography.font_size"))
        );
    }
}
