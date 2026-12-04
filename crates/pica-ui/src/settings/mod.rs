//! Shared settings state and the GPUI settings page. The durable model lives
//! in `pica-settings`; this module applies validated previews and announces
//! previews, cancellations and successful saves.

mod preview;
mod view;

use gpui::{
    App, AppContext, Context, Entity, EntityId, EventEmitter, Global, SharedString,
    WindowAppearance,
};
use pica_settings::{
    Language, LayoutSettings, Settings, SettingsChange, SettingsError, SettingsStore, ThemeSetting,
    ZoomStep, zoomed_font_size,
};

pub use view::{
    BuildInfo, MCP_GUIDE_URL, STATUS_PAGE_URL, SettingsPanel, SettingsPanelEvent, SettingsSection,
};

use crate::components::ToastKind;
use crate::official_plugins::ActivePlugins;
use crate::shell::ThemeChoice;

/// A settings replacement or draft-preview transition visible to every window.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingsEvent {
    /// The new value has been persisted and applied globally.
    Changed(SettingsChange),
    /// Only global layout changed; typography, theme and other drafts stay as-is.
    LayoutChanged(SettingsChange),
    /// The committed Live identity registry changed.
    McpCredentialsChanged(SettingsChange),
    /// One setting was changed from outside the settings page (editor zoom,
    /// theme toggle). Open drafts merge the committed change field by field.
    Adjusted(Adjustment, SettingsChange),
    /// A validated draft is applied in memory but has not been persisted.
    Previewed(Settings),
    /// A draft was discarded and the committed value is visible again.
    PreviewCancelled(Settings),
}

/// A single setting changed outside the settings page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Adjustment {
    /// The editor font size, in pixels.
    FontSize(f32),
    /// The theme selection.
    Theme(ThemeSetting),
}

impl Adjustment {
    /// Writes this one setting into `settings`.
    pub fn apply(self, settings: &mut Settings) {
        match self {
            Self::FontSize(size) => settings.typography.font_size = size,
            Self::Theme(theme) => settings.appearance.theme = theme,
        }
    }
}

/// The single application-wide preview and the panel allowed to cancel it.
#[derive(Clone, Debug)]
struct SettingsPreview {
    owner: EntityId,
    settings: Settings,
}

/// The application-wide settings entity. Every window's panel clones this
/// entity; theme globals reflect either the committed value or a validated draft.
pub struct SettingsManager {
    store: SettingsStore,
    preview: Option<SettingsPreview>,
    last_error: Option<SharedString>,
}

impl EventEmitter<SettingsEvent> for SettingsManager {}

#[derive(Clone)]
struct SettingsGlobal(Entity<SettingsManager>);

impl Global for SettingsGlobal {}

impl SettingsManager {
    /// Installs `store` as the application-wide source and applies its theme
    /// and typography before any workbench window is opened.
    pub fn install(store: SettingsStore, cx: &mut App) -> Entity<Self> {
        cx.set_global(ActivePlugins(store.settings().plugins.clone()));
        crate::i18n::install(store.settings().general.language, cx);
        apply_theme(store.settings(), cx);
        let manager = cx.new(|_| Self {
            store,
            preview: None,
            last_error: None,
        });
        cx.set_global(SettingsGlobal(manager.clone()));
        crate::keymap::reload_plugin_bindings(cx);
        cx.refresh_windows();
        manager
    }

    /// Returns the installed entity, or installs an isolated in-memory store.
    /// The desktop launcher installs the real user store before this fallback,
    /// so only tests and embedders reach it; it speaks English instead of
    /// following the host's language, so nothing depends on the machine.
    pub fn ensure(cx: &mut App) -> Entity<Self> {
        if let Some(manager) = Self::global(cx) {
            return manager;
        }
        let mut store = SettingsStore::in_memory();
        let mut english = store.settings().clone();
        english.general.language = Language::English;
        let applied = store.set_runtime(english);
        debug_assert!(
            applied.is_ok(),
            "the default settings in English must validate"
        );
        Self::install(store, cx)
    }

