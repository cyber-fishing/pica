use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use crate::pending_writes::PendingWrites;
use pica_settings::{
    GeometryUpdate, Settings, SettingsChange, SettingsError, SettingsNotice, SettingsStore,
};
use std::path::PathBuf;

/// The shared handle installed once per application and cloned into panels.
pub(crate) type SharedSettings = Rc<RefCell<SettingsSession>>;

/// Creates the application's shared session from the platform user config.
///
/// Load warnings stay non-destructive: they surface through
/// [`SettingsSession::notice`] and nothing is written until Save.
pub(crate) fn user_settings() -> SharedSettings {
    Rc::new(RefCell::new(SettingsSession::user()))
}

/// A session over one explicit settings file, used by tests and `--self-test`
/// so isolated runs never touch the platform user configuration.
pub(crate) fn session_at(path: impl Into<std::path::PathBuf>) -> SharedSettings {
    Rc::new(RefCell::new(SettingsSession::load(path)))
}

/// An isolated session without a durable file, for UI tests and benchmarks.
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
    revision: u64,
    async_layout_io: bool,
    layout_writer: PendingWrites<(PathBuf, GeometryUpdate)>,
}

/// One validated preview and the Rune window key that applied it.
struct Preview {
    owner: String,
    settings: Arc<Settings>,
}

impl SettingsSession {
    fn user() -> Self {
        let mut session = Self::from_store(SettingsStore::user());
        session.async_layout_io = true;
        session
    }

    pub(super) fn load(path: impl Into<std::path::PathBuf>) -> Self {
        Self::from_store(SettingsStore::load(path))
    }

    pub(super) fn in_memory() -> Self {
        Self::from_store(SettingsStore::in_memory())
    }

    fn from_store(store: SettingsStore) -> Self {
        Self {
            store,
            preview: None,
            revision: 1,
            async_layout_io: false,
            layout_writer: PendingWrites::new(
                "pica-settings-layout-io",
                |(path, edits): (PathBuf, GeometryUpdate)| edits.save(&path).is_ok(),
            ),
        }
    }

