//! Storage backend abstraction and built-in pure-Rust implementations:
//! - [`LocalDirBackend`]: local / external SSD / mounted NAS folder repository
//! - [`S3Backend`]: S3-compatible object storage (Cloudflare R2, Aliyun OSS, Tencent COS, MinIO, AWS S3) via AWS SigV4
//! - [`WebDavBackend`]: WebDAV servers (Jianguoyun, Synology NAS, Nextcloud, Alist) over HTTPS Basic Auth

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::Utc;
use secrecy::{ExposeSecret as _, SecretString};
use ureq::http::{Method, Request};
use url::Url;

use crate::crypto::{base64_encode, hex_encode, hmac_sha256, sha256_hex};
use crate::error::{SyncError, SyncResult};
use crate::model::BackendConfig;

/// Maximum object download size (256 MiB) for a single blob.
const MAX_OBJECT_BYTES: u64 = 256 * 1024 * 1024;
/// Network timeout per object request.
const HTTP_TIMEOUT: Duration = Duration::from_secs(60);

/// Uniform object-storage interface for content-addressed Pica backup repositories.
///
/// Keys are always clean forward-slash relative paths such as:
/// - `repo.json`
/// - `blobs/ab/<64-hex-sha256>`
/// - `snapshots/<snapshot-id>.json`
pub trait SyncBackend: Send + Sync {
    /// Stores `bytes` atomically under `key`.
    fn put_object(&self, key: &str, bytes: &[u8]) -> SyncResult<()>;

    /// Reads the raw bytes stored at `key`, or `Ok(None)` if absent.
    fn get_object(&self, key: &str) -> SyncResult<Option<Vec<u8>>>;

    /// Checks whether `key` already exists (used to skip redundant image uploads).
    fn head_object(&self, key: &str) -> SyncResult<bool>;

    /// Lists every object key starting with `prefix` (e.g. `"snapshots/"`, `"blobs/"`).
    fn list_prefix(&self, prefix: &str) -> SyncResult<Vec<String>>;

    /// Lists every object key starting with `prefix` together with its stored byte
    /// size from metadata (directory stat, S3 `<Size>`, or WebDAV `<getcontentlength>`),
    /// avoiding full object downloads during garbage collection.
    fn list_prefix_with_sizes(&self, prefix: &str) -> SyncResult<Vec<(String, u64)>> {
        Ok(self
            .list_prefix(prefix)?
            .into_iter()
            .map(|k| (k, 0))
            .collect())
    }

    /// Deletes `key` if it exists (idempotent no-op when already absent).
    fn delete_object(&self, key: &str) -> SyncResult<()>;

    /// Verifies connectivity and write/read reachability for the configured target.
    fn test_connection(&self) -> SyncResult<()>;
}

/// Validates and normalizes an object key inside a repository (`a/b/c`, no `..`).
fn sanitize_key(key: &str) -> SyncResult<String> {
    let trimmed = key.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err(SyncError::UnsafePath(key.to_owned()));
    }
    for comp in trimmed.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return Err(SyncError::UnsafePath(key.to_owned()));
        }
    }
    Ok(trimmed.to_owned())
}

// -----------------------------------------------------------------------------
// 1. LocalDirBackend (local folder, external SSD, mounted NAS)
// -----------------------------------------------------------------------------

/// Content-addressed backup repository stored in a local directory or mounted volume.
#[derive(Clone, Debug)]
pub struct LocalDirBackend {
    root: PathBuf,
}

impl LocalDirBackend {
    /// Opens or prepares a local directory repository at `root`.
    pub fn new(root: PathBuf) -> SyncResult<Self> {
        if root.as_os_str().is_empty() {
            return Err(SyncError::InvalidConfig(
                "local backup directory path cannot be empty".into(),
            ));
        }
        Ok(Self { root })
    }

    fn resolve(&self, key: &str) -> SyncResult<PathBuf> {
        let clean = sanitize_key(key)?;
        Ok(self.root.join(clean))
    }
}

