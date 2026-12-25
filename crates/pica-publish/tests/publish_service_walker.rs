//! Randomized simulation walker for `pica-publish` + `pica-export` site
//! visibility + `pica-git` bare-repo publishing + concurrent `StateStore`.
//!
//! Exercises multi-seed lifecycles with real local bare Git repositories and a
//! deterministic fake export runtime, asserting unforgiving invariants:
//!
//! 1. **Zero Hidden-Page / Hidden-Asset Leakage**: neither front-matter hidden
//!    pages (`publish: false`, `draft: true`, unclear front matter, including
//!    UTF-8 BOM / CRLF / CJK / emoji files) nor `.pica-site.toml` hidden files
//!    and folders ever leak canary secrets or bytes into the pushed Git branch.
//! 2. **Cancellation Normalization & State Preservation**: cancelling
//!    `preview`, `plan`, or `publish` on `GitRemoteTarget` MUST return
//!    `PublishError::Cancelled` and MUST NOT corrupt an already-remembered
//!    target's `last` status or erase it from `PublishState::latest`.
//! 3. **Visibility Race Guard**: changing `.pica-site.toml` OR toggling a page's
//!    front-matter visibility (including BOM-prefixed pages) between `plan` and
//!    `publish` MUST abort with `PublishError::VisibilityChanged` without moving
//!    the remote branch.
//! 4. **Schema Validation Gate on `record_published`**: invalid settings MUST be
//!    rejected with `PublishError::Config` without mutating `state.json`, and
//!    every persisted target MUST round-trip cleanly through `Registry::restore`.
//! 5. **Blank-Remote Origin Consistency**: `plan("git-remote", ...)` with blank
//!    `remote` resolves workspace `origin` identically to `preview(...)`.
//! 6. **Concurrent `StateStore` Linearizability**: concurrent writers, readers,
//!    removers, and legacy `.pica-publish.toml` adoption never corrupt state or
//!    lose pinned targets.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Barrier, Mutex};

use pica_export::{ExportEnvironment, ExportError, ExportRequest, ReadyRuntime, RuntimeStatus};
use pica_git::{GitConfig, PushCommand};
use pica_publish::{
    Cancellation, ConfigError, ConfigValues, GIT_REMOTE_KIND, NoProgress, Outcome, PublishContext,
    PublishError, PublishService, Registry, StateError, StateStore,
};
use pica_workspace::{PUBLISH_STATE_FILE, SITE_CONFIG_FILE, WorkspaceConfig, WorkspaceSession};

static DATA_DIR_LOCK: Mutex<()> = Mutex::new(());

fn with_isolated_data_dir<T>(f: impl FnOnce() -> T) -> T {
    let _guard = DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let data = tempfile::tempdir().expect("isolated PICA_DATA_DIR");
    temp_env::with_var("PICA_DATA_DIR", Some(data.path()), f)
}

struct FakeExport;

impl ExportEnvironment for FakeExport {
    fn status(&self) -> RuntimeStatus {
        RuntimeStatus::Ready(ReadyRuntime::for_tests("/opt/pica-walker-runtime"))
    }

    fn recheck(&self) -> RuntimeStatus {
        self.status()
    }

    fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        if request
            .cancel
            .is_some_and(pica_export::CancelToken::is_cancelled)
        {
            return Err(ExportError::Cancelled);
        }
        std::fs::write(request.output, request.document.to_json()).expect("render test page");
        Ok(())
    }
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x9E37_79B9_7F4A_7C15) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }

    fn coin(&mut self) -> bool {
        self.next_u64().is_multiple_of(2)
    }
}

fn git_output(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("run git")
}

fn git_ok(dir: &Path, args: &[&str]) -> String {
    let out = git_output(dir, args);
    assert!(
        out.status.success(),
        "git {args:?} failed in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn bare_head(bare: &Path, branch: &str) -> Option<String> {
    let out = git_output(
        bare,
        &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
    );
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        None
    }
}

fn init_bare() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("bare remote");
    git_ok(dir.path(), &["init", "--bare", "-q"]);
    dir
}

fn init_workspace_git(root: &Path, origin: &Path) {
    git_ok(root, &["init", "-q", "-b", "main"]);
    git_ok(root, &["config", "user.name", "Pica Walker"]);
    git_ok(root, &["config", "user.email", "walker@pica.local"]);
    git_ok(
        root,
        &["remote", "add", "origin", origin.to_str().expect("utf8")],
    );
}

