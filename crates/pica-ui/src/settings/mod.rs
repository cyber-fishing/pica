//! Shared settings state and the GPUI settings page. The durable model lives
//! in `pica-settings`; this module applies validated previews and announces
//! previews, cancellations and successful saves.

mod preview;
mod view;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, Global, SharedString, WindowAppearance,
};
use pica_settings::{
    Language, LayoutSettings, Settings, SettingsChange, SettingsError, SettingsStore, ThemeSetting,
    ZoomStep, zoomed_font_size,
};

pub use view::{SettingsPanel, SettingsPanelEvent, SettingsSection};

use crate::shell::ThemeChoice;

/// A settings replacement or draft-preview transition visible to every window.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingsEvent {
    /// The new value has been persisted and applied globally.
    Changed(SettingsChange),
    /// Only global layout changed; typography, theme and other drafts stay as-is.
    LayoutChanged(SettingsChange),
    /// A validated draft is applied in memory but has not been persisted.
    Previewed(Settings),
    /// A draft was discarded and the committed value is visible again.
    PreviewCancelled(Settings),
}

/// The application-wide settings entity. Every window's panel clones this
/// entity; theme globals reflect either the committed value or a validated draft.
pub struct SettingsManager {
    store: SettingsStore,
    preview: Option<Settings>,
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
        crate::i18n::install(store.settings().general.language, cx);
        apply_theme(store.settings(), cx);
        let manager = cx.new(|_| Self {
            store,
            preview: None,
            last_error: None,
        });
        cx.set_global(SettingsGlobal(manager.clone()));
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
            .unwrap_or_else(|| self.store.settings())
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

    /// Validates and applies a draft without writing it. Every editor observes
    /// the new theme immediately; `save` remains the only persistence path.
    pub fn preview(&mut self, next: Settings, cx: &mut Context<Self>) -> Result<(), SettingsError> {
        next.validate()?;
        if self.preview.as_ref() == Some(&next)
            || (self.preview.is_none() && self.store.settings() == &next)
        {
            return Ok(());
        }
        apply_theme(&next, cx);
        self.preview = Some(next.clone());
        cx.emit(SettingsEvent::Previewed(next));
        cx.refresh_windows();
        Ok(())
    }

    /// Drops any draft preview and reapplies the committed settings without
    /// touching the settings file.
    pub fn cancel_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview.take().is_some() {
            let committed = self.store.settings().clone();
            apply_theme(&committed, cx);
            cx.emit(SettingsEvent::PreviewCancelled(committed));
            cx.refresh_windows();
        }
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
                    preview.layout = layout;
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

    /// Changes the editor font size by one zoom step and persists it, the
    /// same path as the settings page. A failed save is shown on the page.
    pub fn zoom_editor(step: ZoomStep, cx: &mut App) {
        let Some(manager) = Self::global(cx) else {
            return;
        };
        manager.update(cx, |manager, cx| {
            let mut next = manager.settings().clone();
            let size = zoomed_font_size(next.typography.font_size, step);
            if size == next.typography.font_size {
                return;
            }
            next.typography.font_size = size;
            let _ = manager.save(next, cx);
        });
    }

    /// Toggles the persisted theme through the same save/event path as the
    /// settings page. An app without a manager retains the standalone action.
    pub fn toggle_theme(cx: &mut App) {
        if let Some(manager) = Self::global(cx) {
            manager.update(cx, |manager, cx| {
                let mut next = manager.settings().clone();
                next.appearance.theme = match ThemeChoice::current(cx) {
                    ThemeChoice::Light => ThemeSetting::Dark,
                    ThemeChoice::Dark => ThemeSetting::Light,
                };
                let _ = manager.save(next, cx);
            });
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