impl SyncBackend for LocalDirBackend {
    fn put_object(&self, key: &str, bytes: &[u8]) -> SyncResult<()> {
        static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let target = self.resolve(key)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| SyncError::io(parent, e))?;
        }
        let file_name = target.file_name().and_then(|n| n.to_str()).unwrap_or("obj");
        let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = target.with_file_name(format!(
            ".{file_name}.{}.{seq}.pica-tmp",
            std::process::id()
        ));
        let write_res = (|| -> std::io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()
        })();
        if let Err(e) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(SyncError::io(&tmp, e));
        }
        if let Err(e) = fs::rename(&tmp, &target) {
            let _ = fs::remove_file(&tmp);
            return Err(SyncError::io(&target, e));
        }
        Ok(())
    }

    fn get_object(&self, key: &str) -> SyncResult<Option<Vec<u8>>> {
        let target = self.resolve(key)?;
        match fs::read(&target) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(SyncError::io(target, err)),
        }
    }

    fn head_object(&self, key: &str) -> SyncResult<bool> {
        let target = self.resolve(key)?;
        Ok(target.is_file())
    }

    fn list_prefix(&self, prefix: &str) -> SyncResult<Vec<String>> {
        Ok(self
            .list_prefix_with_sizes(prefix)?
            .into_iter()
            .map(|(k, _)| k)
            .collect())
    }

    fn list_prefix_with_sizes(&self, prefix: &str) -> SyncResult<Vec<(String, u64)>> {
        if !self.root.exists() {
            return Ok(Vec::new());
        }
        let norm_prefix = prefix.trim_start_matches('/');
        let mut out = Vec::new();
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() {
                    continue;
                }
                let path = entry.path();
                if ft.is_dir() {
                    stack.push(path);
                } else if ft.is_file() {
                    let name = entry.file_name();
                    if name.to_string_lossy().ends_with(".pica-tmp") {
                        continue;
                    }
                    if let Ok(rel) = path.strip_prefix(&self.root) {
                        let rel_str = rel
                            .components()
                            .map(|c| c.as_os_str().to_string_lossy())
                            .collect::<Vec<_>>()
                            .join("/");
                        if rel_str.starts_with(norm_prefix) {
                            let size = entry.metadata().map_or(0, |m| m.len());
                            out.push((rel_str, size));
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    fn delete_object(&self, key: &str) -> SyncResult<()> {
        let target = self.resolve(key)?;
        match fs::remove_file(&target) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(SyncError::io(target, err)),
        }
    }

    fn test_connection(&self) -> SyncResult<()> {
        fs::create_dir_all(&self.root).map_err(|e| SyncError::io(&self.root, e))?;
        let probe = self.root.join(".pica-write-probe");
        fs::write(&probe, b"ok").map_err(|e| SyncError::io(&probe, e))?;
        let _ = fs::remove_file(&probe);
        Ok(())
    }
}

// -----------------------------------------------------------------------------
// 2. S3Backend (AWS SigV4 over ureq + rustls: R2 / OSS / COS / MinIO / S3)
// -----------------------------------------------------------------------------

/// S3-compatible object storage backend authenticated via pure-Rust AWS SigV4.
pub struct S3Backend {
    agent: ureq::Agent,
    endpoint: Url,
    region: String,
    bucket: String,
    prefix: String,
    access_key_id: String,
    secret_access_key: SecretString,
    path_style: bool,
}

impl std::fmt::Debug for S3Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Backend")
            .field("endpoint", &self.endpoint.as_str())
            .field("region", &self.region)
            .field("bucket", &self.bucket)
            .field("prefix", &self.prefix)
            .field("path_style", &self.path_style)
            .finish_non_exhaustive()
    }
}

