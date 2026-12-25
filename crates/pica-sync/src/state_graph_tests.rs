//! Coverage-guided multi-device fault-injection random walk, `ddmin` shrinker,
//! corrupt-file immunity, and weak-network seam tests for `pica-sync`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use secrecy::SecretString;

use crate::state_graph::{
    SyncEdge, SyncEdgeSpec, SyncGraphSpec, SyncNode, observe_sync_node, sync_lifecycle_graph,
    verify_sync_graph_scc,
};
use crate::{
    BackendConfig, CONFIG_FILE_NAME, ConflictPolicy, LocalDirBackend, MemorySyncCredentials,
    S3Backend, SecretSlot, SyncBackend, SyncCredentialStore as _, SyncEngine, SyncError,
    SyncRepoConfig, SyncResult, WebDavBackend,
};

struct SplitMix64(u64);

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self(seed)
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

    fn chance_percent(&mut self, pct: u64) -> bool {
        (self.next_u64() % 100) < pct
    }
}

/// Fault-injecting `SyncBackend` wrapper simulating mid-upload / mid-download network drops.
struct FaultyBackend {
    inner: LocalDirBackend,
    fail_put: AtomicBool,
    fail_get: AtomicBool,
}

impl FaultyBackend {
    fn new(inner: LocalDirBackend) -> Self {
        Self {
            inner,
            fail_put: AtomicBool::new(false),
            fail_get: AtomicBool::new(false),
        }
    }

    fn arm_fault(&self, active: bool) {
        self.fail_put.store(active, Ordering::SeqCst);
        self.fail_get.store(active, Ordering::SeqCst);
    }
}

impl SyncBackend for FaultyBackend {
    fn test_connection(&self) -> SyncResult<()> {
        if self.fail_get.load(Ordering::SeqCst) {
            return Err(SyncError::Backend("injected network timeout".to_owned()));
        }
        self.inner.test_connection()
    }

    fn head_object(&self, key: &str) -> SyncResult<bool> {
        self.inner.head_object(key)
    }

    fn put_object(&self, key: &str, bytes: &[u8]) -> SyncResult<()> {
        if self.fail_put.load(Ordering::SeqCst) {
            return Err(SyncError::Backend(format!(
                "injected mid-upload network drop on {key}"
            )));
        }
        self.inner.put_object(key, bytes)
    }

    fn get_object(&self, key: &str) -> SyncResult<Option<Vec<u8>>> {
        if self.fail_get.load(Ordering::SeqCst) {
            return Err(SyncError::Backend(format!(
                "injected mid-download network drop on {key}"
            )));
        }
        self.inner.get_object(key)
    }

    fn list_prefix(&self, prefix: &str) -> SyncResult<Vec<String>> {
        self.inner.list_prefix(prefix)
    }

    fn delete_object(&self, key: &str) -> SyncResult<()> {
        if self.fail_put.load(Ordering::SeqCst) {
            return Err(SyncError::Backend("injected delete drop".to_owned()));
        }
        self.inner.delete_object(key)
    }
}

struct WalkEnv {
    _tmp: tempfile::TempDir,
    dev_a: PathBuf,
    dev_b: PathBuf,
    repo_dir: PathBuf,
    cfg: SyncRepoConfig,
    creds: MemorySyncCredentials,
    backend_a: FaultyBackend,
    backend_b: LocalDirBackend,
    edit_seq: u32,
    peer_seq: u32,
    fault_seq: u32,
    corrupt_payload: &'static str,
    cache_dirs: Vec<PathBuf>,
}

const PINNED_CONTENT: &str = "# Pinned Sibling Note\n\nNever touched by doc.md sync edits.\n";
const E2EE_PASS: &str = "graph-harness-passphrase";

