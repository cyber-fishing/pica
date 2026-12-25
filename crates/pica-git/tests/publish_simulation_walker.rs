//! Multi-seed randomized simulation walker for `pica-git`'s site publisher.
//!
//! Actively hunts real bugs across:
//! - Multi-site `subdir` publishing (`docs`, `blog`, root) + `add_root_files` overview hub
//! - Foreign file preservation (`CNAME`, `README.md`, user-owned `index.html`)
//! - File <-> directory transitions (`foo` <-> `foo/index.html`) and CJK/emoji/space paths
//! - Both `PushCommand::Push` and `PushCommand::SendPack`
//! - `replace_history: true` leased force push vs concurrent peer commits (`PushRejected` / `StalePlan`)
//! - Hostile remote `.pica-published` / `.pica-root` manifests and symlink attacks

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use pica_git::{
    CancelToken, GitConfig, GitError, PublishOutcome, PublishRequest, Publisher, PushCommand,
};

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

    fn chance_percent(&mut self, pct: u64) -> bool {
        (self.next_u64() % 100) < pct
    }
}

fn git_ok(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_AUTHOR_NAME", "SimPeer")
        .env("GIT_AUTHOR_EMAIL", "peer@localhost")
        .env("GIT_COMMITTER_NAME", "SimPeer")
        .env("GIT_COMMITTER_EMAIL", "peer@localhost")
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?} failed in {}: {}",
        cwd.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn read_remote_branch_files(bare: &Path, branch: &str) -> BTreeMap<String, Vec<u8>> {
    let check = Command::new("git")
        .current_dir(bare)
        .args(["rev-parse", "--verify", &format!("refs/heads/{branch}")])
        .output()
        .unwrap();
    if !check.status.success() {
        return BTreeMap::new();
    }
    let listed = Command::new("git")
        .current_dir(bare)
        .args([
            "ls-tree",
            "-r",
            "-z",
            "--name-only",
            &format!("refs/heads/{branch}"),
        ])
        .output()
        .unwrap();
    assert!(listed.status.success());
    let mut map = BTreeMap::new();
    for raw in listed.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let rel = String::from_utf8(raw.to_vec()).unwrap();
        let blob = Command::new("git")
            .current_dir(bare)
            .args(["show", &format!("refs/heads/{branch}:{rel}")])
            .output()
            .unwrap();
        assert!(blob.status.success());
        map.insert(rel, blob.stdout);
    }
    map
}

fn write_tree(root: &Path, files: &BTreeMap<String, Vec<u8>>) {
    if root.exists() {
        fs::remove_dir_all(root).unwrap();
    }
    fs::create_dir_all(root).unwrap();
    for (rel, bytes) in files {
        let abs = root.join(rel);
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&abs, bytes).unwrap();
    }
}

#[derive(Clone, Copy, Debug)]
enum GitSimOp {
    PublishSite {
        subdir_idx: usize,
        replace_history: bool,
        use_send_pack: bool,
    },
    PublishWithRootHub {
        subdir_idx: usize,
    },
    RepublishUnchanged {
        subdir_idx: usize,
    },
    PeerRaceBetweenPlanAndPush {
        subdir_idx: usize,
        replace_history: bool,
    },
    PeerCommitForeignFile,
    PeerCommitHostileManifest {
        subdir_idx: usize,
    },
    IllegalSymlinkInSite,
    IllegalCredUrlOrPreCancel,
}

struct GitPublishSim {
    _tmp: tempfile::TempDir,
    bare: PathBuf,
    peer_clone: PathBuf,
    cache: PathBuf,
    site_dir: PathBuf,
    root_hub_dir: PathBuf,
    branch: &'static str,
    url: String,
    foreign_files: BTreeMap<String, Vec<u8>>,
    /// Shadow of expected published site files per subdir (`"docs"` / `"blog"`).
    subdir_sites: [BTreeMap<String, Vec<u8>>; 2],
    hub_files: BTreeMap<String, Vec<u8>>,
    seq: u32,
}

const SUBDIRS: [&str; 2] = ["docs", "blog"];

impl GitPublishSim {
    fn new(seed: u64) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let bare = tmp.path().join("remote.git");
        let peer_clone = tmp.path().join("peer");
        let cache = tmp.path().join("cache");
        let site_dir = tmp.path().join("site");
        let root_hub_dir = tmp.path().join("root-hub");
        fs::create_dir_all(&bare).unwrap();
        fs::create_dir_all(&cache).unwrap();
        git_ok(&bare, &["init", "--bare", "--quiet"]);