impl S3Backend {
    /// Constructs a validated S3 backend (requires HTTPS unless loopback for tests).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        endpoint: &str,
        region: &str,
        bucket: &str,
        prefix: &str,
        access_key_id: &str,
        secret_access_key: SecretString,
        path_style: bool,
    ) -> SyncResult<Self> {
        let parsed = Url::parse(endpoint.trim())
            .map_err(|e| SyncError::InvalidConfig(format!("invalid S3 endpoint URL: {e}")))?;
        validate_endpoint_scheme(&parsed, "S3")?;
        if bucket.trim().is_empty() {
            return Err(SyncError::InvalidConfig(
                "S3 bucket name cannot be empty".into(),
            ));
        }
        if access_key_id.trim().is_empty() || secret_access_key.expose_secret().is_empty() {
            return Err(SyncError::MissingCredential(
                "S3 Access Key ID and Secret Access Key are required".into(),
            ));
        }
        let region = if region.trim().is_empty() {
            "auto".to_owned()
        } else {
            region.trim().to_owned()
        };
        Ok(Self {
            agent: build_http_agent(),
            endpoint: parsed,
            region,
            bucket: bucket.trim().to_owned(),
            prefix: prefix.trim_matches('/').to_owned(),
            access_key_id: access_key_id.trim().to_owned(),
            secret_access_key,
            path_style,
        })
    }

    fn full_key(&self, key: &str) -> SyncResult<String> {
        let clean = sanitize_key(key)?;
        if self.prefix.is_empty() {
            Ok(clean)
        } else {
            Ok(format!("{}/{clean}", self.prefix))
        }
    }

    fn strip_prefix<'a>(&self, full: &'a str) -> Option<&'a str> {
        if self.prefix.is_empty() {
            Some(full)
        } else {
            full.strip_prefix(&format!("{}/", self.prefix))
        }
    }

    fn object_target(&self, object_key: Option<&str>) -> (String, String, String) {
        let base_host = self.endpoint.host_str().unwrap_or("localhost");
        let port_suffix = self
            .endpoint
            .port()
            .map_or(String::new(), |p| format!(":{p}"));
        let (host_header, canonical_uri) = if self.path_style {
            let mut uri = format!("/{}", uri_encode_segment(&self.bucket));
            if let Some(k) = object_key {
                for seg in k.split('/') {
                    uri.push('/');
                    uri.push_str(&uri_encode_segment(seg));
                }
            }
            (format!("{base_host}{port_suffix}"), uri)
        } else {
            let host = format!("{}.{base_host}{port_suffix}", self.bucket);
            let mut uri = String::new();
            if let Some(k) = object_key {
                for seg in k.split('/') {
                    uri.push('/');
                    uri.push_str(&uri_encode_segment(seg));
                }
            } else {
                uri.push('/');
            }
            (host, uri)
        };
        let url = format!("{}://{host_header}{canonical_uri}", self.endpoint.scheme());
        (url, host_header, canonical_uri)
    }

    fn signed_request(
        &self,
        method: &str,
        object_key: Option<&str>,
        query: &[(&str, &str)],
        payload: &[u8],
    ) -> SyncResult<(u16, Vec<u8>)> {
        let (base_url, host_header, canonical_uri) = self.object_target(object_key);
        let mut sorted_q: Vec<(String, String)> = query
            .iter()
            .map(|(k, v)| (uri_encode_segment(k), uri_encode_segment(v)))
            .collect();
        sorted_q.sort();
        let canonical_query = sorted_q
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        let full_url = if canonical_query.is_empty() {
            base_url
        } else {
            format!("{base_url}?{canonical_query}")
        };

        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let payload_hash = sha256_hex(payload);

        let canonical_headers = format!(
            "host:{host_header}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n"
        );
        let signed_headers = "host;x-amz-content-sha256;x-amz-date";
        let canonical_request = format!(
            "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
        );

        let credential_scope = format!("{date_stamp}/{}/s3/aws4_request", self.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
            sha256_hex(canonical_request.as_bytes())
        );

        let k_secret = format!("AWS4{}", self.secret_access_key.expose_secret());
        let k_date = hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes());
        let k_region = hmac_sha256(&k_date, self.region.as_bytes());
        let k_service = hmac_sha256(&k_region, b"s3");
        let k_signing = hmac_sha256(&k_service, b"aws4_request");
        let signature = hex_encode(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.access_key_id
        );

        let parsed_method = Method::from_bytes(method.as_bytes())
            .map_err(|e| SyncError::Backend(format!("invalid HTTP method: {e}")))?;
        let req = Request::builder()
            .method(parsed_method)
            .uri(&full_url)
            .header("Host", &host_header)
            .header("x-amz-date", &amz_date)
            .header("x-amz-content-sha256", &payload_hash)
            .header("Authorization", &authorization)
            .body(payload.to_vec())
            .map_err(|e| SyncError::Backend(format!("build S3 request: {e}")))?;

        let mut resp = self
            .agent
            .run(req)
            .map_err(|e| SyncError::Backend(format!("S3 {method} failed: {e}")))?;
        let status = resp.status().as_u16();
        let body = if method == "HEAD" {
            Vec::new()
        } else {
            resp.body_mut()
                .with_config()
                .limit(MAX_OBJECT_BYTES)
                .read_to_vec()
                .map_err(|e| SyncError::Backend(format!("read S3 body: {e}")))?
        };
        Ok((status, body))
    }
}

