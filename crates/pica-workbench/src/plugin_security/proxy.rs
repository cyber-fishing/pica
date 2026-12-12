use std::collections::BTreeMap;
use std::fmt;

use super::record::PluginApprovalRecord;
use super::store::PluginApprovalStore;
use super::{
    PluginSecurityError, REDACTED_MARKER, SecretProxyError, normalize_domain, validate_secret_name,
};

/// Opaque host-side secret value whose `Debug` and `Display` implementations
/// ALWAYS print `[REDACTED]`, preventing accidental secret leakage into logs.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretValue(String);

impl SecretValue {
    /// Wraps a secret string retrieved from the OS keychain or test vault.
    #[must_use]
    pub fn new(secret: impl Into<String>) -> Self {
        Self(secret.into())
    }

    fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED_MARKER)
    }
}

impl fmt::Display for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED_MARKER)
    }
}

/// Host-side secret lookup interface (implemented by OS `keyring` in desktop
/// hosts and by [`InMemorySecretVault`] in tests).
pub trait SecretVault: Send + Sync {
    /// Looks up secret slot `name` without exposing it to plugin memory.
    fn get_secret(&self, name: &str) -> Option<SecretValue>;
}

/// In-memory [`SecretVault`] for headless hosts and tests; its `Debug` output
/// NEVER prints secret values.
#[derive(Default)]
pub struct InMemorySecretVault {
    secrets: BTreeMap<String, SecretValue>,
}

impl InMemorySecretVault {
    /// Creates an empty in-memory secret vault.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            secrets: BTreeMap::new(),
        }
    }

    /// Inserts or replaces a secret under slot `name`.
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.secrets.insert(name.into(), SecretValue::new(value));
    }
}

impl SecretVault for InMemorySecretVault {
    fn get_secret(&self, name: &str) -> Option<SecretValue> {
        self.secrets.get(name).cloned()
    }
}

impl fmt::Debug for InMemorySecretVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut map = f.debug_map();
        for key in self.secrets.keys() {
            map.entry(key, &REDACTED_MARKER);
        }
        map.finish()
    }
}

/// Outbound HTTP request template supplied by a plugin containing zero
/// plaintext secrets — only `{{secret:name}}` placeholders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboundHttpRequest {
    /// HTTP verb (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`).
    pub method: String,
    /// HTTPS URL whose path/query may contain `{{secret:name}}` placeholders.
    pub url: String,
    /// Header pairs whose values may contain `{{secret:name}}` placeholders.
    pub headers: Vec<(String, String)>,
    /// Optional request body.
    pub body: Option<String>,
}

/// Host-only resolved HTTP request produced by [`SecretProxy::prepare_request`].
///
/// Plugins NEVER receive a [`ResolvedHttpRequest`]. Its `Debug` implementation
/// redacts every injected secret value, and [`Self::scrub_for_plugin`] removes
/// any echoed secret values before returning a response to plugin memory.
#[derive(Clone)]
pub struct ResolvedHttpRequest {
    method: String,
    host: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    injected_secret_names: Vec<String>,
    secret_values_for_redaction: Vec<String>,
}

impl ResolvedHttpRequest {
    /// Validated HTTP method.
    #[must_use]
    pub fn method(&self) -> &str {
        &self.method
    }

    /// Canonical lowercase approved HTTPS host.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Names of secrets injected into this request (never their values).
    #[must_use]
    pub fn injected_secret_names(&self) -> &[String] {
        &self.injected_secret_names
    }

    /// Executes a host-side HTTP transport closure with the resolved URL,
    /// headers, and optional body without exposing plaintext secrets back to
    /// plugin memory.
    pub fn with_host_transport<R>(
        &self,
        transport: impl FnOnce(&str, &str, &[(String, String)], Option<&str>) -> R,
    ) -> R {
        transport(&self.method, &self.url, &self.headers, self.body.as_deref())
    }