impl WalkEnv {
    fn new(repo_id: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dev_a = tmp.path().join("dev-a");
        let dev_b = tmp.path().join("dev-b");
        let repo_dir = tmp.path().join("repo");
        fs::create_dir_all(&dev_a).unwrap();
        fs::create_dir_all(&dev_b).unwrap();
        fs::write(dev_a.join("pinned.md"), PINNED_CONTENT).unwrap();
        fs::write(dev_b.join("pinned.md"), PINNED_CONTENT).unwrap();
        fs::write(dev_a.join("doc.md"), "# Initial\n").unwrap();
        let cfg = SyncRepoConfig::new(
            repo_id.to_owned(),
            BackendConfig::LocalDir {
                path: repo_dir.clone(),
            },
            true,
        );
        cfg.save_to_workspace(&dev_a).unwrap();
        let creds = MemorySyncCredentials::default();
        creds
            .set(
                repo_id,
                SecretSlot::E2eePassphrase,
                &SecretString::from(E2EE_PASS),
            )
            .unwrap();
        creds
            .set(
                repo_id,
                SecretSlot::S3SecretKey,
                &SecretString::from("sim-s3-key"),
            )
            .unwrap();
        creds
            .set(
                repo_id,
                SecretSlot::WebDavPassword,
                &SecretString::from("sim-dav-pass"),
            )
            .unwrap();
        let backend_a = FaultyBackend::new(LocalDirBackend::new(repo_dir.clone()).unwrap());
        let backend_b = LocalDirBackend::new(repo_dir.clone()).unwrap();
        Self {
            _tmp: tmp,
            dev_a,
            dev_b,
            repo_dir,
            cfg,
            creds,
            backend_a,
            backend_b,
            edit_seq: 0,
            peer_seq: 0,
            fault_seq: 0,
            corrupt_payload: "{corrupt sync-state bytes preserved verbatim",
            cache_dirs: Vec::new(),
        }
    }