impl SyncBackend for S3Backend {
    fn put_object(&self, key: &str, bytes: &[u8]) -> SyncResult<()> {
        let full = self.full_key(key)?;
        let (status, body) = self.signed_request("PUT", Some(&full), &[], bytes)?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(SyncError::Backend(format!(
                "S3 PUT {full} returned HTTP {status}: {}",
                String::from_utf8_lossy(&body)
            )))
        }
    }

    fn get_object(&self, key: &str) -> SyncResult<Option<Vec<u8>>> {
        let full = self.full_key(key)?;
        let (status, body) = self.signed_request("GET", Some(&full), &[], &[])?;
        if status == 404 {
            Ok(None)
        } else if (200..300).contains(&status) {
            Ok(Some(body))
        } else {
            Err(SyncError::Backend(format!(
                "S3 GET {full} returned HTTP {status}"
            )))
        }
    }

    fn head_object(&self, key: &str) -> SyncResult<bool> {
        let full = self.full_key(key)?;
        let (status, _) = self.signed_request("HEAD", Some(&full), &[], &[])?;
        if status == 404 {
            Ok(false)
        } else if (200..300).contains(&status) {
            Ok(true)
        } else {
            Err(SyncError::Backend(format!(
                "S3 HEAD {full} returned HTTP {status}"
            )))
        }
    }

    fn list_prefix(&self, prefix: &str) -> SyncResult<Vec<String>> {
        Ok(self
            .list_prefix_with_sizes(prefix)?
            .into_iter()
            .map(|(k, _)| k)
            .collect())
    }

    fn list_prefix_with_sizes(&self, prefix: &str) -> SyncResult<Vec<(String, u64)>> {
        let norm = prefix.trim_start_matches('/');
        let full_prefix = if self.prefix.is_empty() {
            norm.to_owned()
        } else if norm.is_empty() {
            format!("{}/", self.prefix)
        } else {
            format!("{}/{norm}", self.prefix)
        };
        let mut results: BTreeMap<String, u64> = BTreeMap::new();
        let mut continuation: Option<String> = None;
        loop {
            let mut query: Vec<(&str, &str)> = vec![("list-type", "2")];
            if !full_prefix.is_empty() {
                query.push(("prefix", &full_prefix));
            }
            if let Some(ref tok) = continuation {
                query.push(("continuation-token", tok.as_str()));
            }
            let (status, body) = self.signed_request("GET", None, &query, &[])?;
            if !(200..300).contains(&status) {
                return Err(SyncError::Backend(format!(
                    "S3 ListObjectsV2 returned HTTP {status}: {}",
                    String::from_utf8_lossy(&body)
                )));
            }
            let xml = String::from_utf8_lossy(&body);
            let content_blocks = extract_xml_blocks(&xml, "Contents");
            if content_blocks.is_empty() {
                for raw_key in extract_xml_tags(&xml, "Key") {
                    let decoded = xml_unescape(&raw_key);
                    if let Some(stripped) = self.strip_prefix(&decoded)
                        && stripped.starts_with(norm)
                    {
                        results.entry(stripped.to_owned()).or_insert(0);
                    }
                }
            } else {
                for block in content_blocks {
                    let Some(raw_key) = extract_xml_tags(&block, "Key").into_iter().next() else {
                        continue;
                    };
                    let size = extract_xml_tags(&block, "Size")
                        .first()
                        .and_then(|s| s.trim().parse::<u64>().ok())
                        .unwrap_or(0);
                    let decoded = xml_unescape(&raw_key);
                    if let Some(stripped) = self.strip_prefix(&decoded)
                        && stripped.starts_with(norm)
                    {
                        results.insert(stripped.to_owned(), size);
                    }
                }
            }
            let truncated = extract_xml_tags(&xml, "IsTruncated")
                .first()
                .is_some_and(|s| s.eq_ignore_ascii_case("true"));
            if truncated {
                continuation = extract_xml_tags(&xml, "NextContinuationToken")
                    .into_iter()
                    .next()
                    .map(|s| xml_unescape(&s));
                if continuation.is_none() {
                    break;
                }
            } else {
                break;
            }
        }
        Ok(results.into_iter().collect())
    }

    fn delete_object(&self, key: &str) -> SyncResult<()> {
        let full = self.full_key(key)?;
        let (status, _) = self.signed_request("DELETE", Some(&full), &[], &[])?;
        if (200..300).contains(&status) || status == 404 {
            Ok(())
        } else {
            Err(SyncError::Backend(format!(
                "S3 DELETE {full} returned HTTP {status}"
            )))
        }
    }

    fn test_connection(&self) -> SyncResult<()> {
        let query = [("list-type", "2"), ("max-keys", "1")];
        let (status, body) = self.signed_request("GET", None, &query, &[])?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(SyncError::Backend(format!(
                "S3 bucket check returned HTTP {status}: {}",
                String::from_utf8_lossy(&body)
            )))
        }
    }
}

