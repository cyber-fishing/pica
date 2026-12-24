//! Static discovery and schema validation for external Layer 1/2 plugins
//! (`plugin.toml` + `init.js` + optional precompiled `.psbc`).
//!
//! # Dormant-First Guarantee (Issue #502)
//! Discovery reads and validates **only** `plugin.toml` metadata statically.
//! Script source files (`init.js` / `init.ts`) and bytecode (`.psbc`) are
//! verified for path containment without reading their contents or spawning
//! any VM, keeping cold startup and plugin browsing at strictly zero VM
//! memory and CPU overhead.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::external_plugins_graph::PluginStateGraphDecl;
use crate::user_config_path;

/// Canonical manifest filename inside an external plugin directory.
pub const EXTERNAL_PLUGIN_MANIFEST_FILE: &str = "plugin.toml";
/// Default script entry filename relative to a plugin directory.
pub const EXTERNAL_PLUGIN_DEFAULT_ENTRY: &str = "init.js";
/// Maximum allowed `plugin.toml` file size (128 KiB).
pub const EXTERNAL_PLUGIN_MAX_MANIFEST_BYTES: usize = 128 * 1024;
/// Maximum number of external plugins discovered per search root.
pub const EXTERNAL_PLUGINS_MAX_PER_DIR: usize = 64;

/// Origin directory category for a discovered external plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExternalPluginSource {
    /// User-global directory `<config_dir>/plugins/<id>/`.
    UserConfig,
    /// Workspace-local directory `<workspace>/.pica-plugins/<id>/`.
    Workspace,
}

impl ExternalPluginSource {
    /// Stable lowercase slug for CLI JSON output.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::UserConfig => "user",
            Self::Workspace => "workspace",
        }
    }
}

/// One command palette entry statically declared in `plugin.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalPluginCommand {
    /// Stable command identifier dispatched to the plugin's `runCommand(id, ctx)`.
    pub id: String,
    /// Human-readable command title shown in the Command Palette.
    pub title: String,
    /// Optional concise command description.
    #[serde(default)]
    pub description: String,
}

/// Static manifest parsed from `<plugin_dir>/plugin.toml`.
///
/// Mirrors `crates/pica-workbench/plugin-contract.json` (`manifest_fields`).
/// Declaring permissions or scopes here **only requests** them; effective
/// high-risk grants live strictly in `PluginApprovalStore`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalPluginManifest {
    /// Stable reverse-DNS plugin identifier (lowercase ASCII, digits, `.`, `_`, `-`).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Semantic version string (e.g. `1.0.0`).
    pub version: String,
    /// Self-declared description shown separately from host-verified facts.
    #[serde(default)]
    pub description: String,
    /// Architecture layer (`1` for sandboxed scripts/panels, `2` for external bridges).
    pub layer: u8,
    /// Execution backend (`"psychoscript"` default, or reserved `"wasmi"`).
    #[serde(default = "default_backend")]
    pub backend: String,
    /// Relative path to the entry script inside the plugin root (default `"init.js"`).
    #[serde(default = "default_entry")]
    pub entry: String,
    /// Optional relative path to precompiled PsychoScript bytecode (`.psbc`).
    #[serde(default)]
    pub bytecode: Option<String>,
    /// Optional sidebar panel title when contributing `sidebar.panel`.
    #[serde(default)]
    pub panel_title: Option<String>,
    /// Requested capability IDs from `plugin-contract.json`.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Subscribed host event IDs buffered while the VM is dormant.
    #[serde(default)]
    pub events: Vec<String>,
    /// Declared UI contribution slot IDs (e.g. `command.palette`, `sidebar.panel`).
    #[serde(default)]
    pub slots: Vec<String>,
    /// Custom fenced code block info strings rendered by this plugin.
    #[serde(default)]
    pub fenced_languages: Vec<String>,
    /// Declarative diagnostic rule IDs contributed by this plugin.
    #[serde(default)]
    pub diagnostic_rules: Vec<String>,
    /// Requested outbound HTTPS hostname allowlist (requires content-hash trust).
    #[serde(default)]
    pub allowed_domains: Vec<String>,
    /// Requested local filesystem directory allowlist (requires content-hash trust).
    #[serde(default)]
    pub allowed_dirs: Vec<String>,
    /// Requested direct external command allowlist (requires content-hash trust).
    #[serde(default)]
    pub allowed_commands: Vec<String>,
    /// Requested `{{secret:name}}` slot names (requires content-hash trust).
    #[serde(default)]
    pub secrets: Vec<String>,
    /// Optional statically registered command palette entries.
    #[serde(default)]
    pub commands: Vec<ExternalPluginCommand>,
    /// Optional strongly-connected state-graph contract (`[state_graph]`)
    /// verified before booting any VM (`docs/state-graph-design.zh-CN.md`).
    #[serde(default)]
    pub state_graph: Option<PluginStateGraphDecl>,
}