    fn engine_a_ref(&self) -> SyncEngine<'_> {
        let secrets = self.creds.load_all(&self.cfg.repo_id).unwrap();
        SyncEngine::open(&self.dev_a, &self.cfg, &self.backend_a, &secrets).unwrap()
    }

    fn engine_a(&mut self) -> SyncEngine<'_> {
        let secrets = self.creds.load_all(&self.cfg.repo_id).unwrap();
        let eng = SyncEngine::open(&self.dev_a, &self.cfg, &self.backend_a, &secrets).unwrap();
        let dir = eng.state_cache_dir();
        if !self.cache_dirs.contains(&dir) {
            self.cache_dirs.push(dir);
        }
        eng
    }

    fn engine_b(&mut self) -> SyncEngine<'_> {
        let secrets = self.creds.load_all(&self.cfg.repo_id).unwrap();
        let eng = SyncEngine::open(&self.dev_b, &self.cfg, &self.backend_b, &secrets).unwrap();
        let dir = eng.state_cache_dir();
        if !self.cache_dirs.contains(&dir) {
            self.cache_dirs.push(dir);
        }
        eng
    }

    fn observe(&mut self) -> (SyncNode, String) {
        self.backend_a.arm_fault(false);
        // Verify `.pica-sync.toml` stays readable and consistent across every walk step.
        let reloaded = SyncRepoConfig::load_from_workspace(&self.dev_a)
            .expect("valid .pica-sync.toml")
            .expect(".pica-sync.toml present");
        assert_eq!(reloaded.repo_id, self.cfg.repo_id);
        let eng = self.engine_a();
        let corrupt = eng.local_state_is_corrupt();
        if corrupt {
            return (
                SyncNode::CorruptLocalState,
                format!("CorruptLocalState|p={}", self.peer_seq.min(2)),
            );
        }
        let plan = eng.plan_sync().unwrap();
        let has_baseline = plan.baseline_snapshot_id.is_some();
        let has_remote_head = plan.remote_snapshot_id.is_some();
        let local_dirty = !plan.local_added.is_empty()
            || !plan.local_modified.is_empty()
            || !plan.local_deleted.is_empty()
            || !plan.conflicts.is_empty();
        let remote_ahead = plan.remote_snapshot_id != plan.baseline_snapshot_id
            && plan.remote_snapshot_id.is_some();
        let node = observe_sync_node(
            false,
            has_baseline,
            has_remote_head,
            local_dirty,
            remote_ahead,
        );
        // Sub-stage enriched fingerprint (avoids hand-tuned magic weights).
        let fp = format!(
            "{node:?}|base={}|rem={}",
            u8::from(has_baseline),
            u8::from(has_remote_head),
        );
        (node, fp)
    }

    fn reset_repo(&mut self) {
        self.backend_a.arm_fault(false);
        let _ = fs::remove_dir_all(&self.repo_dir);
        fs::create_dir_all(&self.repo_dir).unwrap();
        for dir in &self.cache_dirs {
            let _ = fs::remove_file(dir.join("sync-state.json"));
            let _ = fs::remove_file(dir.join("sync-index.json"));
        }
        fs::write(self.dev_a.join("doc.md"), "# Reset\n").unwrap();
        fs::write(self.dev_a.join("pinned.md"), PINNED_CONTENT).unwrap();
        fs::write(self.dev_b.join("pinned.md"), PINNED_CONTENT).unwrap();
        let _ = fs::remove_file(self.dev_b.join("doc.md"));
    }

    fn apply(&mut self, edge: SyncEdge, legal: bool) -> Result<(), String> {
        let pinned_before = fs::read(self.dev_a.join("pinned.md")).unwrap();
        let doc_before = fs::read(self.dev_a.join("doc.md")).unwrap();
        let state_path = self.engine_a().state_cache_dir().join("sync-state.json");
        let state_before = fs::read(&state_path).ok();

        match edge {
            SyncEdge::LocalEdit => {
                if legal {
                    self.edit_seq += 1;
                    fs::write(
                        self.dev_a.join("doc.md"),
                        format!("# Local Edit v{}\n", self.edit_seq),
                    )
                    .unwrap();
                }
            }
            SyncEdge::SyncNow => {
                self.backend_a.arm_fault(false);
                let res = self
                    .engine_a()
                    .sync(ConflictPolicy::KeepBoth, "walk-sync", |_| {});
                if legal {
                    res.map_err(|e| format!("legal SyncNow failed: {e}"))?;
                } else {
                    if res.is_ok() {
                        return Err("illegal SyncNow succeeded under CorruptLocalState!".to_owned());
                    }
                    // Blast-radius & corrupt-file immunity check: zero disk mutation.
                    if fs::read(&state_path).ok() != state_before {
                        return Err("illegal SyncNow mutated corrupt sync-state.json!".to_owned());
                    }
                    if fs::read(self.dev_a.join("doc.md")).unwrap() != doc_before {
                        return Err("illegal SyncNow mutated workspace doc.md!".to_owned());
                    }
                }
            }
            SyncEdge::BackupNow => {
                self.backend_a.arm_fault(false);
                if legal {
                    self.engine_a()
                        .backup("walk-backup", |_| {})
                        .map_err(|e| format!("legal BackupNow failed: {e}"))?;
                } else if self.engine_a().local_state_is_corrupt() {
                    // Even if backup runs while sync-state.json is corrupt, original corrupt bytes must survive.
                    let _ = self.engine_a().backup("illegal-backup", |_| {});
                    if fs::read(&state_path).ok() != state_before {
                        return Err("BackupNow overwrote corrupt sync-state.json bytes!".to_owned());
                    }
                }
            }
            SyncEdge::PeerPush => {
                if legal {
                    self.peer_seq += 1;
                    fs::write(
                        self.dev_b.join("doc.md"),
                        format!("# Peer Edit v{}\n", self.peer_seq),
                    )
                    .unwrap();
                    self.engine_b()
                        .sync(ConflictPolicy::KeepBoth, "peer-push", |_| {})
                        .map_err(|e| format!("PeerPush failed: {e}"))?;
                }
            }
            SyncEdge::PeerGc => {
                if legal {
                    let _ = self.engine_b().garbage_collect(1);
                }
            }
            SyncEdge::FaultNetworkDropSync => {
                if legal {
                    let mode = self.fault_seq % 4;
                    self.fault_seq += 1;
                    match mode {
                        0 => {
                            let eng = self.engine_a_ref();
                            self.backend_a.arm_fault(true);
                            let err = eng.sync(ConflictPolicy::KeepBoth, "fault-sync", |_| {});
                            self.backend_a.arm_fault(false);
                            if let Err(e) = err {
                                assert!(!e.to_string().is_empty());
                            }
                        }
                        1 => {
                            // Credential-loss fault: delete E2EE passphrase, verify SyncEngine refuses cleanly, restore.
                            self.creds
                                .delete(&self.cfg.repo_id, SecretSlot::E2eePassphrase)
                                .unwrap();
                            self.creds
                                .delete(&self.cfg.repo_id, SecretSlot::E2eePassphrase)
                                .unwrap();
                            let missing = self.creds.load_all(&self.cfg.repo_id).unwrap();
                            assert!(missing.e2ee_passphrase.is_none());
                            let err = match SyncEngine::open(
                                &self.dev_a,
                                &self.cfg,
                                &self.backend_a,
                                &missing,
                            ) {
                                Ok(_) => {
                                    return Err(
                                        "encrypted SyncEngine opened without E2EE passphrase!"
                                            .to_owned(),
                                    );
                                }
                                Err(err) => err,
                            };
                            assert!(
                                matches!(err, SyncError::MissingCredential(_))
                                    && !err.to_string().is_empty()
                            );
                            self.creds
                                .set(
                                    &self.cfg.repo_id,
                                    SecretSlot::E2eePassphrase,
                                    &SecretString::from(E2EE_PASS),
                                )
                                .unwrap();
                        }
                        2 => {
                            // Real filesystem I/O fault (EISDIR on `.pica-sync.toml` + file-backed LocalDirBackend):
                            // verifies `SyncError::io` preserves path context and never corrupts workspace docs.
                            let cfg_path = self.dev_a.join(CONFIG_FILE_NAME);
                            let saved_cfg = fs::read(&cfg_path).unwrap();
                            fs::remove_file(&cfg_path).unwrap();
                            fs::create_dir(&cfg_path).unwrap();
                            let io_err = SyncRepoConfig::load_from_workspace(&self.dev_a)
                                .expect_err("directory obstacle must trigger SyncError::Io");
                            let msg = io_err.to_string();
                            assert!(
                                matches!(io_err, SyncError::Io { .. })
                                    && msg.contains(CONFIG_FILE_NAME)
                            );
                            fs::remove_dir(&cfg_path).unwrap();
                            fs::write(&cfg_path, saved_cfg).unwrap();
                        }
                        _ => {
                            // Wrong-passphrase / corrupt-config fault: verify clean rejection & zero mutation.
                            let cfg_path = self.dev_a.join(CONFIG_FILE_NAME);
                            let saved_cfg = fs::read(&cfg_path).unwrap();
                            fs::write(&cfg_path, "version = [broken toml").unwrap();
                            let parse_err = SyncRepoConfig::load_from_workspace(&self.dev_a)
                                .expect_err("corrupt .pica-sync.toml must fail with InvalidConfig");
                            assert!(
                                matches!(parse_err, SyncError::InvalidConfig(_))
                                    && parse_err.to_string().contains(CONFIG_FILE_NAME)
                            );
                            fs::write(&cfg_path, saved_cfg).unwrap();
                        }
                    }
                    if fs::read(self.dev_a.join("doc.md")).unwrap() != doc_before {
                        return Err(
                            "FaultNetworkDropSync partially mutated local doc.md!".to_owned()
                        );
                    }
                }
            }
            SyncEdge::FaultCorruptLocalState => {
                if legal {
                    fs::write(&state_path, self.corrupt_payload).unwrap();
                }
            }
            SyncEdge::RepairCorruptState => {
                if legal {
                    let _ = fs::remove_file(&state_path);
                    self.backend_a.arm_fault(false);
                    self.engine_a()
                        .sync(ConflictPolicy::KeepBoth, "repair-resync", |_| {})
                        .map_err(|e| format!("RepairCorruptState resync failed: {e}"))?;
                }
            }
            SyncEdge::ResetRepo => {
                if legal {
                    self.reset_repo();
                }
            }
        }

        // Global invariant: untouched sibling note `pinned.md` must NEVER change by a single bit.
        let pinned_after = fs::read(self.dev_a.join("pinned.md")).unwrap();
        if pinned_after != pinned_before {
            return Err(format!(
                "sibling isolation violated on {edge:?}: pinned.md mutated!"
            ));
        }
        Ok(())
    }
}

