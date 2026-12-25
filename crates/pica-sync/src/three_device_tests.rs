//! Multi-seed 3-device (A/B/C) out-of-order conflict, mid-flight GC, weak-network
//! fault, and strong convergence simulation walker for `pica-sync`.
//!
//! Enforces unforgiving distributed-systems oracles:
//! 1. Strong byte-for-byte convergence across all 3 devices after convergence rounds.
//! 2. Cold 4th-device restore from latest snapshot succeeds with zero missing blobs
//!    (catches stale `known_remote_blobs` poisoning after peer GC!).
//! 3. Zero silent data loss under `ConflictPolicy::KeepBoth` across same-second
//!    multi-device concurrent edits (catches conflict-copy filename overwrites!).
//! 4. Bit-for-bit sibling isolation for untouched `pinned.md`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use secrecy::SecretString;

use crate::{
    BackendConfig, ConflictPolicy, LocalDirBackend, MemorySyncCredentials, SecretSlot, SyncBackend,
    SyncCredentialStore as _, SyncEngine, SyncError, SyncRepoConfig, SyncResult,
};

const PINNED_BYTES: &[u8] = b"# Pinned\nUntouched across A/B/C.\n";
const REUSABLE_CONTENTS: [&str; 4] = [
    "# Shared alpha 中文 🙂\n",
    "# Shared beta 🚀\n",
    "# Shared gamma 段落\n",
    "# Shared delta\n",
];

struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self((seed) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn gen_range(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
}

struct ToggleFaultBackend {
    inner: LocalDirBackend,
    fault: AtomicBool,
}

impl ToggleFaultBackend {
    fn new(inner: LocalDirBackend) -> Self {
        Self {
            inner,
            fault: AtomicBool::new(false),
        }
    }

    fn set_fault(&self, on: bool) {
        self.fault.store(on, Ordering::SeqCst);
    }
}

impl SyncBackend for ToggleFaultBackend {
    fn test_connection(&self) -> SyncResult<()> {
        if self.fault.load(Ordering::SeqCst) {
            return Err(SyncError::Backend("injected fault".into()));
        }
        self.inner.test_connection()
    }

    fn head_object(&self, key: &str) -> SyncResult<bool> {
        self.inner.head_object(key)
    }

    fn put_object(&self, key: &str, bytes: &[u8]) -> SyncResult<()> {
        if self.fault.load(Ordering::SeqCst) {
            return Err(SyncError::Backend(format!("injected put drop on {key}")));
        }
        self.inner.put_object(key, bytes)
    }

    fn get_object(&self, key: &str) -> SyncResult<Option<Vec<u8>>> {
        if self.fault.load(Ordering::SeqCst) {
            return Err(SyncError::Backend(format!("injected get drop on {key}")));
        }
        self.inner.get_object(key)
    }

    fn list_prefix(&self, prefix: &str) -> SyncResult<Vec<String>> {
        self.inner.list_prefix(prefix)
    }

    fn delete_object(&self, key: &str) -> SyncResult<()> {
        if self.fault.load(Ordering::SeqCst) {
            return Err(SyncError::Backend("injected delete drop".into()));
        }
        self.inner.delete_object(key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChaosOp {
    EditSharedReusable { dev: usize, content_idx: usize },
    EditSharedUnique { dev: usize, tag: u32 },
    EditNested { dev: usize, tag: u32 },
    DeleteNested { dev: usize },
    Sync { dev: usize },
    Backup { dev: usize },
    Gc { dev: usize },
    FaultSync { dev: usize },
    ConvergeAllAndVerify,
}

fn snapshot_workspace(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut map = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".pica-sync.toml" || name == ".pica-cache" {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                map.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    map
}

struct ThreeDeviceEnv {
    _tmp: tempfile::TempDir,
    devs: [PathBuf; 3],
    cold_restore_dir: PathBuf,
    cfg: SyncRepoConfig,
    creds: MemorySyncCredentials,
    backends: [ToggleFaultBackend; 3],
    cold_backend: LocalDirBackend,
    cache_dirs: Vec<PathBuf>,
    concurrent_shared_versions: BTreeMap<usize, String>,
    converged_shared_baseline: String,
}

impl ThreeDeviceEnv {
    fn new(repo_id: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let repo_dir = tmp.path().join("repo");
        let devs = [
            tmp.path().join("dev-a"),
            tmp.path().join("dev-b"),
            tmp.path().join("dev-c"),
        ];
        let cold_restore_dir = tmp.path().join("dev-cold-restore");
        for d in &devs {
            fs::create_dir_all(d.join("notes")).unwrap();
            fs::write(d.join("pinned.md"), PINNED_BYTES).unwrap();
        }
        fs::create_dir_all(&cold_restore_dir).unwrap();
        fs::write(devs[0].join("shared.md"), REUSABLE_CONTENTS[0]).unwrap();
        fs::write(devs[0].join("notes/sub.md"), "# Nested init\n").unwrap();

        let cfg = SyncRepoConfig::new(
            repo_id.to_owned(),
            BackendConfig::LocalDir {
                path: repo_dir.clone(),
            },
            true,
        );
        let creds = MemorySyncCredentials::default();
        creds
            .set(
                repo_id,
                SecretSlot::E2eePassphrase,
                &SecretString::from("three-dev-secret"),
            )
            .unwrap();
        let backends = [
            ToggleFaultBackend::new(LocalDirBackend::new(repo_dir.clone()).unwrap()),
            ToggleFaultBackend::new(LocalDirBackend::new(repo_dir.clone()).unwrap()),
            ToggleFaultBackend::new(LocalDirBackend::new(repo_dir.clone()).unwrap()),
        ];
        let cold_backend = LocalDirBackend::new(repo_dir).unwrap();

        let mut env = Self {
            _tmp: tmp,
            devs,
            cold_restore_dir,
            cfg,
            creds,
            backends,
            cold_backend,
            cache_dirs: Vec::new(),
            concurrent_shared_versions: BTreeMap::new(),
            converged_shared_baseline: REUSABLE_CONTENTS[0].to_owned(),
        };
        for dev in 0..3 {
            env.engine(dev)
                .sync(ConflictPolicy::KeepBoth, "bootstrap", |_| {})
                .unwrap();
        }
        env
    }

    fn engine(&mut self, dev: usize) -> SyncEngine<'_> {
        let secrets = self.creds.load_all(&self.cfg.repo_id).unwrap();
        let eng =
            SyncEngine::open(&self.devs[dev], &self.cfg, &self.backends[dev], &secrets).unwrap();
        let dir = eng.state_cache_dir();
        if !self.cache_dirs.contains(&dir) {
            self.cache_dirs.push(dir);
        }
        eng
    }

    fn apply(&mut self, op: ChaosOp) -> Result<(), String> {
        match op {
            ChaosOp::EditSharedReusable { dev, content_idx } => {
                let text = REUSABLE_CONTENTS[content_idx % REUSABLE_CONTENTS.len()].to_owned();
                fs::write(self.devs[dev].join("shared.md"), &text).unwrap();
                self.concurrent_shared_versions.insert(dev, text);
            }
            ChaosOp::EditSharedUnique { dev, tag } => {
                let text = format!("# Shared dev{dev}-v{tag} 中文🙂\n");
                fs::write(self.devs[dev].join("shared.md"), &text).unwrap();
                self.concurrent_shared_versions.insert(dev, text);
            }
            ChaosOp::EditNested { dev, tag } => {
                fs::create_dir_all(self.devs[dev].join("notes")).unwrap();
                fs::write(
                    self.devs[dev].join("notes/sub.md"),
                    format!("# Nested dev{dev}-v{tag}\n"),
                )
                .unwrap();
            }
            ChaosOp::DeleteNested { dev } => {
                let _ = fs::remove_file(self.devs[dev].join("notes/sub.md"));
            }
            ChaosOp::Sync { dev } => {
                self.backends[dev].set_fault(false);
                self.engine(dev)
                    .sync(ConflictPolicy::KeepBoth, "chaos-sync", |_| {})
                    .map_err(|e| format!("dev {dev} sync failed: {e}"))?;
            }
            ChaosOp::Backup { dev } => {
                self.backends[dev].set_fault(false);
                self.engine(dev)
                    .backup("chaos-backup", |_| {})
                    .map_err(|e| format!("dev {dev} backup failed: {e}"))?;
            }
            ChaosOp::Gc { dev } => {
                self.backends[dev].set_fault(false);
                self.engine(dev)
                    .garbage_collect(1)
                    .map_err(|e| format!("dev {dev} gc failed: {e}"))?;
            }
            ChaosOp::FaultSync { dev } => {
                let secrets = self.creds.load_all(&self.cfg.repo_id).unwrap();
                let eng =
                    SyncEngine::open(&self.devs[dev], &self.cfg, &self.backends[dev], &secrets)
                        .unwrap();
                self.backends[dev].set_fault(true);
                let _ = eng.sync(ConflictPolicy::KeepBoth, "fault-sync", |_| {});
                self.backends[dev].set_fault(false);
            }
            ChaosOp::ConvergeAllAndVerify => {
                self.converge_and_verify()?;
            }
        }
        for (dev, dev_dir) in self.devs.iter().enumerate() {
            if fs::read(dev_dir.join("pinned.md")).unwrap() != PINNED_BYTES {
                return Err(format!("pinned.md mutated on dev {dev} after {op:?}"));
            }
        }
        Ok(())
    }

    fn converge_and_verify(&mut self) -> Result<(), String> {
        for backend in &self.backends {
            backend.set_fault(false);
        }
        for round in 0..2 {
            for dev in 0..3 {
                self.engine(dev)
                    .sync(
                        ConflictPolicy::KeepBoth,
                        &format!("converge-r{round}-d{dev}"),
                        |_| {},
                    )
                    .map_err(|e| {
                        format!("convergence sync failed (round {round}, dev {dev}): {e}")
                    })?;
            }
        }

        // Oracle 1: Strict byte-for-byte convergence across A, B, and C.
        let snap_a = snapshot_workspace(&self.devs[0]);
        let snap_b = snapshot_workspace(&self.devs[1]);
        let snap_c = snapshot_workspace(&self.devs[2]);
        if snap_a != snap_b || snap_b != snap_c {
            return Err(format!(
                "3-device convergence FAILED!\nA keys: {:?}\nB keys: {:?}\nC keys: {:?}",
                snap_a.keys().collect::<Vec<_>>(),
                snap_b.keys().collect::<Vec<_>>(),
                snap_c.keys().collect::<Vec<_>>(),
            ));
        }

        // Oracle 2b: After full 3-device convergence, `plan_backup` MUST report
        // `unchanged == true`, `!would_create_snapshot`, and `blobs_to_upload == 0`.
        let plan = self
            .engine(0)
            .plan_backup()
            .map_err(|e| format!("plan_backup after convergence failed: {e}"))?;
        if !plan.unchanged || plan.would_create_snapshot || plan.blobs_to_upload != 0 {
            return Err(format!(
                "plan_backup diverged after full convergence: {plan:?}"
            ));
        }

        // Oracle 2: Cold 4th-device restore from latest snapshot MUST succeed with zero missing blobs!
        let snaps = self
            .engine(0)
            .list_snapshots()
            .map_err(|e| format!("list_snapshots failed: {e}"))?;
        let latest_id = snaps
            .first()
            .ok_or_else(|| "no snapshot after convergence".to_owned())?
            .id
            .clone();
        let _ = fs::remove_dir_all(&self.cold_restore_dir);
        fs::create_dir_all(&self.cold_restore_dir).unwrap();
        let secrets = self.creds.load_all(&self.cfg.repo_id).unwrap();
        // Oracle 2b: Read-only dry-run planners (`plan_backup`, `plan_restore`, `plan_gc`)
        // must agree with converged state without mutating disk or remote blobs.
        let ro_dev0 =
            SyncEngine::open_readonly(&self.devs[0], &self.cfg, &self.cold_backend, &secrets)
                .map_err(|e| format!("open_readonly dev0 failed: {e}"))?;
        let bp = ro_dev0
            .plan_backup()
            .map_err(|e| format!("plan_backup after convergence failed: {e}"))?;
        if !bp.unchanged || bp.would_create_snapshot || bp.blobs_to_upload != 0 {
            return Err(format!(
                "converged dev0 plan_backup unexpectedly reported changes: {bp:?}"
            ));
        }
        let sp = ro_dev0
            .plan_sync()
            .map_err(|e| format!("plan_sync after convergence failed: {e}"))?;
        if !sp.is_up_to_date() {
            return Err(format!(
                "converged dev0 plan_sync was not up to date: {sp:?}"
            ));
        }
        let _ = ro_dev0
            .plan_garbage_collect(1)
            .map_err(|e| format!("plan_garbage_collect read-only failed: {e}"))?;
        let ro_cold = SyncEngine::open_readonly(
            &self.cold_restore_dir,
            &self.cfg,
            &self.cold_backend,
            &secrets,
        )
        .map_err(|e| format!("open_readonly cold failed: {e}"))?;
        let rp = ro_cold
            .plan_restore(&latest_id, None)
            .map_err(|e| format!("plan_restore failed: {e}"))?;
        if rp.total_files != snap_a.len() {
            return Err(format!(
                "plan_restore file count {} != converged {}",
                rp.total_files,
                snap_a.len()
            ));
        }
        if !snapshot_workspace(&self.cold_restore_dir).is_empty() {
            return Err("open_readonly plan_restore mutated cold_restore_dir!".to_owned());
        }

        let cold_eng = SyncEngine::open(
            &self.cold_restore_dir,
            &self.cfg,
            &self.cold_backend,
            &secrets,
        )
        .unwrap();
        let cold_cache = cold_eng.state_cache_dir();
        if !self.cache_dirs.contains(&cold_cache) {
            self.cache_dirs.push(cold_cache);
        }
        cold_eng.restore(&latest_id, None, |_| {}).map_err(|e| {
            format!(
                "cold 4th-device restore of latest snapshot {latest_id} failed (missing blob / stale cache!): {e}"
            )
        })?;
        let snap_cold = snapshot_workspace(&self.cold_restore_dir);
        if snap_cold != snap_a {
            return Err(format!(
                "cold restore diverged from converged devices!\nconverged: {:?}\ncold: {:?}",
                snap_a.keys().collect::<Vec<_>>(),
                snap_cold.keys().collect::<Vec<_>>(),
            ));
        }

        // Oracle 3: Zero silent data loss under KeepBoth.
        let surviving_shared_blobs: BTreeSet<String> = snap_a
            .iter()
            .filter(|(k, _)| *k == "shared.md" || k.starts_with("shared.sync-conflict-"))
            .map(|(_, v)| String::from_utf8_lossy(v).into_owned())
            .collect();
        for (dev, written) in &self.concurrent_shared_versions {
            if written != &self.converged_shared_baseline
                && !surviving_shared_blobs.contains(written)
            {
                return Err(
                    format!(
                        "SILENT DATA LOSS under KeepBoth! dev {dev}'s version {:?} vanished! surviving: {:?}",
                        written,
                        snap_a
                            .iter()
                            .filter(|(k, _)| *k == "shared.md"
                                || k.starts_with("shared.sync-conflict-"))
                            .map(|(k, v)| (k, String::from_utf8_lossy(v).into_owned()))
                            .collect::<Vec<_>>(),
                    ),
                );
            }
        }
        self.concurrent_shared_versions.clear();
        if let Some(cur) = snap_a.get("shared.md") {
            self.converged_shared_baseline = String::from_utf8_lossy(cur).into_owned();
        }
        Ok(())
    }
}

impl Drop for ThreeDeviceEnv {
    fn drop(&mut self) {
        for dir in &self.cache_dirs {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn replay_trace(repo_id: &str, ops: &[ChaosOp]) -> Result<(), String> {
    let mut env = ThreeDeviceEnv::new(repo_id);
    for (idx, &op) in ops.iter().enumerate() {
        env.apply(op)
            .map_err(|err| format!("step {idx} ({op:?}): {err}"))?;
    }
    env.converge_and_verify()
}

fn shrink_1_minimal(ops: &[ChaosOp], max_probes: usize, seed_tag: &str) -> Vec<ChaosOp> {
    struct Budget<'a> {
        used: usize,
        max: usize,
        seed_tag: &'a str,
    }
    impl Budget<'_> {
        fn exhausted(&self) -> bool {
            self.used >= self.max
        }
        fn fails(&mut self, cand: &[ChaosOp]) -> bool {
            if self.exhausted() {
                return false;
            }
            self.used += 1;
            let id = format!("{}-ddmin-{}", self.seed_tag, self.used);
            replay_trace(&id, cand).is_err()
        }
    }
    let mut b = Budget {
        used: 0,
        max: max_probes,
        seed_tag,
    };
    let mut cur = ops.to_vec();
    if cur.len() <= 1 || !b.fails(&cur) {
        return cur;
    }
    let mut lo = 1usize;
    let mut hi = cur.len();
    while lo < hi && !b.exhausted() {
        let mid = lo + (hi - lo) / 2;
        if b.fails(&cur[..mid]) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    cur.truncate(hi);
    let mut changed = true;
    while changed && cur.len() > 1 && !b.exhausted() {
        changed = false;
        let mut i = cur.len();
        while i > 0 && !b.exhausted() {
            i -= 1;
            let mut cand = Vec::with_capacity(cur.len() - 1);
            cand.extend_from_slice(&cur[..i]);
            cand.extend_from_slice(&cur[i + 1..]);
            if b.fails(&cand) {
                cur = cand;
                changed = true;
                break;
            }
        }
    }
    cur
}

#[test]
fn multi_seed_three_device_chaos_gc_and_strong_convergence_walker() {
    for seed in [
        0x3D3C_0001u64,
        0x3D3C_0002u64,
        0x3D3C_0003u64,
        0x3D3C_0004u64,
    ] {
        let mut rng = SplitMix64::new(seed);
        let mut ops = Vec::with_capacity(64);
        let mut unique_tag = 0u32;
        for step in 0..64 {
            let op = if step > 0 && step % 16 == 0 {
                ChaosOp::ConvergeAllAndVerify
            } else {
                let dev = rng.gen_range(3);
                match rng.gen_range(10) {
                    0..=2 => ChaosOp::EditSharedReusable {
                        dev,
                        content_idx: rng.gen_range(REUSABLE_CONTENTS.len()),
                    },
                    3..=4 => {
                        unique_tag += 1;
                        ChaosOp::EditSharedUnique {
                            dev,
                            tag: unique_tag,
                        }
                    }
                    5 => {
                        unique_tag += 1;
                        ChaosOp::EditNested {
                            dev,
                            tag: unique_tag,
                        }
                    }
                    6 => ChaosOp::DeleteNested { dev },
                    7 => ChaosOp::Sync { dev },
                    8 => ChaosOp::Gc { dev },
                    _ => {
                        if rng.gen_range(2) == 0 {
                            ChaosOp::FaultSync { dev }
                        } else {
                            ChaosOp::Backup { dev }
                        }
                    }
                }
            };
            ops.push(op);
        }

        let repo_id = format!("three-dev-{seed:x}");
        if let Err(err) = replay_trace(&repo_id, &ops) {
            let minimal = shrink_1_minimal(&ops, 120, &format!("min-{seed:x}"));
            let min_err = replay_trace(&format!("repro-{seed:x}"), &minimal)
                .err()
                .unwrap_or_else(|| err.clone());
            panic!(
                "3-device convergence walker CAUGHT BUG (seed={seed:#x})!\n\
                 full error: {err}\n\
                 1-minimal repro ({} ops): {minimal:?}\n\
                 minimal error: {min_err}",
                minimal.len()
            );
        }
    }
}

#[test]
fn regression_ddmin_repros_same_second_conflict_and_peer_gc_stale_cache() {
    // 1-minimal repro #1 caught by 3-device walker: same-second 3-way KeepBoth conflict copy collision.
    replay_trace(
        "repro-same-sec-conflict",
        &[
            ChaosOp::EditSharedUnique { dev: 0, tag: 1 },
            ChaosOp::EditSharedReusable {
                dev: 1,
                content_idx: 1,
            },
            ChaosOp::EditSharedReusable {
                dev: 2,
                content_idx: 2,
            },
        ],
    )
    .expect("same-second 3-device KeepBoth conflicts must never overwrite each other");

    // 1-minimal repro #2 caught by 3-device walker: revert after peer GC must re-upload pruned blob.
    replay_trace(
        "repro-peer-gc-stale-cache",
        &[
            ChaosOp::EditSharedReusable {
                dev: 1,
                content_idx: 3,
            },
            ChaosOp::Backup { dev: 1 },
            ChaosOp::EditSharedReusable {
                dev: 1,
                content_idx: 2,
            },
            ChaosOp::Sync { dev: 1 },
            ChaosOp::Gc { dev: 0 },
            ChaosOp::EditSharedReusable {
                dev: 1,
                content_idx: 3,
            },
        ],
    )
    .expect("reverting to a peer-GC-pruned blob must re-upload instead of poisoning snapshots");
}

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}