    /// Scrubs any accidental reflection of injected secret values (e.g. from
    /// echo endpoints or error messages) before returning text to plugin memory.
    #[must_use]
    pub fn scrub_for_plugin(&self, text: &str) -> String {
        let mut scrubbed = text.to_owned();
        for secret in &self.secret_values_for_redaction {
            if !secret.is_empty() {
                scrubbed = scrubbed.replace(secret, REDACTED_MARKER);
            }
        }
        scrubbed
    }
}

impl fmt::Debug for ResolvedHttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let safe_url = self.scrub_for_plugin(&self.url);
        let safe_headers: Vec<(&str, String)> = self
            .headers
            .iter()
            .map(|(k, v)| (k.as_str(), self.scrub_for_plugin(v)))
            .collect();
        let safe_body = self.body.as_deref().map(|b| self.scrub_for_plugin(b));
        f.debug_struct("ResolvedHttpRequest")
            .field("method", &self.method)
            .field("host", &self.host)
            .field("url", &safe_url)
            .field("headers", &safe_headers)
            .field("body", &safe_body)
            .field("injected_secret_names", &self.injected_secret_names)
            .finish()
    }
}

/// Host proxy substituting `{{secret:name}}` placeholders into outbound HTTPS
/// headers and URLs strictly after validating domain allowlist, secret slot
/// approval, and script SHA-256 content hash.
pub struct SecretProxy<'a> {
    vault: &'a dyn SecretVault,
}

impl<'a> SecretProxy<'a> {
    /// Creates a secret proxy backed by `vault`.
    #[must_use]
    pub fn new(vault: &'a dyn SecretVault) -> Self {
        Self { vault }
    }

