//! Layer 0 declarative TOML extension pack discovery, validation, hot-reload,
//! and immediate memory reclamation on disable.
//!
//! Packs are discovered from two directories:
//! 1. User packs: `<config_dir>/packs/`
//! 2. Workspace packs: `<workspace>/.pica-packs/` (overrides user pack on ID collision)
//!
//! Because Layer 0 packs contain zero executable code, they load in sub-millisecond
//! time with < 1 MB total memory overhead and can be disabled to release their
//! in-memory payload immediately.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use pica_settings::{PluginSettings, Settings, SyntaxStylesSettings};

pub use pica_settings::packs::{
    LAYER0_ALLOWED_PERMISSIONS, PACK_ALLOWED_EXPORT_FORMATS, PACK_MANIFEST_FILE,
    PACK_MAX_FILE_BYTES, PackError, PackExportPreset, PackManifest, PackSnippet, PackTemplate,
    PackThemeOverride, ensure_contained_pack_path, user_packs_dir, workspace_packs_dir,
};

/// Maximum number of pack manifests scanned per root directory.
pub const PACK_MAX_PER_DIR: usize = 64;

/// Where a Layer 0 pack was discovered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PackSource {
    /// `<config_dir>/packs/`
    UserConfig,
    /// `<workspace>/.pica-packs/`
    Workspace,
}

impl PackSource {
    /// Stable lowercase slug for CLI/JSON serialization.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::UserConfig => "user",
            Self::Workspace => "workspace",
        }
    }
}

/// Non-fatal issue recorded when one pack file in a directory is rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackLoadIssue {
    /// Path of the rejected manifest file.
    pub path: PathBuf,
    /// Human-readable validation or IO error reason.
    pub reason: String,
}

/// Summary returned by [`PackRegistry::reload`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackLoadReport {
    /// Number of valid packs discovered.
    pub loaded: usize,
    /// Rejected pack files with reasons.
    pub rejected: Vec<PackLoadIssue>,
    /// Total wall-clock load time across all scanned packs in milliseconds.
    pub total_load_ms: f64,
    /// Total estimated memory held by enabled packs in bytes.
    pub total_memory_bytes: usize,
}

/// One discovered Layer 0 declarative pack in [`PackRegistry`].
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedPack {
    /// Stable pack identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Version string.
    pub version: String,
    /// User-facing description.
    pub description: String,
    /// Layer tier (`0`).
    pub layer: u8,
    /// Declared Layer 0 permissions.
    pub permissions: Vec<String>,
    /// Origin directory category.
    pub source: PackSource,
    /// Canonical path to the `pica-pack.toml` file (or synthetic path for in-memory packs).
    pub path: PathBuf,
    /// Whether the pack is currently active.
    pub enabled: bool,
    /// Measured load and validation duration in milliseconds.
    pub load_ms: f64,
    /// Estimated resident memory in bytes (`0` when disabled and unloaded).
    pub memory_bytes: usize,
    /// Number of theme/style override blocks when loaded.
    pub has_theme: bool,
    /// Number of snippets declared by this pack.
    pub snippet_count: usize,
    /// Number of templates declared by this pack.
    pub template_count: usize,
    /// Number of export presets declared by this pack.
    pub export_preset_count: usize,
    /// Active parsed payload (`None` when disabled to release memory immediately).
    manifest: Option<PackManifest>,
}

impl LoadedPack {
    /// Returns the parsed manifest when this pack is enabled and loaded.
    #[must_use]
    pub fn manifest(&self) -> Option<&PackManifest> {
        self.manifest.as_ref()
    }
}

/// UI-framework-free manager for Layer 0 declarative extension packs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackRegistry {
    packs: Vec<LoadedPack>,
    issues: Vec<PackLoadIssue>,
}