    /// The shared entity, if the application has installed one.
    #[must_use]
    pub fn global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<SettingsGlobal>()
            .map(|global| global.0.clone())
    }

    /// The validated settings currently committed, excluding draft previews.
    #[must_use]
    pub fn settings(&self) -> &Settings {
        self.store.settings()
    }

    /// The validated settings currently applied, including a draft preview.
    #[must_use]
    pub fn applied(&self) -> &Settings {
        self.preview
            .as_ref()
            .map(|preview| &preview.settings)
            .unwrap_or_else(|| self.store.settings())
    }

    /// The panel whose Cancel/reload may release the current preview.
    #[must_use]
    pub fn preview_owner(&self) -> Option<EntityId> {
        self.preview.as_ref().map(|preview| preview.owner)
    }

    /// The backing store, including its load notice and optional path.
    #[must_use]
    pub fn store(&self) -> &SettingsStore {
        &self.store
    }

    /// The last rejected save, cleared by a successful replacement.
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_ref().map(SharedString::as_ref)
    }

    /// Validates and applies a draft without writing it. The latest preview
    /// transfers ownership, including when another panel previews the same
    /// values; only that owner can cancel it without saving.
    pub fn preview(
        &mut self,
        owner: EntityId,
        next: Settings,
        cx: &mut Context<Self>,
    ) -> Result<(), SettingsError> {
        next.validate()?;
        if self
            .preview
            .as_ref()
            .is_some_and(|preview| preview.owner == owner && preview.settings == next)
        {
            return Ok(());
        }
        apply_theme(&next, cx);
        self.preview = Some(SettingsPreview {
            owner,
            settings: next.clone(),
        });
        cx.emit(SettingsEvent::Previewed(next));
        cx.refresh_windows();
        Ok(())
    }

    /// Releases this panel's preview and reapplies committed settings. Another
    /// panel's owner token leaves both the preview and applied theme untouched.
    pub fn cancel_preview(&mut self, owner: EntityId, cx: &mut Context<Self>) -> bool {
        if self.preview_owner() != Some(owner) {
            return false;
        }
        self.preview = None;
        let committed = self.store.settings().clone();
        apply_theme(&committed, cx);
        cx.emit(SettingsEvent::PreviewCancelled(committed));
        cx.refresh_windows();
        true
    }

    /// Re-resolves a system-following committed or previewed theme after the
    /// operating system changes appearance. Explicit themes do no work.
    pub fn system_appearance_changed(&mut self, cx: &mut Context<Self>) {
        if self.applied().appearance.theme == ThemeSetting::System {
            let applied = self.applied().clone();
            apply_theme(&applied, cx);
            cx.refresh_windows();
        }
    }

    /// Atomically persists and then applies `next`. No event or theme change
    /// is published on validation or I/O failure.
    pub fn save(
        &mut self,
        next: Settings,
        cx: &mut Context<Self>,
    ) -> Result<SettingsChange, SettingsError> {
        match self.store.save(next) {
            Ok(change) => {
                self.last_error = None;
                let previewed = self.preview.take().is_some();
                if change.previous != change.current || previewed {
                    if change.previous.plugins != change.current.plugins {
                        cx.set_global(ActivePlugins(change.current.plugins.clone()));
                        cx.defer(crate::keymap::reload_plugin_bindings);
                    }
                    if change.language_changed() {
                        crate::i18n::install(change.current.general.language, cx);
                    }
                    apply_theme(&change.current, cx);
                    cx.emit(SettingsEvent::Changed(change.clone()));
                    cx.refresh_windows();
                }
                Ok(change)
            }
            Err(error) => {
                self.last_error = Some(error.to_string().into());
                cx.notify();
                Err(error)
            }
        }
    }

    /// Persists credential changes immediately, including revocation, while
    /// keeping typography previews and unsaved window drafts active.
    ///
    /// # Errors
    ///
    /// Returns the settings validation or persistence failure.
    pub fn save_mcp_credentials(
        &mut self,
        credentials: pica_settings::McpCredentials,
        cx: &mut Context<Self>,
    ) -> Result<(), SettingsError> {
        let mut next = self.store.settings().clone();
        next.mcp.credentials = credentials;
        match self.store.save(next) {
            Ok(change) => {
                self.last_error = None;
                if let Some(preview) = &mut self.preview {
                    preview.settings.mcp.credentials = change.current.mcp.credentials.clone();
                }
                if change.previous.mcp.credentials != change.current.mcp.credentials {
                    cx.emit(SettingsEvent::McpCredentialsChanged(change));
                    cx.refresh_windows();
                }
                Ok(())
            }
            Err(error) => {
                self.last_error = Some(error.to_string().into());
                cx.notify();
                Err(error)
            }
        }
    }

    /// Atomically persists only global layout preferences. Unlike [`Self::save`]
    /// this neither applies a theme nor commits/cancels a typography preview, so
    /// ending a drag cannot invalidate editor layout caches or overwrite an open
    /// settings draft.
    pub fn save_layout(
        &mut self,
        layout: LayoutSettings,
        cx: &mut Context<Self>,
    ) -> Result<SettingsChange, SettingsError> {
        let mut next = self.store.settings().clone();
        next.layout = layout;
        match self.store.save(next) {
            Ok(change) => {
                self.last_error = None;
                if let Some(preview) = &mut self.preview {
                    preview.settings.layout = layout;
                }
                if change.layout_changed() {
                    cx.emit(SettingsEvent::LayoutChanged(change.clone()));
                    cx.refresh_windows();
                }
                Ok(change)
            }
            Err(error) => {
                self.last_error = Some(error.to_string().into());
                cx.notify();
                Err(error)
            }
        }
    }

    /// Persists one changed setting without touching the rest of an open
    /// settings draft: the adjustment is merged into the committed settings
    /// and into a live preview, then applied and announced as
    /// [`SettingsEvent::Adjusted`]. On failure nothing changes and the error
    /// is shown as a toast in the active window.
    fn adjust(adjustment: Adjustment, cx: &mut App) {
        let Some(manager) = Self::global(cx) else {
            return;
        };
        let failure = manager.update(cx, |manager, cx| {
            let previous_applied = manager.applied().clone();
            let mut next = manager.store.settings().clone();
            adjustment.apply(&mut next);
            match manager.store.save(next) {
                Ok(change) => {
                    manager.last_error = None;
                    if let Some(preview) = &mut manager.preview {
                        adjustment.apply(&mut preview.settings);
                    }
                    if change.previous != change.current || manager.applied() != &previous_applied {
                        let applied = manager.applied().clone();
                        apply_theme(&applied, cx);
                        cx.emit(SettingsEvent::Adjusted(adjustment, change));
                        cx.refresh_windows();
                    }
                    None
                }
                Err(error) => {
                    manager.last_error = Some(error.to_string().into());
                    cx.notify();
                    Some(error)
                }
            }
        });
        if let Some(error) = failure {
            let message = crate::i18n::text(
                "settings.adjust_failed",
                &[("error".to_owned(), error.to_string())],
                &format!("Cannot save the setting: {error}"),
            );
            // The action runs while its window is being updated; the toast
            // goes in once that is over.
            cx.defer(move |cx| {
                if let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) {
                    window
                        .update(cx, |_, window, cx| {
                            crate::components::toast(window, cx, ToastKind::Error, message);
                        })
                        .ok();
                }
            });
        }
    }

    /// Changes the editor font size by one zoom step, starting from the size
    /// on screen (a settings preview included), and persists it.
    pub fn zoom_editor(step: ZoomStep, cx: &mut App) {
        let Some(manager) = Self::global(cx) else {
            return;
        };
        let current = manager.read(cx).applied().typography.font_size;
        let size = zoomed_font_size(current, step);
        if size != current {
            Self::adjust(Adjustment::FontSize(size), cx);
        }
    }

    /// Toggles the persisted theme. An app without a manager retains the
    /// standalone action.
    pub fn toggle_theme(cx: &mut App) {
        if Self::global(cx).is_some() {
            let theme = match ThemeChoice::current(cx) {
                ThemeChoice::Light => ThemeSetting::Dark,
                ThemeChoice::Dark => ThemeSetting::Light,
            };
            Self::adjust(Adjustment::Theme(theme), cx);
        } else {
            ThemeChoice::toggle(cx);
        }
    }
}

impl From<ThemeChoice> for ThemeSetting {
    fn from(choice: ThemeChoice) -> Self {
        match choice {
            ThemeChoice::Light => Self::Light,
            ThemeChoice::Dark => Self::Dark,
        }
    }
}

fn apply_theme(settings: &Settings, cx: &mut App) {
    let choice = match settings.appearance.theme {
        ThemeSetting::Light => ThemeChoice::Light,
        ThemeSetting::Dark => ThemeChoice::Dark,
        ThemeSetting::System => match cx.window_appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeChoice::Dark,
            WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeChoice::Light,
        },
    };
    let mut theme = choice.theme();
    theme.base_font_size = settings.typography.font_size;
    theme.line_height_ratio = settings.typography.line_height;
    theme.block_spacing = settings.typography.paragraph_spacing;
    theme.leaf_spacing = settings.typography.leaf_spacing;
    theme.letter_spacing = settings.typography.letter_spacing;
    theme.install(cx);
    cx.set_global(choice);
}
