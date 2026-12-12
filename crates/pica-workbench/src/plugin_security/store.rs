use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::record::{
    ApprovalReason, ManifestPermissionRequest, PluginApprovalRecord, TrustDecision,
};
use super::{
    APPROVAL_STORE_MAX_BYTES, APPROVAL_STORE_SCHEMA_VERSION, PluginSecurityError, normalize_domain,
    validate_secret_name, validate_sha256_hex,
};
use crate::plugin_contract::{permission_spec, requires_content_hash_trust};
use crate::plugin_json::{JsonValue, PayloadBudget, parse_json_with_budget, to_json_pretty};

/// Persisted local store of user plugin approvals (separate from plugin manifests)
/// written atomically via [`pica_settings::write_atomic`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginApprovalStore {
    path: Option<PathBuf>,
    records: BTreeMap<String, PluginApprovalRecord>,
}

impl PluginApprovalStore {
    /// Creates an in-memory approval store (useful for tests and headless sessions).
    #[must_use]
    pub const fn in_memory() -> Self {
        Self {
            path: None,
            records: BTreeMap::new(),
        }
    }

    /// Loads an approval store from `path`. A missing file initializes an empty
    /// store bound to `path` without writing anything yet.
    ///
    /// # Errors
    ///
    /// Returns [`PluginSecurityError::Store`] if `path` exists but is unreadable,
    /// oversized, or contains malformed JSON.
    pub fn load(path: impl Into<PathBuf>) -> Result<Self, PluginSecurityError> {
        let path = path.into();
        let raw = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    path: Some(path),
                    records: BTreeMap::new(),
                });
            }
            Err(err) => {
                return Err(PluginSecurityError::Store(format!(
                    "cannot read {}: {err}",
                    path.display()
                )));
            }
        };
        let budget = PayloadBudget {
            max_depth: 12,
            max_nodes: 32_768,
            max_bytes: APPROVAL_STORE_MAX_BYTES,
        };
        let (root, _) = parse_json_with_budget(&raw, budget)
            .map_err(|err| PluginSecurityError::Store(err.to_string()))?;
        let Some(root_obj) = root.as_object() else {
            return Err(PluginSecurityError::Store(
                "approval store root must be a JSON object".to_owned(),
            ));
        };
        let schema_version = root_obj
            .get("schema_version")
            .and_then(JsonValue::as_u64)
            .unwrap_or(0);
        if schema_version != u64::from(APPROVAL_STORE_SCHEMA_VERSION) {
            return Err(PluginSecurityError::Store(format!(
                "unsupported approval store schema_version {schema_version}"
            )));
        }
        let mut records = BTreeMap::new();
        if let Some(plugins_val) = root_obj.get("plugins") {
            let Some(plugins_obj) = plugins_val.as_object() else {
                return Err(PluginSecurityError::Store(
                    "'plugins' field must be a JSON object".to_owned(),
                ));
            };
            for (plugin_id, rec_val) in plugins_obj {
                let record = PluginApprovalRecord::from_json(plugin_id.clone(), rec_val)?;
                records.insert(plugin_id.clone(), record);
            }
        }
        Ok(Self {
            path: Some(path),
            records,
        })
    }

    /// Atomically persists all user approvals to disk as deterministic pretty JSON.
    ///
    /// # Errors
    ///
    /// Returns [`PluginSecurityError::Store`] if atomic write fails.
    pub fn save(&self) -> Result<(), PluginSecurityError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut plugins_map = BTreeMap::new();
        for (id, record) in &self.records {
            plugins_map.insert(id.clone(), record.to_json());
        }
        let mut root = BTreeMap::new();
        root.insert(
            "schema_version".to_owned(),
            JsonValue::Number(f64::from(APPROVAL_STORE_SCHEMA_VERSION)),
        );
        root.insert("plugins".to_owned(), JsonValue::Object(plugins_map));
        let encoded = to_json_pretty(&JsonValue::Object(root));
        pica_settings::write_atomic(path, encoded.as_bytes())
            .map_err(|err| PluginSecurityError::Store(err.to_string()))
    }

    /// Validates and records a user approval in memory (call [`Self::save`] to persist).
    ///
    /// # Errors
    ///
    /// Returns [`PluginSecurityError`] if the record contains unknown permissions,
    /// malformed domains, invalid secret names, or a non-SHA-256 hash.
    pub fn record_approval(
        &mut self,
        mut record: PluginApprovalRecord,
    ) -> Result<(), PluginSecurityError> {
        record.approved_content_hash = record.approved_content_hash.to_ascii_lowercase();
        let normalized_domains: Result<BTreeSet<String>, PluginSecurityError> = record
            .approved_domains
            .iter()
            .map(|d| normalize_domain(d))
            .collect();
        record.approved_domains = normalized_domains?;
        record.validate()?;
        self.records.insert(record.plugin_id.clone(), record);
        Ok(())
    }

    /// Revokes all stored approvals for `plugin_id`.
    pub fn revoke(&mut self, plugin_id: &str) -> bool {
        self.records.remove(plugin_id).is_some()
    }

    /// Looks up the stored approval record for `plugin_id`.
    #[must_use]
    pub fn get(&self, plugin_id: &str) -> Option<&PluginApprovalRecord> {
        self.records.get(plugin_id)
    }

    /// Evaluates whether `plugin_id` with verified bundle hash `current_content_hash`
    /// is trusted to run with `request`.
    ///
    /// Modifying a plugin's script/bundle changes `current_content_hash`, which
    /// automatically invalidates all prior high-risk grants (filesystem dirs,
    /// outbound HTTP domains, external commands, secrets proxy) and returns
    /// [`TrustDecision::NeedsApproval`] with [`ApprovalReason::ContentHashChanged`].
    #[must_use]
    pub fn evaluate_trust(
        &self,
        plugin_id: &str,
        request: &ManifestPermissionRequest,
        current_content_hash: &str,
    ) -> TrustDecision {
        let current_hash = current_content_hash.to_ascii_lowercase();
        if let Err(err) = validate_sha256_hex(&current_hash) {
            return TrustDecision::Rejected {
                reason: err.to_string(),
            };
        }
        for perm in &request.permissions {
            if permission_spec(perm).is_none() {
                return TrustDecision::Rejected {
                    reason: format!("unknown permission '{perm}'"),
                };
            }
        }
        let mut normalized_domains = Vec::with_capacity(request.allowed_domains.len());
        for domain in &request.allowed_domains {
            match normalize_domain(domain) {
                Ok(norm) => normalized_domains.push(norm),
                Err(err) => {
                    return TrustDecision::Rejected {
                        reason: err.to_string(),
                    };
                }
            }
        }
        for secret in &request.requested_secrets {
            if let Err(err) = validate_secret_name(secret) {
                return TrustDecision::Rejected {
                    reason: err.to_string(),
                };
            }
        }

        let Some(record) = self.records.get(plugin_id) else {
            return TrustDecision::NeedsApproval {
                reason: ApprovalReason::NotYetApproved,
                missing_permissions: request.permissions.clone(),
                missing_domains: normalized_domains,
                missing_dirs: request.allowed_dirs.clone(),
                missing_commands: request.allowed_commands.clone(),
                missing_secrets: request.requested_secrets.clone(),
                current_content_hash: current_hash,
                approved_content_hash: None,
            };
        };

        let hash_matches = record.approved_content_hash == current_hash;
        if request.requests_high_risk() && !hash_matches {
            // Every high-risk grant is invalidated immediately when the script changes!
            let missing_permissions: Vec<String> = request
                .permissions
                .iter()
                .filter(|p| {
                    requires_content_hash_trust(p) || !record.approved_permissions.contains(*p)
                })
                .cloned()
                .collect();
            return TrustDecision::NeedsApproval {
                reason: ApprovalReason::ContentHashChanged,
                missing_permissions,
                missing_domains: normalized_domains,
                missing_dirs: request.allowed_dirs.clone(),
                missing_commands: request.allowed_commands.clone(),
                missing_secrets: request.requested_secrets.clone(),
                current_content_hash: current_hash,
                approved_content_hash: Some(record.approved_content_hash.clone()),
            };
        }

        let missing_permissions: Vec<String> = request
            .permissions
            .iter()
            .filter(|p| !record.approved_permissions.contains(*p))
            .cloned()
            .collect();
        let missing_domains: Vec<String> = normalized_domains
            .into_iter()
            .filter(|d| !record.approved_domains.contains(d))
            .collect();
        let missing_dirs: Vec<String> = request
            .allowed_dirs
            .iter()
            .filter(|d| !record.approved_dirs.contains(*d))
            .cloned()
            .collect();
        let missing_commands: Vec<String> = request
            .allowed_commands
            .iter()
            .filter(|c| !record.approved_commands.contains(*c))
            .cloned()
            .collect();
        let missing_secrets: Vec<String> = request
            .requested_secrets
            .iter()
            .filter(|s| !record.approved_secrets.contains(*s))
            .cloned()
            .collect();

        if missing_permissions.is_empty()
            && missing_domains.is_empty()
            && missing_dirs.is_empty()
            && missing_commands.is_empty()
            && missing_secrets.is_empty()
        {
            TrustDecision::Allowed
        } else {
            TrustDecision::NeedsApproval {
                reason: ApprovalReason::ScopeExpanded,
                missing_permissions,
                missing_domains,
                missing_dirs,
                missing_commands,
                missing_secrets,
                current_content_hash: current_hash,
                approved_content_hash: Some(record.approved_content_hash.clone()),
            }
        }
    }

    /// Runtime gate verifying a content-hash-bound high-risk permission grant.
    ///
    /// # Errors
    ///
    /// Returns [`PluginSecurityError`] if no approval exists, the bundle hash
    /// changed, or the permission was not granted.
    pub fn verify_high_risk_permission(
        &self,
        plugin_id: &str,
        permission: &str,
        current_content_hash: &str,
    ) -> Result<&PluginApprovalRecord, PluginSecurityError> {
        let current_hash = current_content_hash.to_ascii_lowercase();
        validate_sha256_hex(&current_hash)?;
        let Some(record) = self.records.get(plugin_id) else {
            return Err(PluginSecurityError::NotApproved {
                plugin_id: plugin_id.to_owned(),
                scope: permission.to_owned(),
            });
        };
        if record.approved_content_hash != current_hash {
            return Err(PluginSecurityError::ContentHashMismatch {
                plugin_id: plugin_id.to_owned(),
                approved: record.approved_content_hash.clone(),
                current: current_hash,
            });
        }
        if !record.approved_permissions.contains(permission) {
            return Err(PluginSecurityError::NotApproved {
                plugin_id: plugin_id.to_owned(),
                scope: permission.to_owned(),
            });
        }
        Ok(record)
    }

    /// Runtime gate verifying `plugin_id` is approved (under `current_content_hash`)
    /// to contact HTTPS `domain`.
    ///
    /// # Errors
    ///
    /// Returns [`PluginSecurityError`] if `net.http` is missing, the bundle hash
    /// changed, or `domain` is not in the plugin's approved whitelist.
    pub fn verify_domain_allowed(
        &self,
        plugin_id: &str,
        domain: &str,
        current_content_hash: &str,
    ) -> Result<&PluginApprovalRecord, PluginSecurityError> {
        let normalized = normalize_domain(domain)?;
        let record =
            self.verify_high_risk_permission(plugin_id, "net.http", current_content_hash)?;
        if !record.approved_domains.contains(&normalized) {
            return Err(PluginSecurityError::DomainDenied {
                plugin_id: plugin_id.to_owned(),
                domain: normalized,
            });
        }
        Ok(record)
    }

    /// Runtime gate verifying `plugin_id` is approved (under `current_content_hash`)
    /// to access `target_path` inside one of its approved directories.
    ///
    /// # Errors
    ///
    /// Returns [`PluginSecurityError`] if the permission is missing, the bundle
    /// hash changed, or `target_path` falls outside every approved directory.
    pub fn verify_dir_allowed(
        &self,
        plugin_id: &str,
        permission: &str,
        target_path: &Path,
        current_content_hash: &str,
    ) -> Result<(), PluginSecurityError> {
        let record =
            self.verify_high_risk_permission(plugin_id, permission, current_content_hash)?;
        let canonical_target =
            std::fs::canonicalize(target_path).unwrap_or_else(|_| target_path.to_path_buf());
        for approved in &record.approved_dirs {
            let approved_path = Path::new(approved);
            let canonical_approved = std::fs::canonicalize(approved_path)
                .unwrap_or_else(|_| approved_path.to_path_buf());
            if canonical_target.starts_with(&canonical_approved) {
                return Ok(());
            }
        }
        Err(PluginSecurityError::DirectoryDenied {
            plugin_id: plugin_id.to_owned(),
            path: target_path.display().to_string(),
        })
    }

    /// Runtime gate verifying `plugin_id` is approved (under `current_content_hash`)
    /// to invoke external binary `command`.
    ///
    /// # Errors
    ///
    /// Returns [`PluginSecurityError`] if `process.exec` is missing, the bundle
    /// hash changed, or `command` is not explicitly allowlisted.
    pub fn verify_command_allowed(
        &self,
        plugin_id: &str,
        command: &str,
        current_content_hash: &str,
    ) -> Result<(), PluginSecurityError> {
        let record =
            self.verify_high_risk_permission(plugin_id, "process.exec", current_content_hash)?;
        if !record.approved_commands.contains(command) {
            return Err(PluginSecurityError::CommandDenied {
                plugin_id: plugin_id.to_owned(),
                command: command.to_owned(),
            });
        }
        Ok(())
    }
}