fn default_backend() -> String {
    "psychoscript".to_owned()
}

fn default_entry() -> String {
    EXTERNAL_PLUGIN_DEFAULT_ENTRY.to_owned()
}

/// Errors raised while parsing or validating an external `plugin.toml` manifest.
#[derive(Debug, thiserror::Error)]
pub enum ExternalPluginError {
    /// Manifest file exceeded [`EXTERNAL_PLUGIN_MAX_MANIFEST_BYTES`].
    #[error("plugin manifest exceeds limit of {limit} bytes (got {actual} bytes)")]
    Oversized {
        /// Actual byte size.
        actual: usize,
        /// Hard limit in bytes.
        limit: usize,
    },
    /// Invalid TOML syntax or unknown field.
    #[error("malformed plugin.toml: {0}")]
    Toml(#[from] toml::de::Error),
    /// A manifest field failed validation.
    #[error("invalid plugin manifest field '{field}': {reason}")]
    InvalidField {
        /// Manifest field name.
        field: &'static str,
        /// Explanation.
        reason: String,
    },
    /// Path escaped the plugin root or used unsafe traversal.
    #[error("unsafe plugin path for '{field}': {reason}")]
    UnsafePath {
        /// Affected field.
        field: &'static str,
        /// Explanation.
        reason: &'static str,
    },
    /// Filesystem read/canonicalization failure.
    #[error("cannot read plugin manifest {}: {source}", path.display())]
    Io {
        /// Affected path.
        path: PathBuf,
        /// Underlying IO error.
        #[source]
        source: std::io::Error,
    },
}

impl ExternalPluginManifest {
    /// Parses and validates a `plugin.toml` string statically.
    ///
    /// # Errors
    ///
    /// Returns [`ExternalPluginError`] when size, TOML syntax, or field
    /// invariants fail.
    pub fn parse_toml(raw: &str) -> Result<Self, ExternalPluginError> {
        if raw.len() > EXTERNAL_PLUGIN_MAX_MANIFEST_BYTES {
            return Err(ExternalPluginError::Oversized {
                actual: raw.len(),
                limit: EXTERNAL_PLUGIN_MAX_MANIFEST_BYTES,
            });
        }
        let manifest: Self = toml::from_str(raw)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Validates all manifest fields statically without executing any code.
    ///
    /// # Errors
    ///
    /// Returns [`ExternalPluginError`] when any field violates schema or
    /// path-safety constraints.
    pub fn validate(&self) -> Result<(), ExternalPluginError> {
        validate_plugin_id(&self.id)?;
        if self.name.trim().is_empty() || self.name.len() > 128 {
            return Err(ExternalPluginError::InvalidField {
                field: "name",
                reason: "name must be 1..=128 characters".to_owned(),
            });
        }
        if self.version.trim().is_empty() || self.version.len() > 64 {
            return Err(ExternalPluginError::InvalidField {
                field: "version",
                reason: "version must be 1..=64 characters".to_owned(),
            });
        }
        if !matches!(self.layer, 1 | 2) {
            return Err(ExternalPluginError::InvalidField {
                field: "layer",
                reason: format!(
                    "external script/bridge plugins must declare layer 1 or 2 (got {})",
                    self.layer
                ),
            });
        }
        if !matches!(self.backend.as_str(), "psychoscript" | "wasmi") {
            return Err(ExternalPluginError::InvalidField {
                field: "backend",
                reason: format!(
                    "unsupported backend '{}' (expected 'psychoscript' or 'wasmi')",
                    self.backend
                ),
            });
        }
        validate_relative_plugin_path("entry", &self.entry)?;
        if let Some(bc) = &self.bytecode {
            validate_relative_plugin_path("bytecode", bc)?;
        }
        let mut seen_cmds = BTreeSet::new();
        for cmd in &self.commands {
            if cmd.id.trim().is_empty() || cmd.title.trim().is_empty() {
                return Err(ExternalPluginError::InvalidField {
                    field: "commands",
                    reason: "command id and title must be non-empty".to_owned(),
                });
            }
            if !seen_cmds.insert(cmd.id.as_str()) {
                return Err(ExternalPluginError::InvalidField {
                    field: "commands",
                    reason: format!("duplicate command id '{}'", cmd.id),
                });
            }
        }
        Ok(())
    }

    /// Whether this plugin contributes a sidebar panel slot.
    #[must_use]
    pub fn has_panel_slot(&self) -> bool {
        self.slots.iter().any(|s| s == "sidebar.panel") || self.panel_title.is_some()
    }

    /// Display title for this plugin's sidebar panel.
    #[must_use]
    pub fn effective_panel_title(&self) -> &str {
        self.panel_title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(&self.name)
    }
}

/// One validated external plugin discovered on disk (dormant — zero VM loaded).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredExternalPlugin {
    /// Parsed static manifest from `plugin.toml`.
    pub manifest: ExternalPluginManifest,
    /// User-global or workspace-local origin.
    pub source: ExternalPluginSource,
    /// Canonical plugin directory root.
    pub root_dir: PathBuf,
    /// Canonical path to `plugin.toml`.
    pub manifest_path: PathBuf,
    /// Canonical path to the validated entry script inside `root_dir`.
    pub entry_path: PathBuf,
    /// Optional canonical path to precompiled `.psbc` bytecode inside `root_dir`.
    pub bytecode_path: Option<PathBuf>,
}

/// Non-fatal error recorded for an invalid or rejected external plugin directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalPluginLoadIssue {
    /// Offending plugin directory or manifest path.
    pub path: PathBuf,
    /// Discovery origin.
    pub source: ExternalPluginSource,
    /// Human-readable error message.
    pub reason: String,
}

