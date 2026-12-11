//! Hybrid Logical Clock (HLC), Last-Write-Wins (LWW) cells with tombstones,
//! pure-Rust SHA-1 & FNV-1a hashing, 64-shard addressing, and atomic sandboxed
//! persistence for workspace sidecar files.

use std::cmp::Ordering;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tempfile::Builder;

use crate::sidecar::SidecarError;

/// Number of hash shards under `.pica-meta/<device-id>/<00..3f>.json`.
pub const SHARD_COUNT: usize = 64;

/// 64-bit FNV-1a offset basis.
const FNV1A_64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
/// 64-bit FNV-1a prime.
const FNV1A_64_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Hybrid Logical Clock timestamp with deterministic total ordering
/// `(hlc_ms, counter, device_id)`.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct HlcStamp {
    /// Physical / logical wall-clock milliseconds since Unix epoch.
    pub hlc_ms: u64,
    /// Monotonic logical counter for events within the same millisecond.
    pub counter: u32,
    /// Stable device identifier breaking ties across distinct writers.
    pub device_id: String,
}

impl HlcStamp {
    /// Creates a new HLC timestamp.
    #[must_use]
    pub fn new(hlc_ms: u64, counter: u32, device_id: impl Into<String>) -> Self {
        Self {
            hlc_ms,
            counter,
            device_id: device_id.into(),
        }
    }
}

/// Stateful per-device Hybrid Logical Clock generator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HlcClock {
    device_id: String,
    last_ms: u64,
    counter: u32,
}

impl HlcClock {
    /// Creates a new clock for `device_id`.
    #[must_use]
    pub fn new(device_id: impl Into<String>) -> Self {
        Self {
            device_id: device_id.into(),
            last_ms: 0,
            counter: 0,
        }
    }

    /// Returns this clock's device identifier.
    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Advances the clock for a local event at physical timestamp `now_ms`.
    pub fn tick(&mut self, now_ms: u64) -> HlcStamp {
        if now_ms > self.last_ms {
            self.last_ms = now_ms;
            self.counter = 0;
        } else if let Some(next) = self.counter.checked_add(1) {
            self.counter = next;
        } else {
            self.last_ms = self.last_ms.saturating_add(1);
            self.counter = 0;
        }
        HlcStamp {
            hlc_ms: self.last_ms,
            counter: self.counter,
            device_id: self.device_id.clone(),
        }
    }

    /// Advances the clock using the current system wall-clock time.
    pub fn tick_now(&mut self) -> HlcStamp {
        self.tick(now_unix_ms())
    }

    /// Incorporates a remote or previously stored stamp so subsequent local
    /// writes strictly dominate observed causal history even under clock skew.
    pub fn observe(&mut self, remote: &HlcStamp, now_ms: u64) {
        let max_ms = now_ms.max(self.last_ms).max(remote.hlc_ms);
        if max_ms == self.last_ms && max_ms == remote.hlc_ms {
            self.counter = self.counter.max(remote.counter);
        } else if max_ms == remote.hlc_ms {
            self.last_ms = remote.hlc_ms;
            self.counter = remote.counter;
        } else if max_ms > self.last_ms {
            self.last_ms = max_ms;
            self.counter = 0;
        }
    }

    /// Incorporates `remote` using the current system wall-clock time.
    pub fn observe_now(&mut self, remote: &HlcStamp) {
        self.observe(remote, now_unix_ms());
    }
}

/// A Last-Write-Wins field value stamped with an [`HlcStamp`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LwwValue<T> {
    /// Stored payload.
    pub value: T,
    /// HLC timestamp of this write.
    pub stamp: HlcStamp,
}

impl<T> LwwValue<T> {
    /// Creates a new stamped value.
    #[must_use]
    pub fn new(value: T, stamp: HlcStamp) -> Self {
        Self { value, stamp }
    }

    /// Returns the winning value between `self` and `other` using deterministic
    /// `(hlc_ms, counter, device_id)` ordering.
    #[must_use]
    pub fn merge(self, other: Self) -> Self {
        if other.stamp > self.stamp {
            other
        } else {
            self
        }
    }

    /// Merges `other` into `self` in place when `other` has a strictly newer stamp.
    pub fn merge_in_place(&mut self, other: Self) {
        if other.stamp > self.stamp {
            *self = other;
        }
    }
}

/// A Last-Write-Wins cell supporting both live values and deletion tombstones.
///
/// Forms a deterministic join-semilattice under [`Self::merge`]:
/// - Higher `(hlc_ms, counter, device_id)` always wins.
/// - On identical stamps, tombstone beats live for commutativity/idempotence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LwwEntry<T> {
    /// Live payload when `Some`; tombstone (deleted) when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<T>,
    /// HLC timestamp of the mutation or deletion.
    pub stamp: HlcStamp,
}

impl<T> LwwEntry<T> {
    /// Creates a live LWW entry.
    #[must_use]
    pub fn live(value: T, stamp: HlcStamp) -> Self {
        Self {
            value: Some(value),
            stamp,
        }
    }