impl PackRegistry {
    /// Creates an empty Layer 0 pack registry.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            packs: Vec::new(),
            issues: Vec::new(),
        }
    }

    /// Scans user (`<config_dir>/packs/`) and workspace (`<workspace>/.pica-packs/`)
    /// directories, validates manifests, and activates enabled packs immediately.
    ///
    /// A Layer 0 pack is enabled by default when discovered unless `plugins`
    /// explicitly sets `<pack.id> = false`.
    pub fn reload(
        &mut self,
        config_dir: Option<&Path>,
        workspace_root: Option<&Path>,
        plugins: &PluginSettings,
    ) -> PackLoadReport {
        let total_start = Instant::now();
        let mut by_id: BTreeMap<String, LoadedPack> = BTreeMap::new();
        let mut issues = Vec::new();

        let user_dir = user_packs_dir(config_dir);
        self.scan_root(
            &user_dir,
            PackSource::UserConfig,
            plugins,
            &mut by_id,
            &mut issues,
        );

        if let Some(workspace) = workspace_root {
            let ws_dir = workspace_packs_dir(workspace);
            self.scan_root(
                &ws_dir,
                PackSource::Workspace,
                plugins,
                &mut by_id,
                &mut issues,
            );
        }

        self.packs = by_id.into_values().collect();
        self.issues = issues.clone();

        let total_memory_bytes = self.total_memory_bytes();
        PackLoadReport {
            loaded: self.packs.len(),
            rejected: issues,
            total_load_ms: total_start.elapsed().as_secs_f64() * 1000.0,
            total_memory_bytes,
        }
    }

    fn scan_root(
        &self,
        root: &Path,
        source: PackSource,
        plugins: &PluginSettings,
        by_id: &mut BTreeMap<String, LoadedPack>,
        issues: &mut Vec<PackLoadIssue>,
    ) {
        if !root.is_dir() {
            return;
        }
        let Ok(entries) = std::fs::read_dir(root) else {
            return;
        };
        let mut candidates = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let manifest_path = path.join(PACK_MANIFEST_FILE);
                if manifest_path.exists() {
                    candidates.push(manifest_path);
                }
            } else if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name == PACK_MANIFEST_FILE || name.ends_with(".pica-pack.toml"))
            {
                candidates.push(path);
            }
        }
        candidates.sort();
        candidates.truncate(PACK_MAX_PER_DIR);

        for candidate in candidates {
            let start = Instant::now();
            let canonical = match ensure_contained_pack_path(root, &candidate) {
                Ok(path) => path,
                Err(err) => {
                    issues.push(PackLoadIssue {
                        path: candidate,
                        reason: err.to_string(),
                    });
                    continue;
                }
            };
            let manifest = match PackManifest::load_file(&canonical) {
                Ok(m) => m,
                Err(err) => {
                    issues.push(PackLoadIssue {
                        path: canonical,
                        reason: err.to_string(),
                    });
                    continue;
                }
            };
            let load_ms = start.elapsed().as_secs_f64() * 1000.0;
            let enabled = plugins.explicit_enabled(&manifest.id).unwrap_or(true);
            let loaded = build_loaded_pack(manifest, source, canonical, enabled, load_ms);
            by_id.insert(loaded.id.clone(), loaded);
        }
    }

    /// Registers a validated pack manifest directly in memory (useful for tests
    /// and headless previews).
    pub fn register_in_memory(
        &mut self,
        manifest: PackManifest,
        source: PackSource,
        path: PathBuf,
        enabled: bool,
    ) {
        let loaded = build_loaded_pack(manifest, source, path, enabled, 0.05);
        if let Some(existing) = self.packs.iter_mut().find(|p| p.id == loaded.id) {
            *existing = loaded;
        } else {
            self.packs.push(loaded);
            self.packs.sort_by(|a, b| a.id.cmp(&b.id));
        }
    }

    /// Enables or disables a discovered pack immediately.
    ///
    /// Disabling drops the parsed [`PackManifest`] payload and sets
    /// `memory_bytes = 0` immediately. Re-enabling reloads the manifest from
    /// disk so edits on disk take effect without restarting Pica.
    ///
    /// # Errors
    ///
    /// Returns [`PackError`] if re-enabling fails to re-read or re-validate the
    /// manifest file on disk.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<bool, PackError> {
        let Some(pack) = self.packs.iter_mut().find(|p| p.id == id) else {
            return Ok(false);
        };
        if !enabled {
            pack.enabled = false;
            pack.manifest = None;
            pack.memory_bytes = 0;
            return Ok(true);
        }
        pack.enabled = true;
        if pack.manifest.is_none() && pack.path.is_file() {
            let start = Instant::now();
            let manifest = PackManifest::load_file(&pack.path)?;
            pack.load_ms = start.elapsed().as_secs_f64() * 1000.0;
            pack.memory_bytes = manifest.estimated_memory_bytes();
            pack.has_theme = manifest.theme.as_ref().is_some_and(|t| !t.is_empty());
            pack.snippet_count = manifest.snippets.len();
            pack.template_count = manifest.templates.len();
            pack.export_preset_count = manifest.export_presets.len();
            pack.manifest = Some(manifest);
        } else if let Some(manifest) = &pack.manifest {
            pack.memory_bytes = manifest.estimated_memory_bytes();
        }
        Ok(true)
    }

    /// All discovered packs in deterministic ID order.
    #[must_use]
    pub fn packs(&self) -> &[LoadedPack] {
        &self.packs
    }

    /// Looks up one discovered pack by its stable ID.
    #[must_use]
    pub fn pack(&self, id: &str) -> Option<&LoadedPack> {
        self.packs.iter().find(|p| p.id == id)
    }

    /// Non-fatal validation or path errors from the latest [`Self::reload`].
    #[must_use]
    pub fn issues(&self) -> &[PackLoadIssue] {
        &self.issues
    }

    /// Total estimated resident memory in bytes across all enabled packs.
    #[must_use]
    pub fn total_memory_bytes(&self) -> usize {
        self.packs.iter().map(|p| p.memory_bytes).sum()
    }

    /// Returns all active snippets across enabled packs (`(pack_id, snippet)`).
    #[must_use]
    pub fn active_snippets(&self) -> Vec<(&str, &PackSnippet)> {
        let mut out = Vec::new();
        for pack in &self.packs {
            if pack.enabled
                && let Some(manifest) = &pack.manifest
            {
                for snippet in &manifest.snippets {
                    out.push((pack.id.as_str(), snippet));
                }
            }
        }
        out
    }

    /// Returns all active document templates across enabled packs.
    #[must_use]
    pub fn active_templates(&self) -> Vec<(&str, &PackTemplate)> {
        let mut out = Vec::new();
        for pack in &self.packs {
            if pack.enabled
                && let Some(manifest) = &pack.manifest
            {
                for template in &manifest.templates {
                    out.push((pack.id.as_str(), template));
                }
            }
        }
        out
    }

    /// Returns all active export presets across enabled packs.
    #[must_use]
    pub fn active_export_presets(&self) -> Vec<(&str, &PackExportPreset)> {
        let mut out = Vec::new();
        for pack in &self.packs {
            if pack.enabled
                && let Some(manifest) = &pack.manifest
            {
                for preset in &manifest.export_presets {
                    out.push((pack.id.as_str(), preset));
                }
            }
        }
        out
    }

    /// Applies theme and syntax style overrides from all enabled packs onto
    /// `settings`, returning how many packs contributed theme overrides.
    pub fn apply_active_theme_overrides(&self, settings: &mut Settings) -> usize {
        let mut applied = 0;
        for pack in &self.packs {
            if !pack.enabled {
                continue;
            }
            let Some(theme) = pack.manifest.as_ref().and_then(|m| m.theme.as_ref()) else {
                continue;
            };
            if theme.is_empty() {
                continue;
            }
            if let Some(base) = theme.base {
                settings.appearance.theme = base;
            }
            if let Some(accent) = theme.accent {
                settings.appearance.accent = accent;
            }
            merge_syntax_styles(&mut settings.styles, &theme.styles);
            applied += 1;
        }
        applied
    }
}

