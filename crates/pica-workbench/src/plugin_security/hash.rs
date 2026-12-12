use std::path::Path;

use super::PluginSecurityError;

/// Computes the lowercase hex FIPS 180-4 SHA-256 digest of `data` in 100% pure
/// safe Rust (`#![forbid(unsafe_code)]`).
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = sha256_bytes(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Computes raw 32-byte FIPS 180-4 SHA-256 digest of `data`.
#[must_use]
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0_u32; 64];
        for (idx, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[idx] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0_u8; 32];
    for (idx, word) in h.into_iter().enumerate() {
        let bytes = word.to_be_bytes();
        out[idx * 4..idx * 4 + 4].copy_from_slice(&bytes);
    }
    out
}

/// Computes a deterministic SHA-256 digest over a plugin bundle's relative file
/// paths and contents. Any edit, rename, addition, or deletion changes the hash.
#[must_use]
pub fn hash_plugin_bundle(files: &[(&str, &[u8])]) -> String {
    let mut sorted: Vec<(&str, &[u8])> = files.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(b.0));

    let mut framed = Vec::new();
    framed.extend_from_slice(b"pica-plugin-bundle-v1\0");
    for (rel_path, content) in sorted {
        framed.extend_from_slice(&(rel_path.len() as u64).to_le_bytes());
        framed.extend_from_slice(rel_path.as_bytes());
        framed.push(0);
        framed.extend_from_slice(&(content.len() as u64).to_le_bytes());
        framed.extend_from_slice(content);
    }
    sha256_hex(&framed)
}

/// Walks a plugin directory deterministically, rejects symlinks escaping `root`,
/// and returns its bundle SHA-256 content hash.
///
/// # Errors
///
/// Returns [`PluginSecurityError::Store`] on IO failure or symlink escape.
pub fn hash_plugin_dir(root: &Path) -> Result<String, PluginSecurityError> {
    let canonical_root = std::fs::canonicalize(root).map_err(|err| {
        PluginSecurityError::Store(format!("canonicalize {}: {err}", root.display()))
    })?;
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    collect_bundle_files(&canonical_root, &canonical_root, &mut entries)?;
    let refs: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect();
    Ok(hash_plugin_bundle(&refs))
}

fn collect_bundle_files(
    canonical_root: &Path,
    dir: &Path,
    out: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), PluginSecurityError> {
    let mut paths = Vec::new();
    let read_dir = std::fs::read_dir(dir)
        .map_err(|err| PluginSecurityError::Store(format!("read_dir {}: {err}", dir.display())))?;
    for entry in read_dir {
        let entry = entry.map_err(|err| {
            PluginSecurityError::Store(format!("dir entry in {}: {err}", dir.display()))
        })?;
        paths.push(entry.path());
    }
    paths.sort();

    for path in paths {
        let canonical = std::fs::canonicalize(&path).map_err(|err| {
            PluginSecurityError::Store(format!("canonicalize {}: {err}", path.display()))
        })?;
        if !canonical.starts_with(canonical_root) {
            return Err(PluginSecurityError::Store(format!(
                "plugin bundle file '{}' escapes plugin root",
                path.display()
            )));
        }
        if canonical.is_dir() {
            collect_bundle_files(canonical_root, &canonical, out)?;
        } else if canonical.is_file() {
            let rel = canonical
                .strip_prefix(canonical_root)
                .map_err(|err| PluginSecurityError::Store(err.to_string()))?;
            let rel_posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let bytes = std::fs::read(&canonical).map_err(|err| {
                PluginSecurityError::Store(format!("read {}: {err}", canonical.display()))
            })?;
            out.push((rel_posix, bytes));
        }
    }
    Ok(())
}