    /// Validates `request` against `approvals` (bound to `current_content_hash`)
    /// and resolves any `{{secret:name}}` placeholders in headers or URL
    /// path/query into a host-only [`ResolvedHttpRequest`].
    ///
    /// # Errors
    ///
    /// Returns [`SecretProxyError`] if the URL is not `https://`, contains
    /// userinfo or secret placeholders in the host, contacts an unapproved
    /// domain, has an invalidated content hash, references an unapproved secret
    /// slot, or if the secret is missing from the host vault.
    pub fn prepare_request(
        &self,
        plugin_id: &str,
        current_content_hash: &str,
        approvals: &PluginApprovalStore,
        request: &OutboundHttpRequest,
    ) -> Result<ResolvedHttpRequest, SecretProxyError> {
        let method = validate_http_method(&request.method)?;
        let (host, prefix_end) = parse_https_host(&request.url)?;
        let record = approvals.verify_domain_allowed(plugin_id, &host, current_content_hash)?;

        let url_origin = &request.url[..prefix_end];
        let url_rest = &request.url[prefix_end..];

        let mut injected_names = Vec::new();
        let mut redaction_values = Vec::new();

        let resolved_rest = self.substitute_placeholders(
            plugin_id,
            current_content_hash,
            approvals,
            record,
            url_rest,
            &mut injected_names,
            &mut redaction_values,
        )?;
        let resolved_url = format!("{url_origin}{resolved_rest}");

        let mut resolved_headers = Vec::with_capacity(request.headers.len());
        for (name, value) in &request.headers {
            if name.trim().is_empty()
                || name.contains('\r')
                || name.contains('\n')
                || name.contains(':')
                || name.contains("{{")
            {
                return Err(SecretProxyError::InvalidPlaceholder(format!(
                    "unsafe HTTP header name '{name}'"
                )));
            }
            if value.contains('\r') || value.contains('\n') {
                return Err(SecretProxyError::InvalidPlaceholder(format!(
                    "HTTP header '{name}' contains forbidden CR/LF characters"
                )));
            }
            let resolved_val = self.substitute_placeholders(
                plugin_id,
                current_content_hash,
                approvals,
                record,
                value,
                &mut injected_names,
                &mut redaction_values,
            )?;
            resolved_headers.push((name.clone(), resolved_val));
        }

        if let Some(body) = &request.body
            && body.contains("{{secret:")
        {
            return Err(SecretProxyError::InvalidPlaceholder(
                "{{secret:name}} placeholders are only permitted in HTTPS headers and URL path/query"
                    .to_owned(),
            ));
        }

        Ok(ResolvedHttpRequest {
            method,
            host,
            url: resolved_url,
            headers: resolved_headers,
            body: request.body.clone(),
            injected_secret_names: injected_names,
            secret_values_for_redaction: redaction_values,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn substitute_placeholders(
        &self,
        plugin_id: &str,
        current_content_hash: &str,
        approvals: &PluginApprovalStore,
        record: &PluginApprovalRecord,
        input: &str,
        injected_names: &mut Vec<String>,
        redaction_values: &mut Vec<String>,
    ) -> Result<String, SecretProxyError> {
        let mut out = String::with_capacity(input.len());
        let mut rest = input;
        while let Some(start) = rest.find("{{secret:") {
            out.push_str(&rest[..start]);
            let after_prefix = &rest[start + "{{secret:".len()..];
            let Some(end) = after_prefix.find("}}") else {
                return Err(SecretProxyError::InvalidPlaceholder(
                    "unterminated '{{secret:' placeholder".to_owned(),
                ));
            };
            let secret_name = &after_prefix[..end];
            validate_secret_name(secret_name)?;

            // Enforce both `secrets.proxy` permission + content hash + explicit secret slot approval.
            let _ = approvals.verify_high_risk_permission(
                plugin_id,
                "secrets.proxy",
                current_content_hash,
            )?;
            if !record.approved_secrets.contains(secret_name) {
                return Err(SecretProxyError::Security(
                    PluginSecurityError::NotApproved {
                        plugin_id: plugin_id.to_owned(),
                        scope: format!("secret:{secret_name}"),
                    },
                ));
            }
            let secret = self.vault.get_secret(secret_name).ok_or_else(|| {
                SecretProxyError::SecretNotFound {
                    name: secret_name.to_owned(),
                }
            })?;
            let plaintext = secret.expose();
            if plaintext.contains('\r') || plaintext.contains('\n') {
                return Err(SecretProxyError::InvalidPlaceholder(format!(
                    "secret '{secret_name}' contains forbidden CR/LF characters"
                )));
            }
            out.push_str(plaintext);
            if !injected_names.iter().any(|n| n == secret_name) {
                injected_names.push(secret_name.to_owned());
            }
            if !redaction_values.iter().any(|v| v == plaintext) {
                redaction_values.push(plaintext.to_owned());
            }
            rest = &after_prefix[end + 2..];
        }
        out.push_str(rest);
        Ok(out)
    }
}

fn validate_http_method(method: &str) -> Result<String, SecretProxyError> {
    let upper = method.trim().to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD"
    ) {
        Ok(upper)
    } else {
        Err(SecretProxyError::InvalidUrl(format!(
            "unsupported HTTP method '{method}'"
        )))
    }
}

fn parse_https_host(url: &str) -> Result<(String, usize), SecretProxyError> {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(SecretProxyError::InvalidUrl(
            "URL must not contain whitespace or control characters".to_owned(),
        ));
    }
    let Some(after_scheme) = url.strip_prefix("https://") else {
        return Err(SecretProxyError::InvalidUrl(
            "only https:// URLs are allowed for proxied plugin HTTP requests".to_owned(),
        ));
    };
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if authority.is_empty() {
        return Err(SecretProxyError::InvalidUrl(
            "URL missing host authority".to_owned(),
        ));
    }
    if authority.contains('@') {
        return Err(SecretProxyError::InvalidUrl(
            "URL userinfo ('user:pass@host') is forbidden".to_owned(),
        ));
    }
    if authority.contains("{{") || authority.contains("}}") {
        return Err(SecretProxyError::InvalidPlaceholder(
            "{{secret:name}} placeholders are forbidden inside the URL host".to_owned(),
        ));
    }
    let host_part = match authority.split_once(':') {
        Some((h, port)) => {
            if port != "443" && (port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit())) {
                return Err(SecretProxyError::InvalidUrl(format!(
                    "invalid port '{port}' in URL"
                )));
            }
            h
        }
        None => authority,
    };
    let host =
        normalize_domain(host_part).map_err(|err| SecretProxyError::InvalidUrl(err.to_string()))?;
    Ok((host, "https://".len() + authority_end))
}