        // Seed remote branch `gh-pages` with foreign user files (`CNAME`, `README.md`, `custom/keep.txt`).
        git_ok(
            tmp.path(),
            &["clone", "--quiet", bare.to_str().unwrap(), "peer"],
        );
        git_ok(&peer_clone, &["checkout", "--quiet", "-b", "gh-pages"]);
        let mut foreign_files = BTreeMap::new();
        foreign_files.insert("CNAME".into(), b"notes.example.com\n".to_vec());
        foreign_files.insert(
            "README.md".into(),
            format!("# Foreign seed {seed}\n").into_bytes(),
        );
        foreign_files.insert(
            "custom/keep.txt".into(),
            b"never delete foreign file\n".to_vec(),
        );
        for (rel, bytes) in &foreign_files {
            let p = peer_clone.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&p, bytes).unwrap();
        }
        git_ok(&peer_clone, &["add", "-A"]);
        git_ok(
            &peer_clone,
            &["commit", "--quiet", "-m", "seed foreign files"],
        );
        git_ok(&peer_clone, &["push", "--quiet", "origin", "gh-pages"]);

        let url = bare.to_str().unwrap().to_owned();
        Self {
            _tmp: tmp,
            bare,
            peer_clone,
            cache,
            site_dir,
            root_hub_dir,
            branch: "gh-pages",
            url,
            foreign_files,
            subdir_sites: [BTreeMap::new(), BTreeMap::new()],
            hub_files: BTreeMap::new(),
            seq: 0,
        }
    }

    fn publisher(&self, use_send_pack: bool) -> Publisher {
        let cfg = if use_send_pack {
            GitConfig::system().with_push(PushCommand::SendPack)
        } else {
            GitConfig::system().with_push(PushCommand::Push)
        };
        Publisher::new(cfg)
    }

    fn build_next_site(
        &mut self,
        subdir_idx: usize,
        rng: &mut SplitMix64,
    ) -> BTreeMap<String, Vec<u8>> {
        self.seq += 1;
        let mut files = BTreeMap::new();
        files.insert(
            "site.json".into(),
            format!(r#"{{"title":"站点 {subdir_idx} v{} 🙂"}}"#, self.seq).into_bytes(),
        );
        files.insert(
            "index.html".into(),
            format!("<html><body>v{}</body></html>\n", self.seq).into_bytes(),
        );
        // Toggle file <-> directory path `toggle` <-> `toggle/index.html` across publishes!
        if self.seq.is_multiple_of(2) {
            files.insert(
                "toggle".into(),
                format!("file v{}\n", self.seq).into_bytes(),
            );
        } else {
            files.insert(
                "toggle/index.html".into(),
                format!("dir-index v{}\n", self.seq).into_bytes(),
            );
        }
        if rng.chance_percent(60) {
            files.insert(
                format!("笔记 {}/页面 🙂.html", self.seq % 3),
                format!("<p>cjk {}</p>\n", self.seq).into_bytes(),
            );
        }
        // Include `.pica-site` export marker on disk (must NEVER be published to git!).
        write_tree(&self.site_dir, &files);
        fs::write(self.site_dir.join(".pica-site"), b"local-marker").unwrap();
        files
    }

    fn peer_push_files(&mut self, extra: &[(&str, &[u8])]) {
        git_ok(
            &self.peer_clone,
            &["fetch", "--quiet", "origin", self.branch],
        );
        git_ok(
            &self.peer_clone,
            &["reset", "--quiet", "--hard", "FETCH_HEAD"],
        );
        git_ok(&self.peer_clone, &["clean", "-ffdxq"]);
        for (rel, bytes) in extra {
            let p = self.peer_clone.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&p, bytes).unwrap();
        }
        git_ok(&self.peer_clone, &["add", "-A"]);
        git_ok(
            &self.peer_clone,
            &["commit", "--quiet", "--allow-empty", "-m", "peer commit"],
        );
        git_ok(
            &self.peer_clone,
            &["push", "--quiet", "origin", self.branch],
        );
    }

    fn apply(&mut self, op: GitSimOp, rng: &mut SplitMix64) -> Result<(), String> {
        let cancel = CancelToken::new();
        match op {
            GitSimOp::PublishSite {
                subdir_idx,
                replace_history,
                use_send_pack,
            } => {
                let files = self.build_next_site(subdir_idx, rng);
                let pubr = self.publisher(use_send_pack);
                let req = PublishRequest {
                    site: &self.site_dir,
                    cache: &self.cache,
                    url: &self.url,
                    branch: self.branch,
                    subdir: Some(SUBDIRS[subdir_idx]),
                    replace_history,
                };
                pubr.check_target(&req, &cancel)
                    .map_err(|e| format!("check_target failed: {e}"))?;
                let plan = pubr
                    .plan(&req, &cancel, None)
                    .map_err(|e| format!("plan failed: {e}"))?;
                let outcome = pubr
                    .push(&plan, &cancel, None)
                    .map_err(|e| format!("push failed: {e}"))?;
                assert!(matches!(outcome, PublishOutcome::Published(_)));
                self.subdir_sites[subdir_idx] = files;
            }
            GitSimOp::PublishWithRootHub { subdir_idx } => {
                let files = self.build_next_site(subdir_idx, rng);
                let pubr = self.publisher(false);
                let req = PublishRequest {
                    site: &self.site_dir,
                    cache: &self.cache,
                    url: &self.url,
                    branch: self.branch,
                    subdir: Some(SUBDIRS[subdir_idx]),
                    replace_history: false,
                };
                let mut plan = pubr
                    .plan(&req, &cancel, None)
                    .map_err(|e| format!("plan for hub failed: {e}"))?;
                let sites = pubr
                    .sites_in_plan(&plan)
                    .map_err(|e| format!("sites_in_plan failed: {e}"))?;
                if !sites.iter().any(|s| s.folder == SUBDIRS[subdir_idx]) {
                    return Err(format!("sites_in_plan missed {}", SUBDIRS[subdir_idx]));
                }
                let mut hub = BTreeMap::new();
                hub.insert(
                    "index.html".into(),
                    format!("<html>hub v{} sites={}</html>\n", self.seq, sites.len()).into_bytes(),
                );
                hub.insert(".nojekyll".into(), b"".to_vec());
                hub.insert(
                    "assets/pica-hub.css".into(),
                    format!("/* hub v{} */\n", self.seq).into_bytes(),
                );
                write_tree(&self.root_hub_dir, &hub);
                pubr.add_root_files(&mut plan, &self.root_hub_dir, &cancel)
                    .map_err(|e| format!("add_root_files failed: {e}"))?;
                let outcome = pubr
                    .push(&plan, &cancel, None)
                    .map_err(|e| format!("push with hub failed: {e}"))?;
                assert!(matches!(outcome, PublishOutcome::Published(_)));
                self.subdir_sites[subdir_idx] = files;
                self.hub_files = hub;
            }
            GitSimOp::RepublishUnchanged { subdir_idx } => {
                if self.subdir_sites[subdir_idx].is_empty() {
                    return Ok(());
                }
                write_tree(&self.site_dir, &self.subdir_sites[subdir_idx]);
                let pubr = self.publisher(false);
                let req = PublishRequest {
                    site: &self.site_dir,
                    cache: &self.cache,
                    url: &self.url,
                    branch: self.branch,
                    subdir: Some(SUBDIRS[subdir_idx]),
                    replace_history: false,
                };
                let plan = pubr
                    .plan(&req, &cancel, None)
                    .map_err(|e| format!("republish plan failed: {e}"))?;
                if !plan.is_empty() {
                    return Err(format!(
                        "unchanged site reported spurious diff: +{:?} ~{:?} -{:?}",
                        plan.added, plan.modified, plan.removed
                    ));
                }
                let outcome = pubr
                    .push(&plan, &cancel, None)
                    .map_err(|e| format!("republish push failed: {e}"))?;
                if outcome != PublishOutcome::NothingToPublish {
                    return Err(format!("expected NothingToPublish, got {outcome:?}"));
                }
            }
            GitSimOp::PeerRaceBetweenPlanAndPush {
                subdir_idx,
                replace_history,
            } => {
                let _files = self.build_next_site(subdir_idx, rng);
                let pubr = self.publisher(rng.chance_percent(50));
                let req = PublishRequest {
                    site: &self.site_dir,
                    cache: &self.cache,
                    url: &self.url,
                    branch: self.branch,
                    subdir: Some(SUBDIRS[subdir_idx]),
                    replace_history,
                };
                let plan = pubr
                    .plan(&req, &cancel, None)
                    .map_err(|e| format!("race plan failed: {e}"))?;
                // Peer advances remote branch while user is reviewing the plan!
                self.seq += 1;
                let peer_file = format!("custom/peer-{}.txt", self.seq);
                let peer_bytes = format!("peer-race-{}\n", self.seq).into_bytes();
                self.peer_push_files(&[(&peer_file, &peer_bytes)]);
                self.foreign_files.insert(peer_file, peer_bytes);

                let res = pubr.push(&plan, &cancel, None);
                if res.is_ok() {
                    return Err(format!(
                        "CLOBBERED PEER COMMIT! push succeeded despite remote advancing (replace_history={replace_history})!"
                    ));
                }
            }
            GitSimOp::PeerCommitForeignFile => {
                self.seq += 1;
                let rel = format!("custom/user-{}.txt", self.seq);
                let bytes = format!("user-file-{}\n", self.seq).into_bytes();
                self.peer_push_files(&[(&rel, &bytes)]);
                self.foreign_files.insert(rel, bytes);
            }
            GitSimOp::PeerCommitHostileManifest { subdir_idx } => {
                // Inject a hostile `.pica-published` trying to delete `../CNAME` and `.git/config`!
                let manifest_rel = format!("{}/.pica-published", SUBDIRS[subdir_idx]);
                let mut hostile = String::from(
                    "pica-publish 1\n../CNAME\n/etc/passwd\n.git/config\n.pica-published\n",
                );
                for k in self.subdir_sites[subdir_idx].keys() {
                    hostile.push_str(k);
                    hostile.push('\n');
                }
                self.peer_push_files(&[(&manifest_rel, hostile.as_bytes())]);
            }
            GitSimOp::IllegalSymlinkInSite => {
                #[cfg(unix)]
                {
                    let _ = self.build_next_site(0, rng);
                    std::os::unix::fs::symlink(
                        self.bare.join("HEAD"),
                        self.site_dir.join("evil-link.html"),
                    )
                    .unwrap();
                    let pubr = self.publisher(false);
                    let req = PublishRequest {
                        site: &self.site_dir,
                        cache: &self.cache,
                        url: &self.url,
                        branch: self.branch,
                        subdir: Some("docs"),
                        replace_history: false,
                    };
                    let err = pubr
                        .plan(&req, &cancel, None)
                        .expect_err("symlink inside site must be refused");
                    assert!(matches!(err, GitError::UnsafePublishPath(_)));
                }
            }
            GitSimOp::IllegalCredUrlOrPreCancel => {
                let pubr = self.publisher(false);
                assert!(matches!(
                    Publisher::validate_destination(
                        "https://user:secret@example.com/r.git",
                        "gh-pages",
                        None
                    ),
                    Err(GitError::CredentialsInUrl)
                ));
                let pre_cancel = CancelToken::new();
                pre_cancel.cancel();
                let _ = self.build_next_site(0, rng);
                let req = PublishRequest {
                    site: &self.site_dir,
                    cache: &self.cache,
                    url: &self.url,
                    branch: self.branch,
                    subdir: Some("docs"),
                    replace_history: false,
                };
                assert!(matches!(
                    pubr.plan(&req, &pre_cancel, None),
                    Err(GitError::Cancelled)
                ));
            }
        }
        self.assert_remote_invariants()
    }

    fn assert_remote_invariants(&self) -> Result<(), String> {
        let remote = read_remote_branch_files(&self.bare, self.branch);
        // 1. Every foreign file must remain untouched bit-for-bit.
        for (rel, bytes) in &self.foreign_files {
            if remote.get(rel) != Some(bytes) {
                return Err(format!("FOREIGN FILE CORRUPTED OR DELETED: {rel}!"));
            }
        }
        // 2. `.pica-site` must NEVER leak to remote.
        for key in remote.keys() {
            if key == ".pica-site" || key.ends_with("/.pica-site") {
                return Err(format!(".pica-site marker leaked to remote: {key}"));
            }
        }
        // 3. Exact file set inside every published subdir (excluding `.pica-published`).
        for (idx, sub) in SUBDIRS.iter().enumerate() {
            let prefix = format!("{sub}/");
            let actual_sub: BTreeMap<String, Vec<u8>> = remote
                .iter()
                .filter_map(|(k, v)| {
                    let rest = k.strip_prefix(&prefix)?;
                    (rest != ".pica-published").then(|| (rest.to_owned(), v.clone()))
                })
                .collect();
            if actual_sub != self.subdir_sites[idx] {
                return Err(format!(
                    "subdir {sub} mismatch on remote!\nexpected keys: {:?}\nactual keys: {:?}",
                    self.subdir_sites[idx].keys().collect::<Vec<_>>(),
                    actual_sub.keys().collect::<Vec<_>>(),
                ));
            }
        }
        // 4. Every root hub file must match exactly.
        for (rel, bytes) in &self.hub_files {
            if remote.get(rel) != Some(bytes) {
                return Err(format!(
                    "root hub file {rel} missing or diverged on remote!"
                ));
            }
        }
        Ok(())
    }
}