// -----------------------------------------------------------------------------
// 3. WebDavBackend (Jianguoyun, Synology NAS, Nextcloud, Alist)
// -----------------------------------------------------------------------------

/// WebDAV backend authenticated via HTTPS Basic Auth (`PUT`, `GET`, `HEAD`, `MKCOL`, `PROPFIND`, `DELETE`).
pub struct WebDavBackend {
    agent: ureq::Agent,
    base_url: Url,
    root_path: String,
    auth_header: SecretString,
}

impl std::fmt::Debug for WebDavBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebDavBackend")
            .field("base_url", &self.base_url.as_str())
            .field("root_path", &self.root_path)
            .finish_non_exhaustive()
    }
}

impl WebDavBackend {
    /// Constructs a validated WebDAV backend (requires HTTPS unless loopback for tests).
    pub fn new(
        base_url: &str,
        username: &str,
        password: SecretString,
        root_path: &str,
    ) -> SyncResult<Self> {
        let parsed = Url::parse(base_url.trim())
            .map_err(|e| SyncError::InvalidConfig(format!("invalid WebDAV URL: {e}")))?;
        validate_endpoint_scheme(&parsed, "WebDAV")?;
        if username.trim().is_empty() || password.expose_secret().is_empty() {
            return Err(SyncError::MissingCredential(
                "WebDAV username and password are required".into(),
            ));
        }
        let creds = format!("{}:{}", username.trim(), password.expose_secret());
        let auth_header = SecretString::from(format!("Basic {}", base64_encode(creds.as_bytes())));
        Ok(Self {
            agent: build_http_agent(),
            base_url: parsed,
            root_path: root_path.trim_matches('/').to_owned(),
            auth_header,
        })
    }

