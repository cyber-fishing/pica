//! Keyring-backed [`SecretVault`] and host-proxied outbound HTTPS execution
//! for external plugins (`{{secret:name}}` injection + response scrubbing).
//!
//! # Security Invariants (Issue #502)
//! 1. Plaintext secrets are retrieved from the OS keychain ([`KeyringSecretVault`])
//!    or an injected [`SecretVault`] strictly inside host memory; plugin JS
//!    never sees raw secret strings.
//! 2. Every outbound call passes [`SecretProxy::prepare_request`], enforcing
//!    `https://`, user-approved domain allowlist, user-approved secret slots,
//!    and live SHA-256 script content-hash verification.
//! 3. Any echoed secret substring in the HTTP response body, headers, or error
//!    messages is scrubbed to `[REDACTED]` before returning to JS, and response
//!    bodies are hard-capped at [`MAX_OUTPUT_BYTES`].

use std::collections::BTreeMap;
use std::fmt;
use std::io::Read as _;
use std::time::Duration;

use pica_workbench::plugin_contract::MAX_OUTPUT_BYTES;
use pica_workbench::plugin_security::{
    OutboundHttpRequest, PluginApprovalStore, SecretProxy, SecretValue, SecretVault,
};

/// Keyring service identifier for host-managed plugin secret slots.
pub(crate) const PLUGIN_SECRET_KEYRING_SERVICE: &str = "pica-plugin-secrets";

/// OS keychain-backed [`SecretVault`] for `{{secret:name}}` proxy injection.
///
/// `Debug` NEVER exposes secret values.
#[derive(Clone, Default)]
pub(crate) struct KeyringSecretVault {
    service: String,
}

impl KeyringSecretVault {
    /// Creates a keyring vault using Pica's dedicated plugin secret service name.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            service: PLUGIN_SECRET_KEYRING_SERVICE.to_owned(),
        }
    }
}

impl fmt::Debug for KeyringSecretVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyringSecretVault")
            .field("service", &self.service)
            .finish()
    }
}

impl SecretVault for KeyringSecretVault {
    fn get_secret(&self, name: &str) -> Option<SecretValue> {
        let entry = keyring::Entry::new(&self.service, name).ok()?;
        let secret = entry.get_password().ok()?;
        Some(SecretValue::new(secret))
    }
}

/// Sanitized HTTPS response returned from the host proxy back to plugin JS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PluginHttpResponse {
    /// HTTP status code.
    pub(crate) status: u16,
    /// Scrubbed response body (capped at [`MAX_OUTPUT_BYTES`]).
    pub(crate) body: String,
    /// Scrubbed response headers.
    pub(crate) headers: BTreeMap<String, String>,
}

/// Pluggable host HTTP transport function used by [`execute_proxied_http_request`]
/// (defaults to `ureq` with rustls, 30 s timeout, zero redirects; tests inject
/// deterministic in-memory transports without touching real networks).
pub(crate) type PluginHttpTransport = dyn Fn(&str, &str, &[(String, String)], Option<&str>) -> Result<PluginHttpResponse, String>
    + Send
    + Sync;

/// Executes an outbound plugin HTTPS request strictly through [`SecretProxy`]:
/// validates `https://`, approved domain whitelist, approved secret slots, and
/// live SHA-256 content hash, injects `{{secret:name}}` strictly in host memory,
/// and scrubs any echoed plaintext secrets before returning to JS.
///
/// # Errors
///
/// Returns a scrubbed error message when security validation or transport fails.
pub(crate) fn execute_proxied_http_request(
    plugin_id: &str,
    current_content_hash: &str,
    approvals: &PluginApprovalStore,
    vault: &dyn SecretVault,
    request: &OutboundHttpRequest,
    transport: Option<&PluginHttpTransport>,
) -> Result<PluginHttpResponse, String> {
    let proxy = SecretProxy::new(vault);
    let resolved = proxy
        .prepare_request(plugin_id, current_content_hash, approvals, request)
        .map_err(|err| err.to_string())?;

    let raw_response = resolved.with_host_transport(|method, url, headers, body| {
        if let Some(custom) = transport {
            custom(method, url, headers, body)
        } else {
            default_ureq_transport(method, url, headers, body)
        }
    });

    match raw_response {
        Ok(resp) => {
            let mut scrubbed_body = resolved.scrub_for_plugin(&resp.body);
            if scrubbed_body.len() > MAX_OUTPUT_BYTES {
                let mut cut = MAX_OUTPUT_BYTES;
                while cut > 0 && !scrubbed_body.is_char_boundary(cut) {
                    cut -= 1;
                }
                scrubbed_body.truncate(cut);
            }
            let scrubbed_headers = resp
                .headers
                .into_iter()
                .map(|(k, v)| (k, resolved.scrub_for_plugin(&v)))
                .collect();
            Ok(PluginHttpResponse {
                status: resp.status,
                body: scrubbed_body,
                headers: scrubbed_headers,
            })
        }
        Err(err_msg) => Err(resolved.scrub_for_plugin(&err_msg)),
    }
}

fn default_ureq_transport(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&str>,
) -> Result<PluginHttpResponse, String> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);

    let response = match method {
        "GET" => {
            let mut req = agent.get(url);
            for (k, v) in headers {
                req = req.header(k.as_str(), v.as_str());
            }
            req.call()
        }
        "HEAD" => {
            let mut req = agent.head(url);
            for (k, v) in headers {
                req = req.header(k.as_str(), v.as_str());
            }
            req.call()
        }
        "DELETE" => {
            let mut req = agent.delete(url);
            for (k, v) in headers {
                req = req.header(k.as_str(), v.as_str());
            }
            req.call()
        }
        "POST" => {
            let mut req = agent.post(url);
            for (k, v) in headers {
                req = req.header(k.as_str(), v.as_str());
            }
            req.send(body.unwrap_or(""))
        }
        "PUT" => {
            let mut req = agent.put(url);
            for (k, v) in headers {
                req = req.header(k.as_str(), v.as_str());
            }
            req.send(body.unwrap_or(""))
        }
        "PATCH" => {
            let mut req = agent.patch(url);
            for (k, v) in headers {
                req = req.header(k.as_str(), v.as_str());
            }
            req.send(body.unwrap_or(""))
        }
        other => return Err(format!("unsupported HTTP method '{other}'")),
    }
    .map_err(|err| format!("HTTP request failed: {err}"))?;

    let status = response.status().as_u16();
    let mut out_headers = BTreeMap::new();
    for (k, v) in response.headers() {
        if let Ok(val) = v.to_str() {
            out_headers.insert(k.as_str().to_owned(), val.to_owned());
        }
    }
    let mut bytes = Vec::new();
    let mut reader = response
        .into_body()
        .into_reader()
        .take((MAX_OUTPUT_BYTES + 1) as u64);
    reader
        .read_to_end(&mut bytes)
        .map_err(|err| format!("failed reading HTTP body: {err}"))?;
    let body_text = String::from_utf8_lossy(&bytes).into_owned();
    Ok(PluginHttpResponse {
        status,
        body: body_text,
        headers: out_headers,
    })
}