    /// Monotonic counter incremented whenever the effective applied settings change.
    #[must_use]
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Ensures the backing `settings.toml` exists on disk (if file-backed) and
    /// returns its path.
    pub(crate) fn ensure_file_exists(&self) -> Result<Option<PathBuf>, SettingsError> {
        self.store.ensure_file_exists()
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

    /// A shared immutable snapshot for rendering and event handlers. No
    /// session borrow is held while callbacks access the rest of the window.
    pub(crate) fn applied_snapshot(&self) -> Arc<Settings> {
        self.preview
            .as_ref()
            .map_or_else(|| self.store.snapshot(), |p| Arc::clone(&p.settings))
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
            if self.preview.take().is_some() {
                self.revision = self.revision.wrapping_add(1);
            }
            return Ok(());
        }
        self.preview = Some(Preview {
            owner: owner.into(),
            settings: Arc::new(next),
        });
        self.revision = self.revision.wrapping_add(1);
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
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Prompt edits persist immediately. Do not commit or discard an unrelated
    /// appearance or editor preview, including one owned by another window.
    pub(super) fn save_prompts(
        &mut self,
        prompts: pica_settings::AiPromptsSettings,
    ) -> Result<SettingsChange, SettingsError> {
        let mut next = self.store.settings().clone();
        next.ai_prompts = prompts;
        self.layout_writer.flush();
        let change = self.store.save(next)?;
        if let Some(preview) = &mut self.preview {
            Arc::make_mut(&mut preview.settings).ai_prompts = change.current.ai_prompts.clone();
        }
        self.revision = self.revision.wrapping_add(1);
        Ok(change)
    }

    /// Atomically persists `next` through [`SettingsStore::save`], the only
    /// validation and write path. On failure the committed value, the applied
    /// preview and the file stay untouched.
    ///
    /// # Errors
    ///
    /// Returns the store's validation or persistence failure.
    pub(crate) fn save(&mut self, next: Settings) -> Result<SettingsChange, SettingsError> {
        self.layout_writer.flush();
        let change = self.store.save(next)?;
        self.preview = None;
        self.revision = self.revision.wrapping_add(1);
        Ok(change)
    }

    /// Reloads committed settings from disk when this session is file-backed,
    /// discarding any active unsaved preview so CLI edits take effect live.
    pub(crate) fn reload_from_disk(&mut self) -> Result<bool, SettingsError> {
        let Some(path) = self.store.path().map(std::path::Path::to_path_buf) else {
            return Ok(false);
        };
        self.layout_writer.flush();
        let raw = std::fs::read_to_string(&path).map_err(|source| SettingsError::Io {
            action: "read",
            path: path.clone(),
            source,
        })?;
        let next = Settings::from_toml(&raw)?;
        let changed = next != *self.store.settings() || self.preview.is_some();
        self.store.set_runtime(next)?;
        self.preview = None;
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        Ok(changed)
    }

    /// Applies a validated external settings snapshot directly (used by live IPC
    /// reload when running an in-memory settings session).
    pub(crate) fn apply_external_settings(&mut self, next: Settings) -> Result<(), SettingsError> {
        next.validate()?;
        self.store.set_runtime(next)?;
        self.preview = None;
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// Whether this session is backed by a durable on-disk `settings.toml` path.
    #[must_use]
    pub(crate) fn has_disk_path(&self) -> bool {
        self.store.path().is_some()
    }

    pub(super) fn install_waker(&self, waker: rune::Waker) {
        self.layout_writer.install_waker(waker);
    }

    pub(crate) fn take_layout_warning(&self) -> bool {
        self.layout_writer.take_warning()
    }

    fn persist_geometry(&mut self, update: GeometryUpdate) {
        if self.store.apply_geometry(update).is_err() {
            return;
        }
        if let Some(path) = self.store.path() {
            self.layout_writer.submit(|(dest, pending)| {
                *dest = path.to_owned();
                pending.merge(update);
            });
            if !self.async_layout_io {
                self.layout_writer.flush();
            }
        }
        if let Some(preview) = &mut self.preview {
            update.apply(Arc::make_mut(&mut preview.settings));
        }
        self.revision = self.revision.wrapping_add(1);
    }

    /// Sidebar gestures change only the affected keys, never a whole draft.
    pub(crate) fn persist_layout(&mut self, sidebar_width: f32, sidebar_collapsed: bool) {
        let width = sidebar_width.clamp(
            pica_settings::SIDEBAR_WIDTH_MIN,
            pica_settings::SIDEBAR_WIDTH_MAX,
        );
        let current = self.store.settings().layout;
        let width_changed = (current.sidebar_width - width).abs() >= 0.5;
        let toggled = current.sidebar_collapsed != sidebar_collapsed;
        if width_changed || toggled {
            self.persist_geometry(GeometryUpdate {
                sidebar_width: width_changed.then_some(width),
                sidebar_collapsed: toggled.then_some(sidebar_collapsed),
                ..GeometryUpdate::default()
            });
        }
    }

    /// Commit page geometry independently of other typography previews.
    #[cfg(test)]
    pub(crate) fn persist_page_geometry(&mut self, page_margin: f32, max_line_width: f32) {
        let margin = page_margin.clamp(
            pica_settings::PAGE_MARGIN_MIN,
            pica_settings::PAGE_MARGIN_MAX,
        );
        let width = max_line_width.clamp(
            pica_settings::MAX_LINE_WIDTH_MIN,
            pica_settings::MAX_LINE_WIDTH_MAX,
        );
        let current = &self.store.settings().typography;
        let margin_changed = (current.page_margin - margin).abs() >= 0.5;
        let width_changed = (current.max_line_width - width).abs() >= 0.5;
        if margin_changed || width_changed {
            self.persist_geometry(GeometryUpdate {
                page_margin: margin_changed.then_some(margin),
                max_line_width: width_changed.then_some(width),
                ..GeometryUpdate::default()
            });
        }
    }
}

impl super::panel::SettingsPanel {
    /// Overlay only edits made here. In particular, ordinary Save must never
    /// roll back an immediate prompt save, a sidebar drag, or another plugin.
    pub(super) fn merge_with_committed(&self, edited: &Settings) -> Settings {
        let mut latest = self.committed();
        let base = &self.baseline;
        macro_rules! apply {
            ($($group:ident.$field:ident),+ $(,)?) => {
                $(if edited.$group.$field != base.$group.$field {
                    latest.$group.$field.clone_from(&edited.$group.$field);
                })+
            };
        }
        apply!(
            general.language,
            general.launch_behavior,
            general.inbox_directory,
            general.show_tray_icon,
            general.keep_running_in_background,
            general.check_updates_on_startup,
            appearance.theme,
            appearance.accent,
            editor.default_markdown_view,
            editor.spell_check,
            editor.ime_indicator_mode,
            editor.ime_indicator_position,
            files.open_gesture,
            files.open_location,
            files.asset_directory,
            files.auto_save,
            files.auto_save_delay_ms,
            feishu.cli_path,
            mcp.write_mode,
            typography.font_family,
            typography.mono_font_family,
            typography.live_line_numbers,
            typography.heading_badge,
        );
        for field in super::forms::TypographyField::ALL {
            let value = field.value(&edited.typography);
            if value != field.value(&base.typography) {
                field.set(&mut latest.typography, value);
            }
        }
        for (id, &enabled) in edited.plugins.entries() {
            if base.plugins.explicit_enabled(id) != Some(enabled) {
                latest.plugins.set_enabled(id, enabled);
            }
        }
        latest
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use pica_settings::ThemeSetting;

    #[test]
    fn shared_settings_snapshots_follow_preview_and_cancellation_without_mutating_readers() {
        let mut session = SettingsSession::in_memory();
        let initial = session.applied_snapshot();
        assert!(Arc::ptr_eq(&initial, &session.applied_snapshot()));
        let mut draft = (*initial).clone();
        draft.appearance.theme = ThemeSetting::Dark;
        session.preview("a", draft).unwrap();
        let preview = session.applied_snapshot();
        assert!(!Arc::ptr_eq(&preview, &initial));
        assert!(Arc::ptr_eq(&preview, &session.applied_snapshot()));
        assert!(!session.cancel_preview("b"));
        session.persist_layout(372., false);
        assert_eq!(preview.appearance.theme, ThemeSetting::Dark);
        assert_eq!(preview.layout, initial.layout);
        assert_eq!(session.applied_snapshot().layout.sidebar_width, 372.);
        assert!(session.cancel_preview("a"));
        let latest = session.applied_snapshot();
        assert_eq!(latest.appearance.theme, initial.appearance.theme);
        assert_eq!(latest.layout.sidebar_width, 372.);
        assert!(Arc::ptr_eq(&latest, &session.store.snapshot()));
    }

    #[test]
    fn gestures_merge_with_the_latest_file_without_saving_a_preview() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let mut session = SettingsSession::load(&path);
        let mut preview = session.settings().clone();
        preview.appearance.theme = ThemeSetting::Dark;
        session.preview("draft", preview).unwrap();
        session.async_layout_io = true;
        std::fs::write(&path, "[typography]\nfont_size = 23.0 # edited outside\n").unwrap();
        for n in 0..50 {
            session.persist_layout(300. + n as f32, false);
        }
        session.persist_page_geometry(44., 720.);
        session.layout_writer.flush();
        assert!(!session.take_layout_warning());
        assert_eq!(session.applied().appearance.theme, ThemeSetting::Dark);
        assert_eq!(session.applied().layout.sidebar_width, 349.);
        assert_eq!(session.applied().typography.page_margin, 44.);
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains("23.0 # edited outside"));
        let disk = Settings::from_toml(&text).unwrap();
        assert_eq!(disk.appearance.theme, Settings::default().appearance.theme);
        assert_eq!(disk.layout, session.settings().layout);
        assert_eq!(disk.typography.max_line_width, 720.);
    }

    #[test]
    fn an_explicit_save_follows_all_earlier_layout_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        {
            let mut session = SettingsSession::load(&path);
            session.async_layout_io = true;
            session.persist_layout(392., false);
            let mut next = session.settings().clone();
            next.appearance.theme = ThemeSetting::Dark;
            next.layout.sidebar_width = 427.;
            session.save(next).unwrap();
            session.persist_page_geometry(38., 735.);
        }
        let text = std::fs::read_to_string(path).unwrap();
        let disk = Settings::from_toml(&text).unwrap();
        assert_eq!(disk.appearance.theme, ThemeSetting::Dark);
        assert_eq!(disk.layout.sidebar_width, 427.);
        assert_eq!(disk.typography.page_margin, 38.);
    }

    #[test]
    fn automatic_changes_leave_future_settings_intact_and_warn_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let original = "version = 1234\n";
        std::fs::write(&path, original).unwrap();
        let mut session = SettingsSession::load(&path);
        session.persist_layout(392., true);
        assert_eq!(session.settings().layout.sidebar_width, 392.);
        assert!(session.take_layout_warning());
        session.persist_layout(397., true);
        assert!(!session.take_layout_warning());
        assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    }
}