/// Result of static external plugin discovery across user and workspace roots.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExternalPluginDiscoveryResult {
    /// Valid discovered plugins sorted deterministically by plugin `id`.
    pub plugins: Vec<DiscoveredExternalPlugin>,
    /// Non-fatal manifest or path errors encountered while scanning.
    pub issues: Vec<ExternalPluginLoadIssue>,
}

/// Returns the user-global external plugin root (`<config_dir>/plugins`).
#[must_use]
pub fn user_plugins_dir(config_dir: Option<&Path>) -> PathBuf {
    let base = match config_dir {
        Some(dir) => dir.to_path_buf(),
        None => user_config_path()
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf),
    };
    base.join("plugins")
}

/// Returns the workspace-local external plugin root (`<workspace>/.pica-plugins`).
#[must_use]
pub fn workspace_plugins_dir(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".pica-plugins")
}

/// Scans `<config_dir>/plugins/` and optional `<workspace>/.pica-plugins/`
/// statically for valid external plugins (`plugin.toml` + contained `entry`).
///
/// Workspace plugins override user plugins on `id` collision. Zero script
/// files are read or executed during discovery.
#[must_use]
pub fn discover_external_plugins(
    config_dir: Option<&Path>,
    workspace_root: Option<&Path>,
) -> ExternalPluginDiscoveryResult {
    let mut by_id: BTreeMap<String, DiscoveredExternalPlugin> = BTreeMap::new();
    let mut issues = Vec::new();

    let user_dir = user_plugins_dir(config_dir);
    scan_plugins_root(
        &user_dir,
        ExternalPluginSource::UserConfig,
        &mut by_id,
        &mut issues,
    );

    if let Some(ws) = workspace_root {
        let ws_dir = workspace_plugins_dir(ws);
        scan_plugins_root(
            &ws_dir,
            ExternalPluginSource::Workspace,
            &mut by_id,
            &mut issues,
        );
    }

    ExternalPluginDiscoveryResult {
        plugins: by_id.into_values().collect(),
        issues,
    }
}