    fn url_for_rel(&self, rel: &str) -> String {
        let base = self.base_url.as_str().trim_end_matches('/');
        let mut parts = Vec::new();
        if !self.root_path.is_empty() {
            for seg in self.root_path.split('/').filter(|s| !s.is_empty()) {
                parts.push(uri_encode_segment(seg));
            }
        }
        for seg in rel.split('/').filter(|s| !s.is_empty()) {
            parts.push(uri_encode_segment(seg));
        }
        if parts.is_empty() {
            format!("{base}/")
        } else {
            format!("{base}/{}", parts.join("/"))
        }
    }

    fn run_raw(
        &self,
        method: &str,
        url: &str,
        extra_headers: &[(&str, &str)],
        body: &[u8],
    ) -> SyncResult<(u16, Vec<u8>)> {
        let m = Method::from_bytes(method.as_bytes())
            .map_err(|e| SyncError::Backend(format!("invalid WebDAV method: {e}")))?;
        let mut builder = Request::builder()
            .method(m)
            .uri(url)
            .header("Authorization", self.auth_header.expose_secret());
        for (k, v) in extra_headers {
            builder = builder.header(*k, *v);
        }
        let req = builder
            .body(body.to_vec())
            .map_err(|e| SyncError::Backend(format!("build WebDAV request: {e}")))?;
        let mut resp = self
            .agent
            .run(req)
            .map_err(|e| SyncError::Backend(format!("WebDAV {method} failed: {e}")))?;
        let status = resp.status().as_u16();
        let data = if method == "HEAD" {
            Vec::new()
        } else {
            resp.body_mut()
                .with_config()
                .limit(MAX_OBJECT_BYTES)
                .read_to_vec()
                .map_err(|e| SyncError::Backend(format!("read WebDAV body: {e}")))?
        };
        Ok((status, data))
    }

    fn ensure_collections(&self, key: &str) -> SyncResult<()> {
        let mut acc = String::new();
        // Ensure root_path itself exists.
        if !self.root_path.is_empty() {
            let root_url = self.url_for_rel("");
            let _ = self.run_raw("MKCOL", &root_url, &[], &[])?;
        }
        let segments: Vec<&str> = key.split('/').collect();
        if segments.len() <= 1 {
            return Ok(());
        }
        for seg in &segments[..segments.len() - 1] {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(seg);
            let url = format!("{}/", self.url_for_rel(&acc).trim_end_matches('/'));
            let (status, _) = self.run_raw("MKCOL", &url, &[], &[])?;
            // 201 Created, 405 Method Not Allowed / 301 / 409 already exists.
            if !(200..300).contains(&status) && !matches!(status, 301 | 405 | 409) {
                return Err(SyncError::Backend(format!(
                    "WebDAV MKCOL {acc} returned HTTP {status}"
                )));
            }
        }
        Ok(())
    }

    fn list_dir_recursive(&self, rel_dir: &str, out: &mut BTreeMap<String, u64>) -> SyncResult<()> {
        let url = format!("{}/", self.url_for_rel(rel_dir).trim_end_matches('/'));
        let propfind_body = br#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/></d:prop></d:propfind>"#;
        let (status, body) = self.run_raw(
            "PROPFIND",
            &url,
            &[("Depth", "1"), ("Content-Type", "application/xml")],
            propfind_body,
        )?;
        if status == 404 {
            return Ok(());
        }
        if !(200..300).contains(&status) {
            return Err(SyncError::Backend(format!(
                "WebDAV PROPFIND {rel_dir} returned HTTP {status}"
            )));
        }
        let xml = String::from_utf8_lossy(&body);
        let base_path = self.base_url.path().trim_end_matches('/');
        let repo_prefix = if self.root_path.is_empty() {
            format!("{base_path}/")
        } else {
            format!("{base_path}/{}/", self.root_path.trim_matches('/'))
        };
        let norm_self = rel_dir.trim_matches('/');
        for resp_block in extract_xml_blocks(&xml, "response") {
            let Some(raw_href) = extract_xml_tags(&resp_block, "href").into_iter().next() else {
                continue;
            };
            let href = xml_unescape(&raw_href);
            let path_only = Url::parse(&href)
                .ok()
                .map_or_else(|| href.clone(), |u| u.path().to_owned());
            let decoded_path = percent_decode(&path_only);
            let Some(rel) = decoded_path.strip_prefix(&repo_prefix) else {
                continue;
            };
            let trimmed = rel.trim_matches('/');
            if trimmed.is_empty() || trimmed == norm_self {
                continue;
            }
            let is_dir = resp_block.contains("collection") || decoded_path.ends_with('/');
            if is_dir {
                self.list_dir_recursive(trimmed, out)?;
            } else {
                let size = extract_xml_tags(&resp_block, "getcontentlength")
                    .first()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                out.insert(trimmed.to_owned(), size);
            }
        }
        Ok(())
    }
}