fn build_loaded_pack(
    manifest: PackManifest,
    source: PackSource,
    path: PathBuf,
    enabled: bool,
    load_ms: f64,
) -> LoadedPack {
    let memory_bytes = if enabled {
        manifest.estimated_memory_bytes()
    } else {
        0
    };
    let has_theme = manifest.theme.as_ref().is_some_and(|t| !t.is_empty());
    let snippet_count = manifest.snippets.len();
    let template_count = manifest.templates.len();
    let export_preset_count = manifest.export_presets.len();
    LoadedPack {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        description: manifest.description.clone(),
        layer: manifest.layer,
        permissions: manifest.permissions.clone(),
        source,
        path,
        enabled,
        load_ms,
        memory_bytes,
        has_theme,
        snippet_count,
        template_count,
        export_preset_count,
        manifest: enabled.then_some(manifest),
    }
}

fn merge_syntax_styles(dst: &mut SyntaxStylesSettings, src: &SyntaxStylesSettings) {
    macro_rules! merge_inline {
        ($field:ident) => {
            if let Some(v) = &src.$field.color {
                dst.$field.color = Some(v.clone());
            }
            if let Some(v) = &src.$field.background {
                dst.$field.background = Some(v.clone());
            }
            if let Some(v) = src.$field.font_scale {
                dst.$field.font_scale = Some(v);
            }
            if let Some(v) = src.$field.weight {
                dst.$field.weight = Some(v);
            }
            if let Some(v) = src.$field.italic {
                dst.$field.italic = Some(v);
            }
            if let Some(v) = src.$field.underline {
                dst.$field.underline = Some(v);
            }
            if let Some(v) = src.$field.radius {
                dst.$field.radius = Some(v);
            }
        };
    }
    macro_rules! merge_block {
        ($field:ident) => {
            if let Some(v) = &src.$field.color {
                dst.$field.color = Some(v.clone());
            }
            if let Some(v) = &src.$field.background {
                dst.$field.background = Some(v.clone());
            }
            if let Some(v) = &src.$field.accent_color {
                dst.$field.accent_color = Some(v.clone());
            }
            if let Some(v) = src.$field.font_scale {
                dst.$field.font_scale = Some(v);
            }
            if let Some(v) = src.$field.weight {
                dst.$field.weight = Some(v);
            }
            if let Some(v) = src.$field.italic {
                dst.$field.italic = Some(v);
            }
            if let Some(v) = src.$field.line_height {
                dst.$field.line_height = Some(v);
            }
            if let Some(v) = src.$field.margin_top {
                dst.$field.margin_top = Some(v);
            }
            if let Some(v) = src.$field.margin_bottom {
                dst.$field.margin_bottom = Some(v);
            }
            if let Some(v) = src.$field.padding_x {
                dst.$field.padding_x = Some(v);
            }
            if let Some(v) = src.$field.padding_y {
                dst.$field.padding_y = Some(v);
            }
            if let Some(v) = src.$field.border_left {
                dst.$field.border_left = Some(v);
            }
            if let Some(v) = src.$field.border_bottom {
                dst.$field.border_bottom = Some(v);
            }
            if let Some(v) = src.$field.radius {
                dst.$field.radius = Some(v);
            }
        };
    }

    merge_inline!(strong);
    merge_inline!(emphasis);
    merge_inline!(inline_code);
    merge_inline!(link);
    merge_inline!(strikethrough);
    merge_inline!(highlight);

    merge_block!(h1);
    merge_block!(h2);
    merge_block!(h3);
    merge_block!(h4);
    merge_block!(paragraph);
    merge_block!(quote);
    merge_block!(callout);
    merge_block!(code_block);
    merge_block!(table);
    merge_block!(math_block);
    merge_block!(thematic_break);
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_settings::{AccentPalette, ThemeSetting};

    const PACK_A: &str = r###"
id = "pack.nordic-ink"
name = "Nordic Ink"
version = "1.0.0"
description = "Clean dark editorial theme with snippet and PDF preset."
layer = 0
permissions = ["theme", "styles", "snippets", "templates", "export_presets"]

[theme]
base = "dark"
accent = "cyan"

[theme.styles.h1]
color = "#7FD8F5"
font_scale = 2.0

[[snippets]]
trigger = "adr"
title = "Architecture Decision"
body = "## Context\n\n## Decision\n\n## Consequences\n"

[[templates]]
id = "weekly-review"
title = "Weekly Review"
filename_pattern = "weekly-review.md"
body = "# Weekly Review\n\n- Highlights\n"

[[export_presets]]
id = "clean-pdf"
title = "Clean PDF"
format = "pdf"
theme = "minimal"
standalone = true
toc = false
"###;

    #[test]
    fn loads_packs_from_config_and_workspace_with_override_and_under_1mb_memory() {
        let cfg = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();

        let user_pack_dir = cfg.path().join("packs/nordic-ink");
        std::fs::create_dir_all(&user_pack_dir).unwrap();
        std::fs::write(user_pack_dir.join(PACK_MANIFEST_FILE), PACK_A).unwrap();

        let ws_pack_dir = ws.path().join(".pica-packs/nordic-ink");
        std::fs::create_dir_all(&ws_pack_dir).unwrap();
        std::fs::write(
            ws_pack_dir.join(PACK_MANIFEST_FILE),
            PACK_A.replace("version = \"1.0.0\"", "version = \"1.1.0\""),
        )
        .unwrap();

        // Also place a malformed pack to ensure strict rejection without breaking valid packs.
        let bad_dir = ws.path().join(".pica-packs/bad-pack");
        std::fs::create_dir_all(&bad_dir).unwrap();
        std::fs::write(
            bad_dir.join(PACK_MANIFEST_FILE),
            "id = \"pack.bad\"\nname = \"Bad\"\nversion = \"1.0.0\"\nlayer = 1\n",
        )
        .unwrap();

        let mut registry = PackRegistry::new();
        let report = registry.reload(Some(cfg.path()), Some(ws.path()), &PluginSettings::new());
        assert_eq!(report.loaded, 1);
        assert_eq!(report.rejected.len(), 1);
        assert!(
            report.total_memory_bytes < 1024 * 1024,
            "Layer 0 pack memory must stay well under 1 MB, got {}",
            report.total_memory_bytes
        );

        let pack = registry.pack("pack.nordic-ink").expect("loaded pack");
        assert_eq!(pack.version, "1.1.0", "workspace pack overrides user pack");
        assert_eq!(pack.source, PackSource::Workspace);
        assert!(pack.enabled);
        assert!(pack.memory_bytes > 0);
        assert_eq!(registry.active_snippets().len(), 1);
        assert_eq!(registry.active_templates().len(), 1);
        assert_eq!(registry.active_export_presets().len(), 1);

        // Apply theme overrides immediately.
        let mut settings = Settings::default();
        assert_eq!(registry.apply_active_theme_overrides(&mut settings), 1);
        assert_eq!(settings.appearance.theme, ThemeSetting::Dark);
        assert_eq!(settings.appearance.accent, AccentPalette::Cyan);
        assert_eq!(settings.styles.h1.color.as_deref(), Some("#7FD8F5"));

        // Disabling immediately frees memory and removes active contributions.
        assert!(registry.set_enabled("pack.nordic-ink", false).unwrap());
        assert_eq!(registry.total_memory_bytes(), 0);
        assert!(registry.active_snippets().is_empty());
        assert!(registry.active_templates().is_empty());
        assert!(registry.active_export_presets().is_empty());

        // Re-enabling hot-reloads from disk immediately.
        assert!(registry.set_enabled("pack.nordic-ink", true).unwrap());
        assert!(registry.total_memory_bytes() > 0);
        assert_eq!(registry.active_snippets().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escaping_pack_root() {
        let cfg = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let escaped_file = outside.path().join("pica-pack.toml");
        std::fs::write(&escaped_file, PACK_A).unwrap();

        let pack_dir = cfg.path().join("packs/escaped");
        std::fs::create_dir_all(&pack_dir).unwrap();
        std::os::unix::fs::symlink(&escaped_file, pack_dir.join(PACK_MANIFEST_FILE)).unwrap();

        let mut registry = PackRegistry::new();
        let report = registry.reload(Some(cfg.path()), None, &PluginSettings::new());
        assert_eq!(report.loaded, 0);
        assert_eq!(report.rejected.len(), 1);
        assert!(report.rejected[0].reason.contains("escapes"));
    }
}