    /// Creates a deletion tombstone LWW entry.
    #[must_use]
    pub fn tombstone(stamp: HlcStamp) -> Self {
        Self { value: None, stamp }
    }

    /// Returns `true` when this entry represents a deletion tombstone.
    #[must_use]
    pub fn is_deleted(&self) -> bool {
        self.value.is_none()
    }

    /// Returns a reference to the live value, or `None` if tombstoned.
    #[must_use]
    pub fn as_live(&self) -> Option<&T> {
        self.value.as_ref()
    }

    /// Consumes the entry and returns the live value, or `None` if tombstoned.
    #[must_use]
    pub fn into_live(self) -> Option<T> {
        self.value
    }

    /// Deterministically merges `self` and `other`.
    #[must_use]
    pub fn merge(self, other: Self) -> Self {
        match self.stamp.cmp(&other.stamp) {
            Ordering::Less => other,
            Ordering::Greater => self,
            Ordering::Equal => {
                // Deterministic tie-breaker: tombstone wins over live on equal stamps.
                if other.is_deleted() && !self.is_deleted() {
                    other
                } else {
                    self
                }
            }
        }
    }

    /// Merges `other` into `self` in place.
    pub fn merge_in_place(&mut self, other: Self) {
        match self.stamp.cmp(&other.stamp) {
            Ordering::Less => *self = other,
            Ordering::Greater => {}
            Ordering::Equal => {
                if other.is_deleted() && !self.is_deleted() {
                    *self = other;
                }
            }
        }
    }
}

/// Returns current wall-clock Unix time in milliseconds.
#[must_use]
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Computes the 64-bit FNV-1a hash of `data`.
#[must_use]
pub fn fnv1a_64(data: &[u8]) -> u64 {
    let mut hash = FNV1A_64_OFFSET_BASIS;
    for &byte in data {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV1A_64_PRIME);
    }
    hash
}

/// Computes the 16-character lowercase hex 64-bit FNV-1a hash of `data`.
#[must_use]
pub fn fnv1a_64_hex(data: &[u8]) -> String {
    format!("{:016x}", fnv1a_64(data))
}

/// Computes the pure-Rust RFC 3174 SHA-1 digest of `data` (20 bytes).
///
/// Used strictly for deterministic content/path fingerprinting and 64-way
/// shard distribution (not cryptographic authentication).
#[must_use]
pub fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xefcd_ab89;
    let mut h2: u32 = 0x98ba_dcfe;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xc3d2_e1f0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let (blocks, rem) = data.as_chunks::<64>();
    for block in blocks {
        compress_sha1_block(block, &mut h0, &mut h1, &mut h2, &mut h3, &mut h4);
    }

    let mut tail = [0_u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;

    let padded_len = if rem.len() < 56 { 64 } else { 128 };
    tail[padded_len - 8..padded_len].copy_from_slice(&bit_len.to_be_bytes());

    let (tail_blocks, _) = tail[..padded_len].as_chunks::<64>();
    for block in tail_blocks {
        compress_sha1_block(block, &mut h0, &mut h1, &mut h2, &mut h3, &mut h4);
    }

    let mut out = [0_u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn compress_sha1_block(
    block: &[u8; 64],
    h0: &mut u32,
    h1: &mut u32,
    h2: &mut u32,
    h3: &mut u32,
    h4: &mut u32,
) {
    let mut w = [0_u32; 80];
    let (words, _) = block.as_chunks::<4>();
    for (slot, word) in w.iter_mut().take(16).zip(words) {
        *slot = u32::from_be_bytes(*word);
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }

    let (mut a, mut b, mut c, mut d, mut e) = (*h0, *h1, *h2, *h3, *h4);
    for (i, &word) in w.iter().enumerate() {
        let (f, k) = match i {
            0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999_u32),
            20..=39 => (b ^ c ^ d, 0x6ed9_eba1_u32),
            40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc_u32),
            _ => (b ^ c ^ d, 0xca62_c1d6_u32),
        };
        let temp = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(word);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = temp;
    }

    *h0 = h0.wrapping_add(a);
    *h1 = h1.wrapping_add(b);
    *h2 = h2.wrapping_add(c);
    *h3 = h3.wrapping_add(d);
    *h4 = h4.wrapping_add(e);
}

