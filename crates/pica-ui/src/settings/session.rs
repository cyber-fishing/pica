use std::cell::RefCell;
use std::rc::Rc;

use pica_settings::{Settings, SettingsChange, SettingsError, SettingsNotice, SettingsStore};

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
    layout_writer: Option<std::sync::mpsc::Sender<(std::path::PathBuf, Settings)>>,
}

/// One validated preview and the Rune window key that applied it.
struct Preview {
    owner: String,
    settings: Settings,
}

impl SettingsSession {
    fn user() -> Self {
        let mut session = Self::from_store(SettingsStore::user());
        session.async_layout_io = true;
        session
    }

    #[cfg(test)]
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
            layout_writer: None,
        }
    }

    /// Monotonic counter incremented whenever the effective applied settings change.
    #[must_use]
    pub(crate) fn revision(&self) -> u64 {
        self.revision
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
            if self.preview.take().is_some() {
                self.revision = self.revision.wrapping_add(1);
            }
            return Ok(());
        }
        self.preview = Some(Preview {
            owner: owner.into(),
            settings: next,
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
        let change = self.store.save(next)?;
        if let Some(preview) = &mut self.preview {
            preview.settings.ai_prompts = change.current.ai_prompts.clone();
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

    /// Persists sidebar geometry into `Settings.layout` without discarding any
    /// unrelated unsaved preview draft. Writes off the main thread in interactive
    /// sessions so sidebar drag/collapse handlers never stall the UI thread.
    pub(crate) fn persist_layout(&mut self, sidebar_width: f32, sidebar_collapsed: bool) {
        let clamped = sidebar_width.clamp(
            pica_settings::SIDEBAR_WIDTH_MIN,
            pica_settings::SIDEBAR_WIDTH_MAX,
        );
        let current = self.store.settings();
        if (current.layout.sidebar_width - clamped).abs() < 0.5
            && current.layout.sidebar_collapsed == sidebar_collapsed
        {
            return;
        }
        let mut next = current.clone();
        next.layout.sidebar_width = clamped;
        next.layout.sidebar_collapsed = sidebar_collapsed;
        if self.async_layout_io
            && let Some(path) = self.store.path().map(std::path::Path::to_path_buf)
        {
            let _ = self.store.set_runtime(next.clone());
            if self.layout_writer.is_none() {
                let (tx, rx) = std::sync::mpsc::channel::<(std::path::PathBuf, Settings)>();
                let _ = rune::task::spawn("pica-settings-layout-io", move || {
                    while let Ok((dest, latest)) = rx.recv() {
                        let mut final_dest = dest;
                        let mut final_settings = latest;
                        while let Ok((d, s)) = rx.try_recv() {
                            final_dest = d;
                            final_settings = s;
                        }
                        let mut disk = SettingsStore::load(&final_dest);
                        let _ = disk.save(final_settings);
                    }
                });
                self.layout_writer = Some(tx);
            }
            if let Some(tx) = &self.layout_writer {
                let _ = tx.send((path, next));
            }
        } else {
            let _ = self.store.save(next);
        }
        if let Some(preview) = &mut self.preview {
            preview.settings.layout.sidebar_width = clamped;
            preview.settings.layout.sidebar_collapsed = sidebar_collapsed;
        }
        self.revision = self.revision.wrapping_add(1);
    }

    /// Persists page margin and reading column width into `Settings.typography` off the
    /// main thread during interactive sessions so margin-drag handles never block UI frames.
    pub(crate) fn persist_page_geometry(&mut self, page_margin: f32, max_line_width: f32) {
        let clamped_margin = page_margin.clamp(
            pica_settings::PAGE_MARGIN_MIN,
            pica_settings::PAGE_MARGIN_MAX,
        );
        let clamped_width = max_line_width.clamp(
            pica_settings::MAX_LINE_WIDTH_MIN,
            pica_settings::MAX_LINE_WIDTH_MAX,
        );
        let current = self.store.settings();
        if (current.typography.page_margin - clamped_margin).abs() < 0.5
            && (current.typography.max_line_width - clamped_width).abs() < 0.5
        {
            return;
        }
        let mut next = current.clone();
        next.typography.page_margin = clamped_margin;
        next.typography.max_line_width = clamped_width;
        if self.async_layout_io
            && let Some(path) = self.store.path().map(std::path::Path::to_path_buf)
        {
            let _ = self.store.set_runtime(next.clone());
            if self.layout_writer.is_none() {
                let (tx, rx) = std::sync::mpsc::channel::<(std::path::PathBuf, Settings)>();
                let _ = rune::task::spawn("pica-settings-layout-io", move || {
                    while let Ok((dest, latest)) = rx.recv() {
                        let mut final_dest = dest;
                        let mut final_settings = latest;
                        while let Ok((d, s)) = rx.try_recv() {
                            final_dest = d;
                            final_settings = s;
                        }
                        let mut disk = SettingsStore::load(&final_dest);
                        let _ = disk.save(final_settings);
                    }
                });
                self.layout_writer = Some(tx);
            }
            if let Some(tx) = &self.layout_writer {
                let _ = tx.send((path, next));
            }
        } else {
            let _ = self.store.save(next);
        }
        if let Some(preview) = &mut self.preview {
            preview.settings.typography.page_margin = clamped_margin;
            preview.settings.typography.max_line_width = clamped_width;
        }
        self.revision = self.revision.wrapping_add(1);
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
            appearance.theme,
            appearance.accent,
            editor.default_markdown_view,
            editor.spell_check,
            files.open_gesture,
            files.open_location,
            files.asset_directory,
            files.auto_save,
            files.auto_save_delay_ms,
            feishu.cli_path,
            mcp.write_mode,
            typography.font_family,
            typography.mono_font_family,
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