#[test]
fn multi_seed_git_publish_chaos_walker_preserves_foreign_files_leases_and_exact_trees() {
    let mut seen_kinds: BTreeSet<&'static str> = BTreeSet::new();
    for seed in [0x617_0001u64, 0x617_0002u64] {
        let mut sim = GitPublishSim::new(seed);
        let mut rng = SplitMix64::new(seed);
        for step in 0..24 {
            let sub = rng.gen_range(2);
            let op = match rng.gen_range(10) {
                0..=2 => {
                    seen_kinds.insert("publish");
                    GitSimOp::PublishSite {
                        subdir_idx: sub,
                        replace_history: rng.chance_percent(35),
                        use_send_pack: rng.chance_percent(50),
                    }
                }
                3..=4 => {
                    seen_kinds.insert("hub");
                    GitSimOp::PublishWithRootHub { subdir_idx: sub }
                }
                5 => {
                    seen_kinds.insert("unchanged");
                    GitSimOp::RepublishUnchanged { subdir_idx: sub }
                }
                6 => {
                    seen_kinds.insert("race");
                    GitSimOp::PeerRaceBetweenPlanAndPush {
                        subdir_idx: sub,
                        replace_history: rng.chance_percent(50),
                    }
                }
                7 => {
                    seen_kinds.insert("foreign");
                    GitSimOp::PeerCommitForeignFile
                }
                8 => {
                    seen_kinds.insert("hostile_manifest");
                    GitSimOp::PeerCommitHostileManifest { subdir_idx: sub }
                }
                _ => {
                    if rng.chance_percent(50) {
                        seen_kinds.insert("symlink");
                        GitSimOp::IllegalSymlinkInSite
                    } else {
                        seen_kinds.insert("cred_cancel");
                        GitSimOp::IllegalCredUrlOrPreCancel
                    }
                }
            };
            sim.apply(op, &mut rng).unwrap_or_else(|err| {
                panic!("pica-git walker CAUGHT BUG (seed={seed:#x} step={step} op={op:?}): {err}");
            });
        }
    }
    assert!(seen_kinds.len() >= 6, "covered kinds: {seen_kinds:?}");
}