/// Scans a single directory containing `<plugin_subdir>/plugin.toml` bundles
/// (useful for loading bundled `examples/plugins/` or test directories).
#[must_use]
pub fn discover_external_plugins_in_dir(
    dir: &Path,
    source: ExternalPluginSource,
) -> ExternalPluginDiscoveryResult {
    let mut by_id = BTreeMap::new();
    let mut issues = Vec::new();
    scan_plugins_root(dir, source, &mut by_id, &mut issues);
    ExternalPluginDiscoveryResult {
        plugins: by_id.into_values().collect(),
        issues,
    }
}

/// Loads and validates a single plugin directory containing `plugin.toml`.
///
/// # Errors
///
/// Returns [`ExternalPluginError`] if the manifest or entry path is invalid or
/// escapes the plugin root.
pub fn load_external_plugin_dir(
    plugin_dir: &Path,
    source: ExternalPluginSource,
) -> Result<DiscoveredExternalPlugin, ExternalPluginError> {
    let canonical_root =
        std::fs::canonicalize(plugin_dir).map_err(|source_err| ExternalPluginError::Io {
            path: plugin_dir.to_path_buf(),
            source: source_err,
        })?;
    let manifest_candidate = canonical_root.join(EXTERNAL_PLUGIN_MANIFEST_FILE);
    let canonical_manifest =
        ensure_contained_file(&canonical_root, &manifest_candidate, "manifest")?;
    let meta =
        std::fs::metadata(&canonical_manifest).map_err(|source_err| ExternalPluginError::Io {
            path: canonical_manifest.clone(),
            source: source_err,
        })?;
    let actual_bytes = usize::try_from(meta.len()).unwrap_or(usize::MAX);
    if actual_bytes > EXTERNAL_PLUGIN_MAX_MANIFEST_BYTES {
        return Err(ExternalPluginError::Oversized {
            actual: actual_bytes,
            limit: EXTERNAL_PLUGIN_MAX_MANIFEST_BYTES,
        });
    }
    let raw = std::fs::read_to_string(&canonical_manifest).map_err(|source_err| {
        ExternalPluginError::Io {
            path: canonical_manifest.clone(),
            source: source_err,
        }
    })?;
    let manifest = ExternalPluginManifest::parse_toml(&raw)?;

    let entry_candidate = canonical_root.join(&manifest.entry);
    let entry_path = ensure_contained_file(&canonical_root, &entry_candidate, "entry")?;

    let bytecode_path = match &manifest.bytecode {
        Some(rel) => {
            let candidate = canonical_root.join(rel);
            if candidate.exists() {
                Some(ensure_contained_file(
                    &canonical_root,
                    &candidate,
                    "bytecode",
                )?)
            } else {
                None
            }
        }
        None => None,
    };

    Ok(DiscoveredExternalPlugin {
        manifest,
        source,
        root_dir: canonical_root,
        manifest_path: canonical_manifest,
        entry_path,
        bytecode_path,
    })
}

fn scan_plugins_root(
    root: &Path,
    source: ExternalPluginSource,
    by_id: &mut BTreeMap<String, DiscoveredExternalPlugin>,
    issues: &mut Vec<ExternalPluginLoadIssue>,
) {
    let Ok(canonical_parent) = std::fs::canonicalize(root) else {
        return;
    };
    let Ok(read_dir) = std::fs::read_dir(&canonical_parent) else {
        return;
    };
    let mut subdirs: Vec<PathBuf> = read_dir
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    subdirs.sort();

    for subdir in subdirs.into_iter().take(EXTERNAL_PLUGINS_MAX_PER_DIR) {
        let Ok(canonical_sub) = std::fs::canonicalize(&subdir) else {
            continue;
        };
        if !canonical_sub.starts_with(&canonical_parent) {
            issues.push(ExternalPluginLoadIssue {
                path: subdir,
                source,
                reason: "plugin directory symlink escapes plugins root".to_owned(),
            });
            continue;
        }
        if !canonical_sub.join(EXTERNAL_PLUGIN_MANIFEST_FILE).exists() {
            continue;
        }
        match load_external_plugin_dir(&canonical_sub, source) {
            Ok(plugin) => {
                by_id.insert(plugin.manifest.id.clone(), plugin);
            }
            Err(err) => {
                issues.push(ExternalPluginLoadIssue {
                    path: canonical_sub,
                    source,
                    reason: err.to_string(),
                });
            }
        }
    }
}