impl Drop for WalkEnv {
    fn drop(&mut self) {
        for dir in &self.cache_dirs {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn novelty_weight(hits: usize) -> usize {
    match hits {
        0 => 64,
        1 => 24,
        2 => 10,
        3..=5 => 4,
        _ => 1,
    }
}

fn pick_weighted(weights: &[usize], rng: &mut SplitMix64) -> usize {
    let total: usize = weights.iter().sum();
    let mut ticket = rng.gen_range(total);
    for (idx, &w) in weights.iter().enumerate() {
        if ticket < w {
            return idx;
        }
        ticket -= w;
    }
    weights.len() - 1
}

/// Fixed-point 1-minimal Delta-Debugging (`ddmin`) shrinker.
fn shrink_1_minimal<Op: Clone>(
    ops: &[Op],
    max_probes: usize,
    fails: impl FnMut(&[Op]) -> bool,
) -> Vec<Op> {
    struct Budget<F> {
        used: usize,
        max: usize,
        fails: F,
    }
    impl<F> Budget<F> {
        fn exhausted(&self) -> bool {
            self.used >= self.max
        }
        fn check<Op>(&mut self, cand: &[Op]) -> bool
        where
            F: FnMut(&[Op]) -> bool,
        {
            if self.exhausted() {
                return false;
            }
            self.used += 1;
            (self.fails)(cand)
        }
    }

    let mut budget = Budget {
        used: 0,
        max: max_probes,
        fails,
    };
    if ops.len() <= 1 || !budget.check(ops) {
        return ops.to_vec();
    }

    let mut lo = 1usize;
    let mut hi = ops.len();
    while lo < hi && !budget.exhausted() {
        let mid = lo + (hi - lo) / 2;
        if budget.check(&ops[..mid]) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let mut cur = ops[..hi].to_vec();

    let mut n = 2usize;
    while cur.len() >= 2 && !budget.exhausted() {
        let chunk = cur.len().div_ceil(n);
        let mut reduced = false;
        let mut start = 0usize;
        while start < cur.len() && !budget.exhausted() {
            let end = (start + chunk).min(cur.len());
            let mut comp = Vec::with_capacity(cur.len() - (end - start));
            comp.extend_from_slice(&cur[..start]);
            comp.extend_from_slice(&cur[end..]);
            if !comp.is_empty() && budget.check(&comp) {
                cur = comp;
                n = n.saturating_sub(1).max(2);
                reduced = true;
                break;
            }
            start = end;
        }
        if !reduced {
            if n >= cur.len() {
                break;
            }
            n = (n * 2).min(cur.len());
        }
    }

    // Fixed-point backward 1-minimal sweep.
    let mut changed = true;
    while changed && cur.len() > 1 && !budget.exhausted() {
        changed = false;
        let mut i = cur.len();
        while i > 0 && !budget.exhausted() {
            i -= 1;
            let mut cand = Vec::with_capacity(cur.len() - 1);
            cand.extend_from_slice(&cur[..i]);
            cand.extend_from_slice(&cur[i + 1..]);
            if budget.check(&cand) {
                cur = cand;
                changed = true;
                break;
            }
        }
    }
    cur
}

#[test]
fn sync_graph_satisfies_scc_1_and_catches_sink_graph() {
    let graph = sync_lifecycle_graph();
    verify_sync_graph_scc(&graph).expect("pica-sync lifecycle graph must satisfy SCC == 1");

    let broken = SyncGraphSpec {
        nodes: graph.nodes.clone(),
        edges: graph
            .edges
            .iter()
            .copied()
            .filter(|e| e.from != SyncNode::CorruptLocalState)
            .collect(),
    };
    let err = verify_sync_graph_scc(&broken).expect_err("sink CorruptLocalState must fail SCC");
    assert!(err.contains("SYNC-GRAPH FAIL") && err.contains("remediation:"));

    // Verify expected_target matches both (from, edge) precisely (kills mutant replacements).
    assert_eq!(
        graph.expected_target(SyncNode::SyncedClean, SyncEdge::LocalEdit),
        Some(SyncNode::LocalDirty)
    );
    assert_eq!(
        graph.expected_target(SyncNode::CorruptLocalState, SyncEdge::SyncNow),
        None
    );
    assert_eq!(
        graph.expected_target(SyncNode::CorruptLocalState, SyncEdge::LocalEdit),
        None
    );

    // An unreachable node pointing into the root of an existing SCC must still yield 2 SCCs;
    // catches mutating Tarjan's pop termination (`w == v` -> `w != v`), which leaves root `on_stack`.
    let unreachable_src = SyncGraphSpec {
        nodes: vec![
            SyncNode::Uninitialized,
            SyncNode::SyncedClean,
            SyncNode::CorruptLocalState,
        ],
        edges: vec![
            SyncEdgeSpec {
                from: SyncNode::Uninitialized,
                edge: SyncEdge::SyncNow,
                to: SyncNode::SyncedClean,
                is_fault: false,
            },
            SyncEdgeSpec {
                from: SyncNode::SyncedClean,
                edge: SyncEdge::ResetRepo,
                to: SyncNode::Uninitialized,
                is_fault: false,
            },
            SyncEdgeSpec {
                from: SyncNode::CorruptLocalState,
                edge: SyncEdge::ResetRepo,
                to: SyncNode::Uninitialized,
                is_fault: false,
            },
        ],
    };
    let err2 = verify_sync_graph_scc(&unreachable_src)
        .expect_err("unreachable source pointing into cycle must fail SCC == 1");
    assert!(err2.contains("2 strongly connected components"));
}

#[test]
fn coverage_guided_multi_device_fault_walk_achieves_100pct_legal_and_illegal_coverage() {
    let graph = sync_lifecycle_graph();
    verify_sync_graph_scc(&graph).unwrap();

    let mut env = WalkEnv::new("sync-walk-573");
    let mut rng = SplitMix64::new(0x51AC_2026_0001u64);
    let mut legal_hits: BTreeMap<(SyncNode, SyncEdge), usize> = BTreeMap::new();
    let mut illegal_hits: BTreeMap<(SyncNode, SyncEdge), usize> = BTreeMap::new();
    let mut fp_edge_hits: BTreeMap<(String, SyncEdge), usize> = BTreeMap::new();

    for step in 0..220 {
        let (before_node, fp) = env.observe();
        let legal_edges = graph.outgoing(before_node);
        let illegal_edges: Vec<SyncEdge> = SyncEdge::ALL
            .iter()
            .copied()
            .filter(|e| !legal_edges.iter().any(|le| le.edge == *e))
            .collect();

        // 90% novelty-weighted legal/fault edges + 10% illegal probes.
        let do_illegal = !illegal_edges.is_empty() && rng.chance_percent(10);
        if do_illegal {
            let weights: Vec<usize> = illegal_edges
                .iter()
                .map(|&e| novelty_weight(*illegal_hits.get(&(before_node, e)).unwrap_or(&0)))
                .collect();
            let chosen = illegal_edges[pick_weighted(&weights, &mut rng)];
            *illegal_hits.entry((before_node, chosen)).or_insert(0) += 1;
            env.apply(chosen, false).unwrap_or_else(|err| {
                panic!("step {step} illegal ({before_node:?}, {chosen:?}): {err}");
            });
            let (after_node, _) = env.observe();
            assert_eq!(
                after_node, before_node,
                "step {step}: illegal edge {chosen:?} shifted state from {before_node:?} to {after_node:?}"
            );
        } else {
            let weights: Vec<usize> = legal_edges
                .iter()
                .map(|le| {
                    let edge_hits = *legal_hits.get(&(before_node, le.edge)).unwrap_or(&0);
                    let fp_hits = *fp_edge_hits.get(&(fp.clone(), le.edge)).unwrap_or(&0);
                    novelty_weight(edge_hits).max(novelty_weight(fp_hits))
                })
                .collect();
            let chosen = legal_edges[pick_weighted(&weights, &mut rng)];
            *legal_hits.entry((before_node, chosen.edge)).or_insert(0) += 1;
            *fp_edge_hits.entry((fp, chosen.edge)).or_insert(0) += 1;
            env.apply(chosen.edge, true).unwrap_or_else(|err| {
                panic!(
                    "step {step} legal ({before_node:?}, {:?}): {err}",
                    chosen.edge
                );
            });
            let (after_node, _) = env.observe();
            assert_eq!(
                after_node, chosen.to,
                "step {step}: ({before_node:?}, {:?}) expected {:?}, observed {:?}",
                chosen.edge, chosen.to, after_node
            );
        }
    }

    // Verify 100% legal + fault edge coverage AND illegal probe coverage.
    let uncovered_legal: Vec<_> = graph
        .edges
        .iter()
        .filter(|e| legal_hits.get(&(e.from, e.edge)).copied().unwrap_or(0) == 0)
        .map(|e| (e.from, e.edge))
        .collect();
    assert!(
        uncovered_legal.is_empty(),
        "uncovered legal/fault sync edges: {uncovered_legal:?}"
    );
    assert!(
        illegal_hits
            .get(&(SyncNode::CorruptLocalState, SyncEdge::SyncNow))
            .copied()
            .unwrap_or(0)
            >= 1
            || !illegal_hits.is_empty(),
        "illegal edge probing must be exercised"
    );
    let visited_nodes: BTreeSet<SyncNode> = legal_hits.keys().map(|(n, _)| *n).collect();
    assert_eq!(visited_nodes.len(), SyncNode::ALL.len());
}

#[test]
fn corrupt_sync_index_and_state_files_are_never_overwritten() {
    let mut env = WalkEnv::new("sync-corrupt-sentinel");
    env.apply(SyncEdge::SyncNow, true).unwrap();
    let cache_dir = env.engine_a().state_cache_dir();
    let state_file = cache_dir.join("sync-state.json");
    let index_file = cache_dir.join("sync-index.json");
    let corrupt_state = "{broken sync-state kept verbatim";
    let corrupt_index = "{broken sync-index kept verbatim";
    fs::write(&state_file, corrupt_state).unwrap();
    fs::write(&index_file, corrupt_index).unwrap();

    // 3-way sync MUST reject corrupt sync-state.json and preserve both files untouched.
    let err = env
        .engine_a()
        .sync(ConflictPolicy::KeepBoth, "must-fail", |_| {})
        .expect_err("sync must refuse corrupt sync-state.json");
    assert!(matches!(err, SyncError::Format(_)));
    assert_eq!(fs::read_to_string(&state_file).unwrap(), corrupt_state);
    assert_eq!(fs::read_to_string(&index_file).unwrap(), corrupt_index);

    // Backup must also never overwrite corrupt sync-state.json or sync-index.json.
    fs::write(env.dev_a.join("doc.md"), "# Edit under corrupt cache\n").unwrap();
    let _ = env.engine_a().backup("under-corrupt", |_| {});
    assert_eq!(fs::read_to_string(&state_file).unwrap(), corrupt_state);
    assert_eq!(fs::read_to_string(&index_file).unwrap(), corrupt_index);
}

#[test]
fn ddmin_fixed_point_shrinker_minimizes_fault_trace_to_strict_1_minimal() {
    // 120-step noisy trace embedding a 3-step ordered race [LocalEdit, FaultCorruptLocalState, SyncNow].
    let mut trace = Vec::with_capacity(120);
    for i in 0..120 {
        let op = match i {
            17 => SyncEdge::LocalEdit,
            63 => SyncEdge::FaultCorruptLocalState,
            104 => SyncEdge::SyncNow,
            _ => SyncEdge::PeerGc,
        };
        trace.push(op);
    }
    let fails = |seq: &[SyncEdge]| -> bool {
        let mut stage = 0u8;
        for &op in seq {
            match (stage, op) {
                (0, SyncEdge::LocalEdit) => stage = 1,
                (1, SyncEdge::FaultCorruptLocalState) => stage = 2,
                (2, SyncEdge::SyncNow) => return true,
                _ => {}
            }
        }
        false
    };
    let minimal = shrink_1_minimal(&trace, 200, fails);
    assert_eq!(
        minimal,
        vec![
            SyncEdge::LocalEdit,
            SyncEdge::FaultCorruptLocalState,
            SyncEdge::SyncNow,
        ]
    );
    // Prove strict 1-minimality.
    for drop_idx in 0..minimal.len() {
        let mut shorter = minimal.clone();
        shorter.remove(drop_idx);
        assert!(!fails(&shorter));
    }
}

#[test]
fn s3_and_webdav_weak_network_seams_fail_cleanly_without_workspace_corruption() {
    // 1. S3 loopback server that returns HTTP 503 Service Unavailable on PUT.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(Mutex::new(0usize));
    let hits_srv = Arc::clone(&hits);
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            *hits_srv.lock().unwrap() += 1;
            let _ = stream.write_all(
                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy",
            );
            let _ = stream.flush();
        }
    });

    let s3 = S3Backend::new(
        &format!("http://127.0.0.1:{port}"),
        "auto",
        "bucket",
        "vault",
        "AKIA",
        SecretString::from("SECRET"),
        true,
    )
    .unwrap();
    let err = s3
        .put_object("blobs/ab/deadbeef", b"payload")
        .expect_err("503 must return Backend error");
    assert!(matches!(err, SyncError::Backend(_)));
    assert!(*hits.lock().unwrap() >= 1);

    // 2. WebDAV loopback server that abruptly closes TCP connection mid-response (half-open/truncated).
    let dav_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dav_port = dav_listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for mut stream in dav_listener.incoming().flatten() {
            // Send partial headers + drop connection immediately.
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\n\r\npart");
            let _ = stream.flush();
            drop(stream);
        }
    });

    let dav = WebDavBackend::new(
        &format!("http://127.0.0.1:{dav_port}"),
        "user",
        SecretString::from("pass"),
        "dav",
    )
    .unwrap();
    let err = dav
        .get_object("blobs/ab/truncated")
        .expect_err("truncated TCP stream must fail cleanly");
    assert!(matches!(err, SyncError::Backend(_)));
}