impl SyncBackend for WebDavBackend {
    fn put_object(&self, key: &str, bytes: &[u8]) -> SyncResult<()> {
        let clean = sanitize_key(key)?;
        self.ensure_collections(&clean)?;
        let url = self.url_for_rel(&clean);
        let (status, _) = self.run_raw("PUT", &url, &[], bytes)?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(SyncError::Backend(format!(
                "WebDAV PUT {clean} returned HTTP {status}"
            )))
        }
    }

    fn get_object(&self, key: &str) -> SyncResult<Option<Vec<u8>>> {
        let clean = sanitize_key(key)?;
        let url = self.url_for_rel(&clean);
        let (status, body) = self.run_raw("GET", &url, &[], &[])?;
        if status == 404 {
            Ok(None)
        } else if (200..300).contains(&status) {
            Ok(Some(body))
        } else {
            Err(SyncError::Backend(format!(
                "WebDAV GET {clean} returned HTTP {status}"
            )))
        }
    }

    fn head_object(&self, key: &str) -> SyncResult<bool> {
        let clean = sanitize_key(key)?;
        let url = self.url_for_rel(&clean);
        let (status, _) = self.run_raw("HEAD", &url, &[], &[])?;
        if status == 404 {
            Ok(false)
        } else if (200..300).contains(&status) {
            Ok(true)
        } else {
            Err(SyncError::Backend(format!(
                "WebDAV HEAD {clean} returned HTTP {status}"
            )))
        }
    }

    fn list_prefix(&self, prefix: &str) -> SyncResult<Vec<String>> {
        Ok(self
            .list_prefix_with_sizes(prefix)?
            .into_iter()
            .map(|(k, _)| k)
            .collect())
    }

    fn list_prefix_with_sizes(&self, prefix: &str) -> SyncResult<Vec<(String, u64)>> {
        let norm = prefix.trim_matches('/');
        let mut out = BTreeMap::new();
        self.list_dir_recursive(norm, &mut out)?;
        Ok(out
            .into_iter()
            .filter(|(k, _)| k.starts_with(prefix.trim_start_matches('/')))
            .collect())
    }

    fn delete_object(&self, key: &str) -> SyncResult<()> {
        let clean = sanitize_key(key)?;
        let url = self.url_for_rel(&clean);
        let (status, _) = self.run_raw("DELETE", &url, &[], &[])?;
        if (200..300).contains(&status) || status == 404 {
            Ok(())
        } else {
            Err(SyncError::Backend(format!(
                "WebDAV DELETE {clean} returned HTTP {status}"
            )))
        }
    }

    fn test_connection(&self) -> SyncResult<()> {
        let url = format!("{}/", self.url_for_rel("").trim_end_matches('/'));
        let _ = self.run_raw("MKCOL", &url, &[], &[])?;
        let (status, _) = self.run_raw("PROPFIND", &url, &[("Depth", "0")], &[])?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(SyncError::Backend(format!(
                "WebDAV connection check returned HTTP {status}"
            )))
        }
    }
}