fn ensure_contained_file(
    canonical_root: &Path,
    candidate: &Path,
    field: &'static str,
) -> Result<PathBuf, ExternalPluginError> {
    let canonical =
        std::fs::canonicalize(candidate).map_err(|source_err| ExternalPluginError::Io {
            path: candidate.to_path_buf(),
            source: source_err,
        })?;
    if !canonical.starts_with(canonical_root) {
        return Err(ExternalPluginError::UnsafePath {
            field,
            reason: "path escapes plugin root directory",
        });
    }
    if !canonical.is_file() {
        return Err(ExternalPluginError::UnsafePath {
            field,
            reason: "target must be a regular file",
        });
    }
    Ok(canonical)
}

fn validate_plugin_id(id: &str) -> Result<(), ExternalPluginError> {
    if id.is_empty()
        || id.len() > 128
        || id.starts_with('.')
        || id.ends_with('.')
        || id.contains("..")
        || !id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
    {
        return Err(ExternalPluginError::InvalidField {
            field: "id",
            reason: format!(
                "invalid plugin id '{id}' (use lowercase ASCII, digits, '.', '_', '-')"
            ),
        });
    }
    Ok(())
}

fn validate_relative_plugin_path(
    field: &'static str,
    rel: &str,
) -> Result<(), ExternalPluginError> {
    if rel.trim().is_empty() || rel.contains('\\') || rel.contains('\0') {
        return Err(ExternalPluginError::UnsafePath {
            field,
            reason: "path must be a non-empty POSIX relative path",
        });
    }
    let path = Path::new(rel);
    if path.is_absolute() {
        return Err(ExternalPluginError::UnsafePath {
            field,
            reason: "absolute paths are forbidden",
        });
    }
    for comp in path.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ExternalPluginError::UnsafePath {
                    field,
                    reason: "parent traversal ('..') and root prefixes are forbidden",
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn discovers_user_and_workspace_external_plugins_with_workspace_override() {
        let cfg = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();

        let user_plug = cfg.path().join("plugins/normalizer");
        std::fs::create_dir_all(&user_plug).unwrap();
        std::fs::write(
            user_plug.join("plugin.toml"),
            r#"
id = "pica.example.normalizer"
name = "User Normalizer"
version = "1.0.0"
layer = 1
permissions = ["doc.read", "doc.write_tx"]
slots = ["command.palette"]
"#,
        )
        .unwrap();
        std::fs::write(user_plug.join("init.js"), "module.exports = {};\n").unwrap();

        let ws_plug = ws.path().join(".pica-plugins/normalizer");
        std::fs::create_dir_all(&ws_plug).unwrap();
        std::fs::write(
            ws_plug.join("plugin.toml"),
            r#"
id = "pica.example.normalizer"
name = "Workspace Normalizer"
version = "1.1.0"
layer = 1
permissions = ["doc.read", "doc.write_tx"]
slots = ["command.palette"]
"#,
        )
        .unwrap();
        std::fs::write(ws_plug.join("init.js"), "module.exports = {};\n").unwrap();

        let result = discover_external_plugins(Some(cfg.path()), Some(ws.path()));
        assert!(result.issues.is_empty(), "issues: {:?}", result.issues);
        assert_eq!(result.plugins.len(), 1);
        assert_eq!(result.plugins[0].manifest.name, "Workspace Normalizer");
        assert_eq!(result.plugins[0].manifest.version, "1.1.0");
        assert_eq!(result.plugins[0].source, ExternalPluginSource::Workspace);
    }

    #[test]
    fn rejects_traversal_and_unknown_layer_in_manifest() {
        let bad_entry = r#"
id = "ext.bad"
name = "Bad"
version = "0.1.0"
layer = 1
entry = "../escape.js"
"#;
        assert!(ExternalPluginManifest::parse_toml(bad_entry).is_err());

        let bad_layer = r#"
id = "ext.layer0"
name = "Wrong Layer"
version = "0.1.0"
layer = 0
"#;
        assert!(ExternalPluginManifest::parse_toml(bad_layer).is_err());
    }
}
