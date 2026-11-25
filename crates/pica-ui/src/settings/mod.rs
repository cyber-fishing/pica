//! Shared settings state and the GPUI settings page. The durable model lives
//! in `pica-settings`; this module only applies and announces successful saves.

mod view;

use gpui::{App, AppContext, Context, Entity, EventEmitter, Global, SharedString};
use pica_settings::{Settings, SettingsChange, SettingsError, SettingsStore, ThemeSetting};

pub use view::{SettingsPanel, SettingsPanelEvent};

use crate::shell::ThemeChoice;

/// A successful settings replacement, visible to every subscribed window.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingsEvent {
    /// The new value has been persisted and applied globally.
    Changed(SettingsChange),
}

/// The application-wide settings entity. Every window's panel clones this
/// entity, while the theme globals are derived only from successful saves.
pub struct SettingsManager {
    store: SettingsStore,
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
            last_error: None,
        });
        cx.set_global(SettingsGlobal(manager.clone()));
        cx.refresh_windows();
        manager
    }

    /// Returns the installed entity, or installs an isolated in-memory store.
    /// The desktop launcher installs the real user store before this fallback.
    pub fn ensure(cx: &mut App) -> Entity<Self> {
        if let Some(manager) = Self::global(cx) {
            return manager;
        }
        Self::install(SettingsStore::in_memory(), cx)
    }

    /// The shared entity, if the application has installed one.
    #[must_use]
    pub fn global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<SettingsGlobal>()
            .map(|global| global.0.clone())
    }

    /// The validated settings currently applied.
    #[must_use]
    pub fn settings(&self) -> &Settings {
        self.store.settings()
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
                if change.previous != change.current {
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

    /// Toggles the persisted theme through the same save/event path as the
    /// settings page. An app without a manager retains the standalone action.
    pub fn toggle_theme(cx: &mut App) {
        if let Some(manager) = Self::global(cx) {
            manager.update(cx, |manager, cx| {
                let mut next = manager.settings().clone();
                next.theme = match next.theme {
                    ThemeSetting::Light => ThemeSetting::Dark,
                    ThemeSetting::Dark => ThemeSetting::Light,
                };
                let _ = manager.save(next, cx);
            });
        } else {
            ThemeChoice::toggle(cx);
        }
    }
}

impl From<ThemeSetting> for ThemeChoice {
    fn from(setting: ThemeSetting) -> Self {
        match setting {
            ThemeSetting::Light => Self::Light,
            ThemeSetting::Dark => Self::Dark,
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
    let choice = ThemeChoice::from(settings.theme);
    let mut theme = choice.theme();
    theme.base_font_size = settings.typography.font_size;
    theme.line_height_ratio = settings.typography.line_height;
    theme.block_spacing = settings.typography.paragraph_spacing;
    theme.leaf_spacing = settings.typography.leaf_spacing;
    theme.letter_spacing = settings.typography.letter_spacing;
    theme.install(cx);
    cx.set_global(choice);
}