#[cfg(unix)]
#[test]
fn hostile_symlink_manifest_on_remote_is_rejected_before_reading_or_deleting() {
    let sim = GitPublishSim::new(0x617_DEAD);
    let cancel = CancelToken::new();
    // Commit a foreign file inside `docs/precious.txt` plus a symlink `docs/.pica-published`
    // pointing to an external manifest file outside the repo that names `precious.txt`.
    let outside_manifest = sim._tmp.path().join("outside-manifest.txt");
    fs::write(&outside_manifest, "pica-publish 1\nprecious.txt\n").unwrap();

    git_ok(&sim.peer_clone, &["fetch", "--quiet", "origin", sim.branch]);
    git_ok(
        &sim.peer_clone,
        &["reset", "--quiet", "--hard", "FETCH_HEAD"],
    );
    fs::create_dir_all(sim.peer_clone.join("docs")).unwrap();
    fs::write(
        sim.peer_clone.join("docs/precious.txt"),
        b"must not be deleted",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        &outside_manifest,
        sim.peer_clone.join("docs/.pica-published"),
    )
    .unwrap();
    git_ok(&sim.peer_clone, &["add", "-A"]);
    git_ok(
        &sim.peer_clone,
        &["commit", "--quiet", "-m", "hostile symlink manifest"],
    );
    git_ok(&sim.peer_clone, &["push", "--quiet", "origin", sim.branch]);

    fs::create_dir_all(&sim.site_dir).unwrap();
    fs::write(sim.site_dir.join("index.html"), b"<html>hi</html>").unwrap();

    let pubr = sim.publisher(false);
    let req = PublishRequest {
        site: &sim.site_dir,
        cache: &sim.cache,
        url: &sim.url,
        branch: sim.branch,
        subdir: Some("docs"),
        replace_history: false,
    };
    let err = pubr
        .plan(&req, &cancel, None)
        .expect_err("symlink .pica-published must be rejected");
    assert!(matches!(err, GitError::UnsafePublishPath(_)));

    // Verify `docs/precious.txt` inside the private clone was NOT deleted before rejection!
    let clone_entry = fs::read_dir(&sim.cache)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(
        clone_entry.join("docs/precious.txt").is_file(),
        "BUG: tree::apply followed symlink .pica-published and deleted docs/precious.txt BEFORE rejecting the symlink!"
    );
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