/// Instantiates the concrete [`SyncBackend`] for a [`BackendConfig`] and its secrets.
pub fn open_backend(
    config: &BackendConfig,
    secrets: &crate::credentials::RepoSecrets,
) -> SyncResult<Box<dyn SyncBackend>> {
    match config {
        BackendConfig::LocalDir { path } => Ok(Box::new(LocalDirBackend::new(path.clone())?)),
        BackendConfig::S3 {
            endpoint,
            region,
            bucket,
            prefix,
            access_key_id,
            path_style,
        } => {
            let secret = secrets.s3_secret_key.clone().ok_or_else(|| {
                SyncError::MissingCredential("S3 Secret Access Key not found in keychain".into())
            })?;
            Ok(Box::new(S3Backend::new(
                endpoint,
                region,
                bucket,
                prefix,
                access_key_id,
                secret,
                *path_style,
            )?))
        }
        BackendConfig::WebDav {
            base_url,
            username,
            root_path,
        } => {
            let password = secrets.webdav_password.clone().ok_or_else(|| {
                SyncError::MissingCredential("WebDAV password not found in keychain".into())
            })?;
            Ok(Box::new(WebDavBackend::new(
                base_url, username, password, root_path,
            )?))
        }
    }
}

// -----------------------------------------------------------------------------
// Shared HTTP, URI encoding, and minimal XML helpers
// -----------------------------------------------------------------------------

fn build_http_agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(HTTP_TIMEOUT))
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .max_redirects(2)
            .user_agent("Pica-Sync/1.0")
            .build(),
    )
}

fn validate_endpoint_scheme(url: &Url, label: &str) -> SyncResult<()> {
    match url.scheme() {
        "https" => Ok(()),
        "http" => {
            let host = url.host_str().unwrap_or("");
            if matches!(host, "127.0.0.1" | "localhost" | "::1") {
                Ok(())
            } else {
                Err(SyncError::InvalidConfig(format!(
                    "{label} endpoint must use HTTPS (got http://{host})"
                )))
            }
        }
        other => Err(SyncError::InvalidConfig(format!(
            "{label} endpoint uses unsupported scheme '{other}'"
        ))),
    }
}

fn uri_encode_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn xml_unescape(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// Extracts inner text of XML elements matching `<tag>` or `<ns:tag>`.
fn extract_xml_tags(xml: &str, local_name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(lt) = rest.find('<') {
        rest = &rest[lt + 1..];
        let Some(gt) = rest.find('>') else {
            break;
        };
        let header = &rest[..gt];
        rest = &rest[gt + 1..];
        if header.starts_with('/') || header.starts_with('?') || header.starts_with('!') {
            continue;
        }
        let raw_tag = header.split_whitespace().next().unwrap_or("");
        let stripped = raw_tag.rsplit(':').next().unwrap_or(raw_tag);
        if stripped.eq_ignore_ascii_case(local_name) && !header.ends_with('/') {
            let close_pat = format!("</{raw_tag}>");
            if let Some(end_idx) = rest.find(&close_pat) {
                out.push(rest[..end_idx].to_owned());
                rest = &rest[end_idx + close_pat.len()..];
            }
        }
    }
    out
}

/// Extracts full inner XML blocks of `<response>` / `<d:response>` tags.
fn extract_xml_blocks(xml: &str, local_name: &str) -> Vec<String> {
    extract_xml_tags(xml, local_name)
}

/// Helper to check whether a relative path is safe to materialize inside a workspace.
/// Rejects `..`, empty segments, and any intermediate or leaf symlink on disk so a
/// malicious or accidental symlink inside `root` can never redirect writes outside `root`.
pub(crate) fn validate_workspace_rel_path(root: &Path, rel: &str) -> SyncResult<PathBuf> {
    let clean = sanitize_key(rel)?;
    let mut cur = root.to_path_buf();
    for seg in clean.split('/') {
        cur.push(seg);
        if let Ok(meta) = fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return Err(SyncError::UnsafePath(rel.to_owned()));
        }
    }
    if !cur.starts_with(root) {
        return Err(SyncError::UnsafePath(rel.to_owned()));
    }
    Ok(cur)
}