/// Computes the 40-character lowercase hex SHA-1 digest of `data`.
#[must_use]
pub fn sha1_hex(data: &[u8]) -> String {
    let digest = sha1_digest(data);
    let mut hex = String::with_capacity(40);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Computes the 64-way shard index (`0..=63`) for `id`: `sha1(id)[0] & 0x3f`.
#[must_use]
pub fn shard_index(id: &str) -> u8 {
    sha1_digest(id.as_bytes())[0] & 0x3f
}

/// Computes the 64-way shard filename (`"00.json"`..=`"3f.json"`) for `id`.
#[must_use]
pub fn shard_file_name(id: &str) -> String {
    format!("{:02x}.json", shard_index(id))
}

/// Verifies `target` stays strictly inside `canonical_root` with no symlinks
/// escaping the workspace root, creates parent directories inside the root,
/// and atomically replaces `target` via temp file + fsync + rename.
pub(crate) fn write_sidecar_atomic(
    canonical_root: &Path,
    target: &Path,
    bytes: &[u8],
) -> Result<(), SidecarError> {
    let rel =
        target
            .strip_prefix(canonical_root)
            .map_err(|_| SidecarError::PathOutsideWorkspace {
                path: target.to_path_buf(),
            })?;
    let mut cur = canonical_root.to_path_buf();
    let components: Vec<_> = rel.components().collect();
    if components.is_empty() {
        return Err(SidecarError::PathOutsideWorkspace {
            path: target.to_path_buf(),
        });
    }
    for (idx, comp) in components.iter().enumerate() {
        let std::path::Component::Normal(part) = comp else {
            return Err(SidecarError::PathOutsideWorkspace {
                path: target.to_path_buf(),
            });
        };
        cur.push(part);
        let is_last = idx + 1 == components.len();
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(SidecarError::PathOutsideWorkspace {
                        path: target.to_path_buf(),
                    });
                }
                if !is_last && !meta.is_dir() {
                    return Err(SidecarError::Io {
                        path: cur,
                        source: std::io::Error::new(
                            std::io::ErrorKind::NotADirectory,
                            "expected sidecar directory component",
                        ),
                    });
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if !is_last {
                    std::fs::create_dir(&cur).map_err(|source| SidecarError::Io {
                        path: cur.clone(),
                        source,
                    })?;
                }
            }
            Err(source) => return Err(SidecarError::Io { path: cur, source }),
        }
    }

    let parent = cur
        .parent()
        .ok_or_else(|| SidecarError::PathOutsideWorkspace {
            path: target.to_path_buf(),
        })?;
    let real_parent = std::fs::canonicalize(parent).map_err(|source| SidecarError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    if !real_parent.starts_with(canonical_root) {
        return Err(SidecarError::PathOutsideWorkspace {
            path: target.to_path_buf(),
        });
    }

    let mut builder = Builder::new();
    builder.prefix(".pica-sidecar-").suffix(".pica-tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o644));
    }
    let mut temp = builder
        .tempfile_in(&real_parent)
        .map_err(|source| SidecarError::Io {
            path: real_parent.clone(),
            source,
        })?;
    temp.write_all(bytes).map_err(|source| SidecarError::Io {
        path: cur.clone(),
        source,
    })?;
    temp.as_file()
        .sync_all()
        .map_err(|source| SidecarError::Io {
            path: cur.clone(),
            source,
        })?;
    let final_path: PathBuf =
        real_parent.join(
            cur.file_name()
                .ok_or_else(|| SidecarError::PathOutsideWorkspace {
                    path: target.to_path_buf(),
                })?,
        );
    temp.persist(&final_path).map_err(|err| SidecarError::Io {
        path: final_path,
        source: err.error,
    })?;
    crate::atomic::sync_directory(&real_parent);
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn sha1_matches_rfc_3174_test_vectors() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sha1_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        let million_a = vec![b'a'; 1_000_000];
        assert_eq!(
            sha1_hex(&million_a),
            "34aa973cd4c4daa4f61eeb2bdbad27316534016f"
        );
    }

    #[test]
    fn fnv1a_64_matches_standard_vectors() {
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
        assert_eq!(fnv1a_64_hex(b"foobar"), "85944171f73967e8");
    }

    #[test]
    fn shard_key_is_bounded_00_to_3f() {
        for sample in [
            "a.md",
            "notes/hello.md",
            "中文/笔记 🙂.md",
            "deep/path/doc.md",
        ] {
            let idx = shard_index(sample);
            assert!(idx < 64);
            let name = shard_file_name(sample);
            assert_eq!(name.len(), 7);
            assert!(name.ends_with(".json"));
            assert_eq!(name, format!("{idx:02x}.json"));
        }
    }

    #[test]
    fn hlc_clock_and_lww_merge_are_monotonic_and_commutative() {
        let mut clk_a = HlcClock::new("dev-a");
        let s1 = clk_a.tick(1000);
        let s2 = clk_a.tick(1000);
        let s3 = clk_a.tick(995); // clock went backwards
        assert!(s1 < s2);
        assert!(s2 < s3);
        assert_eq!(s3.hlc_ms, 1000);
        assert_eq!(s3.counter, 2);

        let mut clk_b = HlcClock::new("dev-b");
        clk_b.observe(&s3, 990);
        let s4 = clk_b.tick(990);
        assert!(s4 > s3);

        let live = LwwEntry::live("hello", s2.clone());
        let dead: LwwEntry<&str> = LwwEntry::tombstone(s3.clone());
        assert_eq!(live.clone().merge(dead.clone()), dead);
        assert_eq!(dead.clone().merge(live), dead);

        // Equal-stamp tie-break prefers tombstone deterministically in both orders.
        let eq_live = LwwEntry::live("x", s2.clone());
        let eq_dead: LwwEntry<&str> = LwwEntry::tombstone(s2);
        assert!(eq_live.clone().merge(eq_dead.clone()).is_deleted());
        assert!(eq_dead.merge(eq_live).is_deleted());
    }
}