fn service_for(root: &Path) -> PublishService {
    PublishService::new(
        Arc::new(Registry::builtin()),
        PublishContext {
            root: root.to_owned(),
            config: WorkspaceConfig::default(),
            environment: Arc::new(FakeExport),
            git: GitConfig::system().with_push(PushCommand::SendPack),
            note_css: String::new(),
            custom_syntax: Default::default(),
        },
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrontMatterMode {
    Public,
    PublishFalse,
    DraftTrue,
    UnclearPublish,
    BomPublishFalse,
}

impl FrontMatterMode {
    fn is_hidden(self) -> bool {
        !matches!(self, Self::Public)
    }
}

#[derive(Clone, Debug)]
struct PageRecord {
    mode: FrontMatterMode,
    canary: String,
    rev: usize,
}

struct ShadowWorkspace {
    pages: BTreeMap<String, PageRecord>,
    hidden_config_files: BTreeSet<String>,
    hidden_config_folders: BTreeSet<String>,
    hidden_asset_canary: Vec<u8>,
}

impl ShadowWorkspace {
    fn new() -> Self {
        Self {
            pages: BTreeMap::new(),
            hidden_config_files: BTreeSet::new(),
            hidden_config_folders: BTreeSet::new(),
            hidden_asset_canary: b"PNG_CANARY_PRIVATE_ASSET_DO_NOT_LEAK_987654321".to_vec(),
        }
    }

    fn is_hidden_by_config(&self, path: &str) -> bool {
        if self.hidden_config_files.contains(path) {
            return true;
        }
        self.hidden_config_folders.iter().any(|folder| {
            path == folder
                || path
                    .strip_prefix(folder)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    }

    fn is_hidden(&self, path: &str, rec: &PageRecord) -> bool {
        rec.mode.is_hidden() || self.is_hidden_by_config(path)
    }

    fn visible_page_count(&self) -> usize {
        self.pages
            .iter()
            .filter(|(path, rec)| !self.is_hidden(path, rec))
            .count()
    }

    fn hidden_canaries(&self) -> Vec<(String, String)> {
        self.pages
            .iter()
            .filter(|(path, rec)| self.is_hidden(path, rec))
            .map(|(path, rec)| (path.clone(), rec.canary.clone()))
            .collect()
    }
}

const PAGE_POOL: &[&str] = &[
    "index.md",
    "guide/overview.md",
    "guide/sub/deep.md",
    "笔记 📝/周报.md",
    "private/secret.md",
    "private/sub/inner.md",
    "bom-note.md",
];

const FOLDER_POOL: &[&str] = &["private", "guide/sub", "笔记 📝"];

fn write_page_bytes(root: &Path, rel: &str, rec: &PageRecord, link_to_hidden: Option<&str>) {
    let abs = root.join(rel);
    if let Some(parent) = abs.parent() {
        std::fs::create_dir_all(parent).expect("mkdir page parent");
    }
    let prefix = match rec.mode {
        FrontMatterMode::Public => String::new(),
        FrontMatterMode::PublishFalse => "---\npublish: false\n---\n\n".to_owned(),
        FrontMatterMode::DraftTrue => "---\ndraft: true\n---\n\n".to_owned(),
        FrontMatterMode::UnclearPublish => "---\npublish: maybe\n---\n\n".to_owned(),
        FrontMatterMode::BomPublishFalse => {
            "\u{FEFF}---\r\npublish: false\r\n---\r\n\r\n".to_owned()
        }
    };
    let extra_link = link_to_hidden
        .map(|target| format!("\n\nSee [secret]({target}) and ![img](private/secret.png).\n"))
        .unwrap_or_default();
    let body = format!(
        "{prefix}# Page {rel} rev {rev}\n\nCanary: {canary}{extra_link}\n",
        rev = rec.rev,
        canary = rec.canary
    );
    std::fs::write(&abs, body.as_bytes()).expect("write page");
}

fn assert_branch_has_zero_hidden_leakage(
    bare: &Path,
    branch: &str,
    shadow: &ShadowWorkspace,
    seed: u64,
    step: usize,
) {
    let listing = git_output(bare, &["ls-tree", "-r", "-z", "--name-only", branch]);
    if !listing.status.success() {
        return;
    }
    let files: Vec<String> = listing
        .stdout
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8(s.to_vec()).expect("utf8 git path"))
        .collect();
    let hidden_canaries = shadow.hidden_canaries();
    for file in &files {
        let blob = git_output(bare, &["show", &format!("{branch}:{file}")]);
        assert!(blob.status.success(), "git show {branch}:{file} failed");
        let bytes = &blob.stdout;
        assert!(
            !bytes
                .windows(shadow.hidden_asset_canary.len())
                .any(|w| w == shadow.hidden_asset_canary.as_slice()),
            "seed={seed} step={step}: HIDDEN ASSET LEAKED into pushed git file {file}!"
        );
        let text = String::from_utf8_lossy(bytes);
        for (hidden_path, canary) in &hidden_canaries {
            assert!(
                !text.contains(canary.as_str()),
                "seed={seed} step={step}: HIDDEN PAGE {hidden_path} canary {canary} LEAKED into pushed git file {file}!"
            );
        }
    }
}

fn assert_state_restores_cleanly(service: &PublishService, seed: u64, step: usize) {
    let state = service.state().expect("state loads cleanly");
    let registry = Registry::builtin();
    for record in state.targets() {
        assert!(
            record.values.get("force").is_none(),
            "seed={seed} step={step}: one-shot `force` leaked into state.json"
        );
        assert!(
            record.values.get("strict").is_none(),
            "seed={seed} step={step}: advanced `strict` leaked into state.json"
        );
        let restored = registry.restore(&record.kind, &record.values);
        assert!(
            restored.is_ok(),
            "seed={seed} step={step}: persisted target {:?} failed restore: {:?}",
            record,
            restored
        );
    }
}

fn make_git_values(
    remote: Option<&Path>,
    branch: &str,
    folder: Option<&str>,
    force: bool,
) -> ConfigValues {
    let mut values = ConfigValues::new();
    if let Some(remote) = remote {
        values.set_text("remote", remote.to_str().expect("utf8 remote"));
    } else {
        values.set_text("remote", "");
    }
    values.set_text("branch", branch);
    if let Some(folder) = folder {
        values.set_text("folder", folder);
    }
    values.set_text("url", "https://example.org/docs/");
    values.set_text("title", "Walker Docs");
    values.set_text("theme", "light");
    values.set_flag("force", force);
    values
}

#[test]
fn multi_seed_publish_visibility_and_state_walker() {
    with_isolated_data_dir(|| {
        for seed in [0xA11C_E001u64, 0xB0B0_2026u64] {
            let mut rng = Rng::new(seed);
            let root = tempfile::tempdir().expect("workspace");
            let origin_bare = init_bare();
            let mirror_bare = init_bare();
            init_workspace_git(root.path(), origin_bare.path());

            let mut shadow = ShadowWorkspace::new();
            // Place a private binary asset inside `private/` so hidden-folder
            // filtering is exercised whenever `private` is hidden.
            std::fs::create_dir_all(root.path().join("private")).expect("private dir");
            std::fs::write(
                root.path().join("private/secret.png"),
                &shadow.hidden_asset_canary,
            )
            .expect("private asset");

            // Always start with a public homepage and a BOM-prefixed hidden note.
            let home_rec = PageRecord {
                mode: FrontMatterMode::Public,
                canary: format!("CANARY_HOME_{seed:x}"),
                rev: 1,
            };
            write_page_bytes(root.path(), "index.md", &home_rec, Some("bom-note.md"));
            shadow.pages.insert("index.md".to_owned(), home_rec);

            let bom_rec = PageRecord {
                mode: FrontMatterMode::BomPublishFalse,
                canary: format!("SECRET_BOM_{seed:x}_0"),
                rev: 1,
            };
            write_page_bytes(root.path(), "bom-note.md", &bom_rec, None);
            shadow.pages.insert("bom-note.md".to_owned(), bom_rec);

            let service = service_for(root.path());
            let mut published_origin_once = false;

            for step in 0..16 {
                let action = rng.range(100);
                if action < 28 {
                    // Mutate a page (public / front-matter hidden / BOM hidden / delete).
                    let rel = PAGE_POOL[rng.range(PAGE_POOL.len())];
                    if rel != "index.md" && shadow.pages.contains_key(rel) && rng.range(5) == 0 {
                        let _ = std::fs::remove_file(root.path().join(rel));
                        shadow.pages.remove(rel);
                    } else {
                        let mode = if rel == "index.md" {
                            FrontMatterMode::Public
                        } else {
                            match rng.range(5) {
                                0 => FrontMatterMode::Public,
                                1 => FrontMatterMode::PublishFalse,
                                2 => FrontMatterMode::DraftTrue,
                                3 => FrontMatterMode::UnclearPublish,
                                _ => FrontMatterMode::BomPublishFalse,
                            }
                        };
                        let rev = shadow.pages.get(rel).map_or(1, |p| p.rev + 1);
                        let canary = format!("CANARY_{seed:x}_{step}_{rev}_{rel}");
                        let rec = PageRecord { mode, canary, rev };
                        let hidden_link = shadow
                            .pages
                            .iter()
                            .find(|(p, r)| shadow.is_hidden(p, r))
                            .map(|(p, _)| p.as_str());
                        write_page_bytes(root.path(), rel, &rec, hidden_link);
                        shadow.pages.insert(rel.to_owned(), rec);
                    }
                } else if action < 44 {
                    // Toggle `.pica-site.toml` file or folder hiding through WorkspaceSession.
                    let session = WorkspaceSession::open(root.path(), WorkspaceConfig::default())
                        .expect("open workspace");
                    if rng.coin() {
                        let folder = FOLDER_POOL[rng.range(FOLDER_POOL.len())];
                        let ws_path = session.resolve(folder).expect("resolve folder");
                        let hide = !shadow.hidden_config_folders.contains(folder);
                        session
                            .set_site_hidden(&ws_path, true, hide)
                            .expect("set folder hidden");
                        if hide {
                            shadow.hidden_config_folders.insert(folder.to_owned());
                        } else {
                            shadow.hidden_config_folders.remove(folder);
                        }
                    } else {
                        let file = PAGE_POOL[1 + rng.range(PAGE_POOL.len() - 1)];
                        let ws_path = session.resolve(file).expect("resolve file");
                        let hide = !shadow.hidden_config_files.contains(file);
                        session
                            .set_site_hidden(&ws_path, false, hide)
                            .expect("set file hidden");
                        if hide {
                            shadow.hidden_config_files.insert(file.to_owned());
                        } else {
                            shadow.hidden_config_files.remove(file);
                        }
                    }
                } else if action < 72 {
                    // Full preview -> plan -> publish cycle with zero-leak & state checks.
                    let use_mirror = published_origin_once && rng.range(3) == 0;
                    let use_blank_origin = !use_mirror && rng.coin();
                    let remote_ref = if use_mirror {
                        Some(mirror_bare.path())
                    } else if use_blank_origin {
                        None
                    } else {
                        Some(origin_bare.path())
                    };
                    let folder = if rng.coin() {
                        Some("站点 🌱 docs")
                    } else {
                        None
                    };
                    let force = rng.range(4) == 0;
                    let values = make_git_values(remote_ref, "gh-pages", folder, force);

                    let preview = service
                        .preview(GIT_REMOTE_KIND, &values, &Cancellation::new(), &NoProgress)
                        .expect("preview succeeds");
                    assert_eq!(
                        preview.pages,
                        shadow.visible_page_count(),
                        "seed={seed} step={step}: preview page count diverged from shadow model"
                    );

                    // ORACLE 5: Calling `plan` directly with the SAME `values`
                    // (including blank `remote` -> workspace git origin) MUST succeed!
                    let plan = service
                        .plan(GIT_REMOTE_KIND, &values, &Cancellation::new(), &NoProgress)
                        .unwrap_or_else(|err| {
                            panic!(
                                "seed={seed} step={step}: direct plan failed (blank_origin={use_blank_origin}): {err:?}"
                            )
                        });
                    assert_eq!(
                        plan.values.text("remote"),
                        preview.values.text("remote"),
                        "seed={seed} step={step}: plan resolved remote differently from preview"
                    );

                    let receipt = service
                        .publish(&plan, &Cancellation::new(), &NoProgress)
                        .expect("publish succeeds");
                    assert!(
                        matches!(
                            receipt.outcome,
                            Outcome::Published | Outcome::NothingToPublish
                        ),
                        "unexpected receipt outcome: {:?}",
                        receipt
                    );
                    assert!(!receipt.not_remembered);
                    if !use_mirror {
                        published_origin_once = true;
                    }

                    let target_bare = if use_mirror {
                        mirror_bare.path()
                    } else {
                        origin_bare.path()
                    };
                    // Make sure `private/secret.png` is hidden when checking asset leak:
                    if shadow.hidden_config_folders.contains("private") {
                        assert_branch_has_zero_hidden_leakage(
                            target_bare,
                            "gh-pages",
                            &shadow,
                            seed,
                            step,
                        );
                    } else {
                        // Still check hidden markdown pages never leak.
                        let mut page_only_shadow = ShadowWorkspace {
                            pages: shadow.pages.clone(),
                            hidden_config_files: shadow.hidden_config_files.clone(),
                            hidden_config_folders: shadow.hidden_config_folders.clone(),
                            hidden_asset_canary: b"__NO_ASSET_CANARY_WHEN_PRIVATE_PUBLIC__"
                                .to_vec(),
                        };
                        page_only_shadow.hidden_asset_canary.shrink_to_fit();
                        assert_branch_has_zero_hidden_leakage(
                            target_bare,
                            "gh-pages",
                            &page_only_shadow,
                            seed,
                            step,
                        );
                    }
                    assert_state_restores_cleanly(&service, seed, step);
                } else if action < 84 {
                    // ORACLE 2: Cancellation normalization & remembered state preservation.
                    let values = make_git_values(Some(origin_bare.path()), "gh-pages", None, false);
                    if !published_origin_once {
                        let init_plan = service
                            .plan(GIT_REMOTE_KIND, &values, &Cancellation::new(), &NoProgress)
                            .expect("initial plan before cancel probe");
                        service
                            .publish(&init_plan, &Cancellation::new(), &NoProgress)
                            .expect("initial publish before cancel probe");
                        published_origin_once = true;
                    }
                    let state_before = service.state().expect("state before cancel");
                    let latest_before = state_before.latest(GIT_REMOTE_KIND).cloned();
                    assert!(
                        latest_before.is_some(),
                        "seed={seed} step={step}: expected remembered latest target before cancel probe"
                    );

                    // Pre-cancelled preview MUST return PublishError::Cancelled.
                    let cancelled = Cancellation::new();
                    cancelled.cancel();
                    let err = service
                        .preview(GIT_REMOTE_KIND, &values, &cancelled, &NoProgress)
                        .expect_err("cancelled preview");
                    assert!(
                        matches!(err, PublishError::Cancelled),
                        "seed={seed} step={step}: cancelled preview returned {err:?} instead of PublishError::Cancelled"
                    );

                    // Pre-cancelled plan MUST return PublishError::Cancelled.
                    let err = service
                        .plan(GIT_REMOTE_KIND, &values, &cancelled, &NoProgress)
                        .err()
                        .expect("cancelled plan");
                    assert!(
                        matches!(err, PublishError::Cancelled),
                        "seed={seed} step={step}: cancelled plan returned {err:?} instead of PublishError::Cancelled"
                    );

                    // Plan cleanly, then mutate a page so push actually runs, then cancel publish.
                    let plan = service
                        .plan(GIT_REMOTE_KIND, &values, &Cancellation::new(), &NoProgress)
                        .expect("plan for cancelled publish");
                    let err = service
                        .publish(&plan, &cancelled, &NoProgress)
                        .expect_err("cancelled publish");
                    assert!(
                        matches!(err, PublishError::Cancelled),
                        "seed={seed} step={step}: cancelled publish returned {err:?} instead of PublishError::Cancelled"
                    );

                    let state_after = service.state().expect("state after cancel");
                    assert_eq!(
                        state_after, state_before,
                        "seed={seed} step={step}: cancelled git-remote publish mutated state.json!"
                    );
                    assert_eq!(
                        state_after.latest(GIT_REMOTE_KIND),
                        latest_before.as_ref(),
                        "seed={seed} step={step}: cancelled git-remote publish erased latest target!"
                    );
                } else if action < 93 {
                    // ORACLE 3: Visibility race between `plan` and `publish`,
                    // including flipping a UTF-8 BOM-prefixed page's front matter!
                    let values = make_git_values(Some(origin_bare.path()), "gh-pages", None, false);
                    let head_before = bare_head(origin_bare.path(), "gh-pages");
                    let plan = service
                        .plan(GIT_REMOTE_KIND, &values, &Cancellation::new(), &NoProgress)
                        .expect("plan before visibility race");

                    // Flip `bom-note.md` between hidden (UTF-8 BOM + CRLF front matter)
                    // and Public so BOM front-matter visibility detection is explicitly tested!
                    let was_hidden = shadow
                        .pages
                        .get("bom-note.md")
                        .is_some_and(|p| p.mode.is_hidden());
                    let next_mode = if was_hidden {
                        FrontMatterMode::Public
                    } else {
                        FrontMatterMode::BomPublishFalse
                    };
                    let rev = shadow.pages.get("bom-note.md").map_or(1, |p| p.rev + 1);
                    let rec = PageRecord {
                        mode: next_mode,
                        canary: format!("SECRET_BOM_{seed:x}_{step}_{rev}"),
                        rev,
                    };
                    write_page_bytes(root.path(), "bom-note.md", &rec, None);
                    shadow.pages.insert("bom-note.md".to_owned(), rec);

                    // Verify WorkspaceSession::front_matter_visibility itself agrees with
                    // the UTF-8 BOM + CRLF front matter (not silently returning Published!).
                    let session = WorkspaceSession::open(root.path(), WorkspaceConfig::default())
                        .expect("open workspace for front-matter check");
                    let bom_ws = session.resolve("bom-note.md").expect("resolve bom-note");
                    assert_eq!(
                        session.front_matter_hides(&bom_ws),
                        next_mode.is_hidden(),
                        "seed={seed} step={step}: front_matter_hides disagreed with UTF-8 BOM note mode {next_mode:?}"
                    );

                    let err = service
                        .publish(&plan, &Cancellation::new(), &NoProgress)
                        .expect_err("visibility race must stop publish");
                    assert!(
                        matches!(err, PublishError::VisibilityChanged),
                        "seed={seed} step={step}: BOM front-matter visibility flip returned {err:?} instead of VisibilityChanged"
                    );
                    assert_eq!(
                        bare_head(origin_bare.path(), "gh-pages"),
                        head_before,
                        "seed={seed} step={step}: remote moved despite VisibilityChanged"
                    );
                } else {
                    // ORACLE 4: `record_published` schema gate + corrupt state preservation.
                    let state_before = service.state().expect("state before invalid record");
                    let mut invalid = ConfigValues::new();
                    invalid.set_text("unknown_injected_key", "boom");
                    invalid.set_text("url", "https://user:secret@example.org/?tok=1");
                    let err = service
                        .record_published(GIT_REMOTE_KIND, &invalid, None)
                        .expect_err("invalid record_published must be rejected");
                    assert!(
                        matches!(err, PublishError::Config(ConfigError::UnknownField { .. })),
                        "seed={seed} step={step}: invalid record_published returned {err:?}"
                    );
                    assert_eq!(
                        service.state().expect("state after rejected record"),
                        state_before,
                        "seed={seed} step={step}: rejected record_published modified state.json"
                    );

                    // Corrupt state.json -> publish still succeeds with not_remembered=true
                    // and corrupt file is untouched; then restore saved bytes.
                    let state_file = root.path().join(PUBLISH_STATE_FILE);
                    let saved = std::fs::read(&state_file).ok();
                    std::fs::create_dir_all(state_file.parent().expect("parent")).expect("mkdir");
                    std::fs::write(&state_file, "{corrupt-walker").expect("corrupt state");
                    assert!(matches!(service.state(), Err(StateError::Corrupt(_))));
                    let values = make_git_values(Some(origin_bare.path()), "gh-pages", None, false);
                    let plan = service
                        .plan(GIT_REMOTE_KIND, &values, &Cancellation::new(), &NoProgress)
                        .expect("plan under corrupt state");
                    let receipt = service
                        .publish(&plan, &Cancellation::new(), &NoProgress)
                        .expect("publish under corrupt state");
                    assert!(receipt.not_remembered);
                    assert_eq!(
                        std::fs::read_to_string(&state_file).expect("corrupt preserved"),
                        "{corrupt-walker"
                    );
                    match saved {
                        Some(bytes) => std::fs::write(&state_file, bytes).expect("restore state"),
                        None => {
                            let _ = std::fs::remove_file(&state_file);
                        }
                    }
                    assert_state_restores_cleanly(&service, seed, step);
                }
            }

            // Final check: verify `.pica-site.toml` never corrupted across all steps.
            let session = WorkspaceSession::open(root.path(), WorkspaceConfig::default())
                .expect("final session");
            let vis = session.site_visibility().expect("valid .pica-site.toml");
            for f in &shadow.hidden_config_files {
                assert!(
                    vis.is_hidden(f),
                    "seed={seed}: {f} missing from {SITE_CONFIG_FILE}"
                );
            }
            for folder in &shadow.hidden_config_folders {
                assert!(
                    vis.is_hidden(&format!("{folder}/any.md")),
                    "seed={seed}: folder {folder} missing from {SITE_CONFIG_FILE}"
                );
            }
        }
    });
}

#[test]
fn concurrent_state_store_chaos_walker() {
    let root = tempfile::tempdir().expect("workspace");
    let workspace = root.path().join("工作区 🌱");
    std::fs::create_dir_all(&workspace).expect("mkdir");
    // Seed a legacy `.pica-publish.toml` so concurrent readers/writers race on migration too.
    std::fs::write(
        workspace.join(".pica-publish.toml"),
        "remote = \"/srv/legacy/site.git\"\nbranch = \"gh-pages\"\ntitle = \"Legacy\"\n\
         dark = false\nstrict = false\npublished_at = 123\n",
    )
    .expect("legacy");

    let threads = 4usize;
    let barrier = Arc::new(Barrier::new(threads));
    let handles: Vec<_> = (0..threads)
        .map(|tid| {
            let barrier = Arc::clone(&barrier);
            // Alternate spelling with `/.` to verify workspace lock canonicalization.
            let path: PathBuf = if tid % 2 == 0 {
                workspace.clone()
            } else {
                workspace.join(".")
            };
            std::thread::spawn(move || {
                let mut rng = Rng::new(0xC0C0_0000 + tid as u64);
                let store = StateStore::new(&path, WorkspaceConfig::default());
                let service = service_for(&path);
                let pinned_remote = format!("/srv/pinned-{tid}/site.git");

                barrier.wait();
                for step in 0..20 {
                    match rng.range(4) {
                        0 => {
                            let mut v = ConfigValues::new();
                            v.set_text("remote", &pinned_remote);
                            v.set_text("branch", "gh-pages");
                            v.set_text("title", format!("Pinned {tid} rev {step}"));
                            service
                                .record_published(
                                    GIT_REMOTE_KIND,
                                    &v,
                                    Some(format!("https://example.org/t{tid}/")),
                                )
                                .expect("record pinned");
                        }
                        1 => {
                            let mut v = ConfigValues::new();
                            v.set_text("remote", format!("/srv/ephemeral-{tid}-{step}/site.git"));
                            v.set_text("branch", "gh-pages");
                            let id = store
                                .update(|s| s.upsert(GIT_REMOTE_KIND, "ephemeral", &v))
                                .expect("upsert ephemeral");
                            if rng.coin() {
                                store.update(|s| s.remove(&id)).expect("remove ephemeral");
                            }
                        }
                        _ => {
                            let state = store.load().expect("concurrent load never corrupt");
                            let registry = Registry::builtin();
                            for rec in state.targets() {
                                registry
                                    .restore(&rec.kind, &rec.values)
                                    .expect("concurrent record restores cleanly");
                            }
                        }
                    }
                }
                // Guarantee every thread's final pinned record is present at the end.
                let mut v = ConfigValues::new();
                v.set_text("remote", &pinned_remote);
                v.set_text("branch", "gh-pages");
                v.set_text("title", format!("Pinned {tid} final"));
                service
                    .record_published(GIT_REMOTE_KIND, &v, None)
                    .expect("final pinned record");
            })
        })
        .collect();

    for handle in handles {
        handle.join().expect("thread finished without panic");
    }

    assert!(
        !workspace.join(".pica-publish.toml").exists(),
        "legacy record must be migrated and removed"
    );
    let final_state = StateStore::new(&workspace, WorkspaceConfig::default())
        .load()
        .expect("final state loads");
    assert!(
        final_state
            .targets()
            .iter()
            .any(|t| t.values.text("remote") == "/srv/legacy/site.git"),
        "legacy target was lost during concurrent startup"
    );
    for tid in 0..threads {
        let expected = format!("/srv/pinned-{tid}/site.git");
        assert!(
            final_state
                .targets()
                .iter()
                .any(|t| t.values.text("remote") == expected),
            "pinned target for thread {tid} was lost under concurrency"
        );
    }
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
