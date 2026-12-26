//! Cryptographic primitives for content addressing, AWS SigV4 signing, and
//! optional zero-trust client-side End-to-End Encryption (ChaCha20-Poly1305).

use std::num::NonZeroU32;

use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::hmac;
use ring::pbkdf2;
use ring::rand::{SecureRandom as _, SystemRandom};
use secrecy::{ExposeSecret as _, SecretString};
use sha2::{Digest as _, Sha256};

use crate::error::{SyncError, SyncResult};

/// Fixed 8-byte header prepended to every encrypted blob or manifest.
const ENVELOPE_MAGIC: &[u8; 8] = b"PICAENC1";
/// Nonce length for ChaCha20-Poly1305 (96 bits).
const NONCE_LEN: usize = 12;
/// PBKDF2-HMAC-SHA256 iteration count (OWASP strong baseline).
const PBKDF2_ITERATIONS: u32 = 100_000;

/// Derived symmetric key for client-side authenticated encryption (ChaCha20-Poly1305).
pub struct EncryptionKey {
    key: LessSafeKey,
    rng: SystemRandom,
}

impl std::fmt::Debug for EncryptionKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EncryptionKey([redacted])")
    }
}

impl EncryptionKey {
    /// Generates a fresh 16-byte cryptographically random salt encoded as lowercase hex.
    pub fn generate_salt_hex() -> SyncResult<String> {
        let rng = SystemRandom::new();
        let mut salt = [0_u8; 16];
        rng.fill(&mut salt)
            .map_err(|_| SyncError::Crypto("OS CSPRNG unavailable".into()))?;
        Ok(hex_encode(&salt))
    }

    /// Derives a 256-bit ChaCha20-Poly1305 key from `passphrase` and hex-encoded `salt_hex`.
    pub fn derive(passphrase: &SecretString, salt_hex: &str) -> SyncResult<Self> {
        let salt = hex_decode(salt_hex)
            .ok_or_else(|| SyncError::Crypto("invalid hex salt in repository header".into()))?;
        if salt.len() < 16 {
            return Err(SyncError::Crypto(
                "repository encryption salt is shorter than 16 bytes".into(),
            ));
        }
        let mut raw_key = [0_u8; 32];
        let iters = NonZeroU32::new(PBKDF2_ITERATIONS)
            .ok_or_else(|| SyncError::Crypto("invalid PBKDF2 iteration count".into()))?;
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            iters,
            &salt,
            passphrase.expose_secret().as_bytes(),
            &mut raw_key,
        );
        let unbound = UnboundKey::new(&CHACHA20_POLY1305, &raw_key)
            .map_err(|_| SyncError::Crypto("failed to initialize AEAD key".into()))?;
        Ok(Self {
            key: LessSafeKey::new(unbound),
            rng: SystemRandom::new(),
        })
    }

    /// Encrypts `plaintext` with a fresh random 96-bit nonce and authenticated
    /// `aad` (e.g. object key) into `PICAENC1 || nonce || ciphertext || tag`.
    pub fn seal(&self, aad: &[u8], plaintext: &[u8]) -> SyncResult<Vec<u8>> {
        let mut nonce_bytes = [0_u8; NONCE_LEN];
        self.rng
            .fill(&mut nonce_bytes)
            .map_err(|_| SyncError::Crypto("OS CSPRNG failed generating nonce".into()))?;
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let mut buf = Vec::with_capacity(
            ENVELOPE_MAGIC.len() + NONCE_LEN + plaintext.len() + CHACHA20_POLY1305.tag_len(),
        );
        buf.extend_from_slice(ENVELOPE_MAGIC);
        buf.extend_from_slice(&nonce_bytes);
        let payload_start = buf.len();
        buf.extend_from_slice(plaintext);
        let tag = self
            .key
            .seal_in_place_separate_tag(nonce, Aad::from(aad), &mut buf[payload_start..])
            .map_err(|_| SyncError::Crypto("AEAD seal failed".into()))?;
        buf.extend_from_slice(tag.as_ref());
        Ok(buf)
    }

    /// Verifies and decrypts an envelope produced by [`Self::seal`].
    pub fn open(&self, aad: &[u8], envelope: &[u8]) -> SyncResult<Vec<u8>> {
        let min_len = ENVELOPE_MAGIC.len() + NONCE_LEN + CHACHA20_POLY1305.tag_len();
        if envelope.len() < min_len || &envelope[..ENVELOPE_MAGIC.len()] != ENVELOPE_MAGIC {
            return Err(SyncError::Crypto(
                "object is not a valid PICAENC1 encrypted payload".into(),
            ));
        }
        let nonce_start = ENVELOPE_MAGIC.len();
        let nonce_end = nonce_start + NONCE_LEN;
        let mut nonce_bytes = [0_u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(&envelope[nonce_start..nonce_end]);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let mut in_out = envelope[nonce_end..].to_vec();
        let plain = self
            .key
            .open_in_place(nonce, Aad::from(aad), &mut in_out)
            .map_err(|_| {
                SyncError::Crypto(
                    "decryption failed (wrong E2EE passphrase or tampered object)".into(),
                )
            })?;
        Ok(plain.to_vec())
    }
}

/// Computes lowercase hex SHA-256 digest of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex_encode(&digest)
}

/// Computes raw 32-byte HMAC-SHA256 using `ring`.
#[must_use]
pub(crate) fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    let tag = hmac::sign(&k, data);
    let mut out = [0_u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

/// Encodes `bytes` as lowercase hexadecimal string.
#[must_use]
pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Decodes a lowercase/uppercase hex string into bytes.
#[must_use]
pub(crate) fn hex_decode(input: &str) -> Option<Vec<u8>> {
    let s = input.trim();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let (chunks, _) = bytes.as_chunks::<2>();
    for chunk in chunks {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Streams `path` through SHA-256 using a fixed 64 KiB buffer (never reads the whole file into RAM).
pub(crate) fn sha256_file(path: &std::path::Path) -> SyncResult<String> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).map_err(|e| SyncError::io(path, e))?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(SyncError::io(path, e)),
        };
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

/// Standard RFC 4648 Base64 encoder (used for HTTP Basic Auth on WebDAV).
#[must_use]
pub(crate) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i];
        let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if i + 1 < input.len() {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e2ee_roundtrip_and_tamper_detection() {
        let salt = EncryptionKey::generate_salt_hex().unwrap();
        let key = EncryptionKey::derive(&SecretString::from("my-notes-passphrase"), &salt).unwrap();
        let sealed = key
            .seal(b"blobs/aa/deadbeef", b"hello markdown & images")
            .unwrap();
        assert_ne!(&sealed, b"hello markdown & images");
        let opened = key.open(b"blobs/aa/deadbeef", &sealed).unwrap();
        assert_eq!(opened, b"hello markdown & images");

        // Wrong AAD must fail authentication.
        assert!(key.open(b"blobs/bb/other", &sealed).is_err());

        // Wrong passphrase must fail decryption.
        let wrong = EncryptionKey::derive(&SecretString::from("wrong-pass"), &salt).unwrap();
        assert!(wrong.open(b"blobs/aa/deadbeef", &sealed).is_err());
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
    }
}
