//! Multi-seed, coverage-guided fault-injection simulation walker for
//! `inbox/handoff`, `asset/vault`, and `media` probing.
//!
//! Actively hunts real bugs in:
//! - Cross-workspace & same-workspace note handoff (`Plan -> Commit -> Cleanup`)
//! - Content-addressed deduplication, provenance preservation, and shared-asset GC
//! - Deterministic fault injection & rollback at every `HandoffStage`
//! - `MediaProber`, `adjacent_images`, `sniff_image_header`, `scan_media_vault`, `gc_media_vault`
//! - Corrupt `ledger.json` immunity and zero-mutation preflight rejections

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use pica_workspace::{
    AssetImportMeta, AssetLedger, AssetOrigin, AssetStore, CollectDisposition, HandoffStage,
    ImportHooks, MANAGED_MEDIA_DIR, MEDIA_LEDGER_FILE, MediaProbeError, MediaProber,
    NoteHandoffOptions, TargetCollisionPolicy, WorkspaceConfig, WorkspaceError, WorkspaceSession,
    collect_scattered_media_with_progress, create_quick_note_file_at, gc_media_vault,
    handoff_note_to_workspace, handoff_note_to_workspace_with_hooks, list_inbox_notes,
    plan_media_collection, plan_note_handoff, scan_media_vault, sniff_image_header,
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

fn png_1x1(rgb: [u8; 3]) -> Vec<u8> {
    let mut img = image::RgbaImage::new(1, 1);
    img.put_pixel(0, 0, image::Rgba([rgb[0], rgb[1], rgb[2], 255]));
    let mut bytes = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut bytes);
    img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
    bytes
}

fn minimal_wav(payload_len: usize) -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend((36 + payload_len as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend([1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 1, 0, 8, 0]);
    out.extend(b"data");
    out.extend((payload_len as u32).to_le_bytes());
    out.extend(vec![0x80_u8; payload_len]);
    out
}

fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(body);
    out
}

fn minimal_mp4() -> Vec<u8> {
    let mut hdlr = vec![0_u8; 8];
    hdlr.extend(b"vide");
    hdlr.extend([0_u8; 12]);
    let mdia = mp4_box(b"mdia", &mp4_box(b"hdlr", &hdlr));
    [
        mp4_box(b"ftyp", b"isom\0\0\0\0isom"),
        mp4_box(b"moov", &mp4_box(b"trak", &mdia)),
    ]
    .concat()
}

fn minimal_pdf(tag: &str) -> Vec<u8> {
    format!("%PDF-1.4\n% {tag}\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF\n").into_bytes()
}

fn snapshot_tree_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    if !root.exists() {
        return out;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    out
}

fn extract_vault_links(markdown: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = markdown;
    while let Some(pos) = rest.find(".pica-assets/") {
        let tail = &rest[pos..];
        let end = tail
            .find([')', '"', '\'', '>', ' ', '\n', '\r', '?', '#'])
            .unwrap_or(tail.len());
        found.push(tail[..end].to_owned());
        rest = &tail[end..];
    }
    found
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum HandoffOp {
    CreateInboxNoteWithAssets,
    CommitHandoff,
    FaultInjectedHandoff,
    SameWorkspaceMove,
    CollectScatteredMedia,
    MediaProbeAndVaultScan,
}

impl HandoffOp {
    const ALL: [Self; 6] = [
        Self::CreateInboxNoteWithAssets,
        Self::CommitHandoff,
        Self::FaultInjectedHandoff,
        Self::SameWorkspaceMove,
        Self::CollectScatteredMedia,
        Self::MediaProbeAndVaultScan,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum HandoffIllegalProbe {
    MissingAttachment,
    EscapePath,
    CorruptPngAttachment,
    CrossWorkspaceNoteLink,
    CorruptTargetLedger,
    MediaProberInvalidTargets,
}

impl HandoffIllegalProbe {
    const ALL: [Self; 6] = [
        Self::MissingAttachment,
        Self::EscapePath,
        Self::CorruptPngAttachment,
        Self::CrossWorkspaceNoteLink,
        Self::CorruptTargetLedger,
        Self::MediaProberInvalidTargets,
    ];
}

#[derive(Clone)]
struct TrackedInboxNote {
    rel: String,
    vault_assets: Vec<String>,
    has_bom: bool,
    crlf: bool,
    has_code_fence_sentinel: bool,
}

const KEEP_ME_BYTES: &[u8] = b"# Existing Target Sentinel\r\nDo not touch.\r\n";
const CODE_SENTINEL: &str = "```md\n![do-not-rewrite](fake-local.png)\n```";
const REMOTE_URL: &str = "https://example.com/static/banner.png";

struct HandoffSim {
    _tmp: tempfile::TempDir,
    inbox: PathBuf,
    target: PathBuf,
    staging: PathBuf,
    outside_secret: PathBuf,
    target_sentinel_asset_rel: String,
    target_sentinel_asset_bytes: Vec<u8>,
    shared_inbox_asset_rel: String,
    shared_inbox_asset_dest: String,
    inbox_notes: Vec<TrackedInboxNote>,
    committed_targets: Vec<String>,
    note_seq: u32,
    fault_stage_cursor: usize,
    minute_ts: u64,
}

impl HandoffSim {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let inbox = tmp.path().join("inbox");
        let target = tmp.path().join("target");
        let staging = tmp.path().join("staging");
        fs::create_dir_all(&inbox).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&staging).unwrap();
        let outside_secret = tmp.path().join("outside-secret.txt");
        fs::write(&outside_secret, b"TOP SECRET").unwrap();

        // Seed target workspace sentinel note + pre-existing vault asset + gallery images.
        let keep_bytes = KEEP_ME_BYTES.to_vec();
        fs::write(target.join("keep-me.md"), &keep_bytes).unwrap();
        fs::create_dir_all(target.join("gallery")).unwrap();
        fs::write(target.join("gallery/01-a.png"), png_1x1([10, 20, 30])).unwrap();
        fs::write(target.join("gallery/02-b.png"), png_1x1([40, 50, 60])).unwrap();
        fs::write(target.join("gallery/03-c.png"), png_1x1([70, 80, 90])).unwrap();
        fs::write(target.join("gallery/bad.png"), b"not-a-png").unwrap();

        let target_ws =
            WorkspaceSession::open_unwatched(&target, WorkspaceConfig::default()).unwrap();
        let target_store = AssetStore::new(target_ws.root(), MANAGED_MEDIA_DIR).unwrap();
        let keep_wp = target_ws.resolve("keep-me.md").unwrap();
        let sentinel_bytes = png_1x1([200, 10, 20]);
        let sentinel_imported = target_store
            .import_bytes_with_meta(
                &keep_wp,
                &sentinel_bytes,
                &AssetImportMeta {
                    origin: AssetOrigin::Clipboard,
                    original_name: Some("preexisting-target.png".into()),
                },
            )
            .unwrap();
        // Reference the pre-existing asset from keep-me.md so GC never flags it!
        let keep_with_ref = format!(
            "# Existing Target Sentinel\r\n![pre]({})\r\n",
            sentinel_imported.destination
        );
        fs::write(target.join("keep-me.md"), keep_with_ref.as_bytes()).unwrap();

        // Seed one shared asset inside inbox vault so multiple notes can reference it.
        let inbox_ws =
            WorkspaceSession::open_unwatched(&inbox, WorkspaceConfig::default()).unwrap();
        let inbox_store = AssetStore::new(inbox_ws.root(), MANAGED_MEDIA_DIR).unwrap();
        let seed_note = create_quick_note_file_at(&inbox, 1_797_000_000).unwrap();
        let seed_wp = inbox_ws.resolve(&seed_note.rel_path).unwrap();
        let shared = inbox_store
            .import_bytes_with_meta(
                &seed_wp,
                &png_1x1([33, 66, 99]),
                &AssetImportMeta {
                    origin: AssetOrigin::FilePicker,
                    original_name: Some("shared-inbox.png".into()),
                },
            )
            .unwrap();
        fs::write(
            &seed_note.abs_path,
            format!("# Seed Shared\n\n![shared]({})\n", shared.destination),
        )
        .unwrap();

        let seed_tracked = TrackedInboxNote {
            rel: seed_note.rel_path,
            vault_assets: vec![shared.path.as_str().to_owned()],
            has_bom: false,
            crlf: false,
            has_code_fence_sentinel: false,
        };

        Self {
            _tmp: tmp,
            inbox,
            target,
            staging,
            outside_secret,
            target_sentinel_asset_rel: sentinel_imported.path.as_str().to_owned(),
            target_sentinel_asset_bytes: sentinel_bytes,
            shared_inbox_asset_rel: shared.path.as_str().to_owned(),
            shared_inbox_asset_dest: shared.destination,
            inbox_notes: vec![seed_tracked],
            committed_targets: vec!["keep-me.md".to_owned()],
            note_seq: 1,
            fault_stage_cursor: 0,
            minute_ts: 1_797_000_060,
        }
    }

    fn fingerprint(&self) -> String {
        format!(
            "in={}|out={}|fault={}",
            self.inbox_notes.len().min(4),
            self.committed_targets.len().min(4),
            self.fault_stage_cursor % 5,
        )
    }

    fn create_inbox_note(&mut self, rng: &mut SplitMix64) -> Result<(), String> {
        self.note_seq += 1;
        if rng.chance_percent(50) {
            self.minute_ts += 60;
        }
        let created = create_quick_note_file_at(&self.inbox, self.minute_ts)
            .map_err(|e| format!("create_quick_note_file_at failed: {e}"))?;

        let inbox_ws =
            WorkspaceSession::open_unwatched(&self.inbox, WorkspaceConfig::default()).unwrap();
        let inbox_store = AssetStore::new(inbox_ws.root(), MANAGED_MEDIA_DIR).unwrap();
        let note_wp = inbox_ws.resolve(&created.rel_path).unwrap();

        let mut vault_assets = Vec::new();
        let mut lines = Vec::new();
        lines.push(format!("# 随手记 {} 🙂", self.note_seq));
        lines.push(String::new());

        // 1. Unique or deduplicated PNG in inbox vault.
        let rgb = if rng.chance_percent(35) {
            // Deliberately collide content with pre-existing target asset to exercise target dedup!
            [200, 10, 20]
        } else {
            [
                (self.note_seq.wrapping_mul(37) & 0xff) as u8,
                (self.note_seq.wrapping_mul(73) & 0xff) as u8,
                (self.note_seq.wrapping_mul(113) & 0xff) as u8,
            ]
        };
        let img = inbox_store
            .import_bytes_with_meta(
                &note_wp,
                &png_1x1(rgb),
                &AssetImportMeta {
                    origin: AssetOrigin::Clipboard,
                    original_name: Some(format!("shot-{}.png", self.note_seq)),
                },
            )
            .map_err(|e| format!("import_bytes_with_meta failed: {e}"))?;
        vault_assets.push(img.path.as_str().to_owned());
        lines.push(format!(
            "![图 {}]({}?w=320#img)",
            self.note_seq, img.destination
        ));
        lines.push(String::new());

        // 2. Optionally attach shared inbox asset to stress shared-reference GC safety.
        if rng.chance_percent(50) && self.inbox.join(&self.shared_inbox_asset_rel).is_file() {
            vault_assets.push(self.shared_inbox_asset_rel.clone());
            lines.push(format!(
                "<img src=\"{}\" alt=\"shared\" />",
                self.shared_inbox_asset_dest
            ));
            lines.push(String::new());
        }

        // 3. Attach one extra media/file kind (WAV / MP4 / PDF / loose CJK PNG).
        match rng.gen_range(4) {
            0 => {
                let p = self.staging.join(format!("clip-{}.wav", self.note_seq));
                fs::write(&p, minimal_wav(16 + (self.note_seq as usize % 32))).unwrap();
                let att = inbox_store
                    .import_attachment_with_meta(
                        &note_wp,
                        &p,
                        ImportHooks::default(),
                        &AssetImportMeta {
                            origin: AssetOrigin::FileDrop,
                            original_name: Some(format!("voice-{}.wav", self.note_seq)),
                        },
                    )
                    .map_err(|e| format!("import wav failed: {e}"))?;
                vault_assets.push(att.path.as_str().to_owned());
                lines.push(format!("[audio]({})", att.destination));
            }
            1 => {
                let p = self.staging.join(format!("vid-{}.mp4", self.note_seq));
                fs::write(&p, minimal_mp4()).unwrap();
                let att = inbox_store
                    .import_attachment_with_meta(
                        &note_wp,
                        &p,
                        ImportHooks::default(),
                        &AssetImportMeta {
                            origin: AssetOrigin::FilePicker,
                            original_name: Some(format!("demo-{}.mp4", self.note_seq)),
                        },
                    )
                    .map_err(|e| format!("import mp4 failed: {e}"))?;
                vault_assets.push(att.path.as_str().to_owned());
                lines.push(format!("<video src=\"{}\"></video>", att.destination));
            }
            2 => {
                let p = self.staging.join(format!("spec-{}.pdf", self.note_seq));
                fs::write(&p, minimal_pdf(&format!("v{}", self.note_seq))).unwrap();
                let att = inbox_store
                    .import_attachment_with_meta(
                        &note_wp,
                        &p,
                        ImportHooks::default(),
                        &AssetImportMeta {
                            origin: AssetOrigin::FileDrop,
                            original_name: Some(format!("spec-{}.pdf", self.note_seq)),
                        },
                    )
                    .map_err(|e| format!("import pdf failed: {e}"))?;
                vault_assets.push(att.path.as_str().to_owned());
                lines.push("See [spec][ref-pdf]".to_owned());
                lines.push(String::new());
                lines.push(format!("[ref-pdf]: {}", att.destination));
            }
            _ => {
                let loose_name = format!("附件 (1) 图 {}.png", self.note_seq);
                fs::write(
                    self.inbox.join(&loose_name),
                    png_1x1([12, 34, (self.note_seq % 200) as u8]),
                )
                .unwrap();
                lines.push(format!("![loose](<{loose_name}>)"));
            }
        }
        lines.push(String::new());

        // 4. Add code fence sentinel, inline code, remote URL, and self-link.
        lines.push(CODE_SENTINEL.to_owned());
        lines.push(format!(
            "Inline `![skip](nope.png)` and ![remote]({REMOTE_URL})"
        ));
        lines.push(format!("Self [top]({}#top)", created.rel_path));

        let crlf = rng.chance_percent(50);
        let has_bom = rng.chance_percent(40);
        let sep = if crlf { "\r\n" } else { "\n" };
        let body = lines.join(sep) + sep;
        let mut bytes = Vec::new();
        if has_bom {
            bytes.extend_from_slice(b"\xEF\xBB\xBF");
        }
        bytes.extend_from_slice(body.as_bytes());
        fs::write(&created.abs_path, &bytes).unwrap();

        self.inbox_notes.push(TrackedInboxNote {
            rel: created.rel_path,
            vault_assets,
            has_bom,
            crlf,
            has_code_fence_sentinel: true,
        });
        Ok(())
    }

    fn build_options(
        &self,
        note: &TrackedInboxNote,
        rng: &mut SplitMix64,
        force_auto_suffix: bool,
    ) -> NoteHandoffOptions {
        let target_dirs = ["", "archive", "笔记/子目录"];
        let target_dir = target_dirs[rng.gen_range(target_dirs.len())].to_owned();
        let desired_filename = if rng.chance_percent(30) {
            "keep-me.md".to_owned() // deliberate collision
        } else {
            format!("移入 笔记 {}.md", self.note_seq % 5)
        };
        let collision_policy = if force_auto_suffix || rng.chance_percent(75) {
            TargetCollisionPolicy::AutoSuffix
        } else {
            TargetCollisionPolicy::FailIfExists
        };
        let markdown_override = if rng.chance_percent(25) {
            let disk_text = fs::read_to_string(self.inbox.join(&note.rel)).unwrap();
            let sep = if note.crlf { "\r\n" } else { "\n" };
            Some(format!(
                "{disk_text}Unsaved override note #{}{sep}",
                self.note_seq
            ))
        } else {
            None
        };
        NoteHandoffOptions {
            source_root: self.inbox.clone(),
            source_rel: note.rel.clone(),
            markdown_override,
            target_root: self.target.clone(),
            target_dir,
            desired_filename,
            collision_policy,
            remove_source: rng.chance_percent(70),
            clean_source_vault: rng.chance_percent(80),
        }
    }

    fn commit_handoff(&mut self, rng: &mut SplitMix64) -> Result<(), String> {
        if self.inbox_notes.is_empty() {
            return self.create_inbox_note(rng);
        }
        let idx = rng.gen_range(self.inbox_notes.len());
        let note = self.inbox_notes[idx].clone();
        let opts = self.build_options(&note, rng, false);

        let target_candidate = if opts.target_dir.is_empty() {
            opts.desired_filename.clone()
        } else {
            format!("{}/{}", opts.target_dir, opts.desired_filename)
        };
        let exact_exists = self.target.join(&target_candidate).exists();

        match plan_note_handoff(&opts) {
            Ok(plan) => {
                if !plan.is_ready() {
                    return Err(format!(
                        "valid inbox note {} blocked in preflight: {:?}",
                        note.rel, plan.blocking_issues
                    ));
                }
            }
            Err(WorkspaceError::AlreadyExists { .. })
                if opts.collision_policy == TargetCollisionPolicy::FailIfExists && exact_exists =>
            {
                return Ok(());
            }
            Err(e) => return Err(format!("plan_note_handoff failed: {e}")),
        }

        match handoff_note_to_workspace(&opts) {
            Ok(report) => {
                if opts.collision_policy == TargetCollisionPolicy::FailIfExists && exact_exists {
                    return Err("FailIfExists overwrote existing target note!".into());
                }
                let raw = fs::read(&report.target_abs_path).unwrap();
                if note.has_bom && !raw.starts_with(b"\xEF\xBB\xBF") {
                    return Err("handoff dropped UTF-8 BOM!".into());
                }
                let text = String::from_utf8(raw).map_err(|e| format!("non-UTF8 target: {e}"))?;
                if note.crlf && !text.contains("\r\n") {
                    return Err("handoff lost CRLF line endings!".into());
                }
                if note.has_code_fence_sentinel && !text.contains("fake-local.png") {
                    return Err("handoff mutated fenced code block!".into());
                }
                if note.has_code_fence_sentinel && !text.contains(REMOTE_URL) {
                    return Err("handoff mutated remote URL!".into());
                }
                for vault_rel in extract_vault_links(&text) {
                    if !self.target.join(&vault_rel).is_file() {
                        return Err(format!(
                            "broken rewritten link {vault_rel} in {}",
                            report.target_rel_path
                        ));
                    }
                }
                self.committed_targets.push(report.target_rel_path);
                if opts.remove_source {
                    if self.inbox.join(&note.rel).exists() {
                        return Err("remove_source=true left source note behind!".into());
                    }
                    self.inbox_notes.remove(idx);
                }
            }
            Err(WorkspaceError::AlreadyExists { .. }) => {
                if opts.collision_policy != TargetCollisionPolicy::FailIfExists || !exact_exists {
                    return Err("unexpected AlreadyExists on handoff".into());
                }
            }
            Err(err) => return Err(format!("handoff_note_to_workspace failed: {err}")),
        }
        Ok(())
    }

    fn fault_injected_handoff(&mut self, rng: &mut SplitMix64) -> Result<(), String> {
        if self.inbox_notes.is_empty() {
            return self.create_inbox_note(rng);
        }
        let idx = rng.gen_range(self.inbox_notes.len());
        let note = self.inbox_notes[idx].clone();
        let mut opts = self.build_options(&note, rng, true);
        opts.remove_source = true;
        opts.clean_source_vault = true;

        let stage_kind = self.fault_stage_cursor % 5;
        self.fault_stage_cursor += 1;

        let target_before = snapshot_tree_files(&self.target);
        let fired = AtomicBool::new(false);
        let hook = |stage: &HandoffStage| -> Result<(), std::io::Error> {
            let should_fail = matches!(
                (stage_kind, stage),
                (0, HandoffStage::CopyAsset { .. })
                    | (1, HandoffStage::CommitLedger)
                    | (2, HandoffStage::CommitTargetNote { .. })
                    | (3, HandoffStage::DeleteSourceNote)
                    | (4, HandoffStage::CleanupSourceOrphans)
            );
            if should_fail {
                fired.store(true, Ordering::SeqCst);
                return Err(std::io::Error::other(format!(
                    "injected fault at {stage:?}"
                )));
            }
            Ok(())
        };

        let res = handoff_note_to_workspace_with_hooks(&opts, Some(&hook));
        let did_fire = fired.load(Ordering::SeqCst);

        if stage_kind <= 2 {
            // Pre-commit stages: if fault fired, MUST fail and MUST NOT leave orphaned new files or damage existing ones!
            if did_fire {
                if res.is_ok() {
                    return Err(format!(
                        "pre-commit fault stage_kind={stage_kind} unexpectedly succeeded!"
                    ));
                }
                if !self.inbox.join(&note.rel).is_file() {
                    return Err("pre-commit fault deleted source inbox note!".into());
                }
                let target_after = snapshot_tree_files(&self.target);
                // Every file that existed before MUST still exist with identical bytes (except possibly ledger formatting if untouched).
                for (rel, bytes) in &target_before {
                    if rel.ends_with(MEDIA_LEDGER_FILE) {
                        continue;
                    }
                    if target_after.get(rel) != Some(bytes) {
                        return Err(format!(
                            "pre-commit rollback altered/deleted pre-existing target file {rel}!"
                        ));
                    }
                }
                // Zero brand-new notes or assets may survive rollback!
                for rel in target_after.keys() {
                    if !target_before.contains_key(rel) && !rel.ends_with(MEDIA_LEDGER_FILE) {
                        return Err(format!(
                            "pre-commit rollback leaked new target file {rel} after stage_kind={stage_kind}!"
                        ));
                    }
                }
            } else if let Ok(report) = res {
                // Stage was skipped (e.g., CopyAsset when all assets deduped); update shadow cleanly.
                self.committed_targets.push(report.target_rel_path);
                if report.removed_source {
                    self.inbox_notes.remove(idx);
                }
            }
        } else {
            // Post-commit stages: target commit already succeeded; MUST return Ok with explicit warning when fault fired!
            let report = res.map_err(|e| format!("post-commit fault failed target commit: {e}"))?;
            if did_fire && report.source_cleanup_warning.is_none() {
                return Err(format!(
                    "post-commit fault stage_kind={stage_kind} silently swallowed warning!"
                ));
            }
            if !report.target_abs_path.is_file() {
                return Err("post-commit fault lost committed target note!".into());
            }
            self.committed_targets.push(report.target_rel_path);
            if report.removed_source {
                self.inbox_notes.remove(idx);
            }
        }
        Ok(())
    }

    fn same_workspace_move(&mut self, rng: &mut SplitMix64) -> Result<(), String> {
        let candidates: Vec<usize> = self
            .committed_targets
            .iter()
            .enumerate()
            .filter_map(|(i, rel)| (rel != "keep-me.md").then_some(i))
            .collect();
        if candidates.is_empty() {
            return Ok(());
        }
        let pick_idx = candidates[rng.gen_range(candidates.len())];
        let src_rel = self.committed_targets[pick_idx].clone();
        let target_dirs = ["moved", "archive/sub", ""];
        let opts = NoteHandoffOptions {
            source_root: self.target.clone(),
            source_rel: src_rel.clone(),
            markdown_override: None,
            target_root: self.target.clone(),
            target_dir: target_dirs[rng.gen_range(target_dirs.len())].to_owned(),
            desired_filename: format!("refiled-{}.md", self.note_seq),
            collision_policy: TargetCollisionPolicy::AutoSuffix,
            remove_source: true,
            clean_source_vault: false,
        };
        let report = handoff_note_to_workspace(&opts)
            .map_err(|e| format!("same-workspace handoff of {src_rel} failed: {e}"))?;
        let text = fs::read_to_string(&report.target_abs_path).unwrap();
        for vault_rel in extract_vault_links(&text) {
            if !self.target.join(&vault_rel).is_file() {
                return Err(format!(
                    "same-workspace move broke vault link {vault_rel} in {}",
                    report.target_rel_path
                ));
            }
        }
        self.committed_targets[pick_idx] = report.target_rel_path;
        Ok(())
    }

    fn collect_scattered_media_step(&mut self, rng: &mut SplitMix64) -> Result<(), String> {
        self.note_seq += 1;
        let sub = self.target.join("scattered");
        fs::create_dir_all(&sub).unwrap();
        let img_name = format!("散落 (1) 图 {}.png", self.note_seq);
        let wav_name = format!("语音 {}.wav", self.note_seq);
        fs::write(
            sub.join(&img_name),
            png_1x1([(self.note_seq % 250) as u8, 88, 177]),
        )
        .unwrap();
        fs::write(sub.join(&wav_name), minimal_wav(24)).unwrap();

        let note_rel = format!("scattered/note-{}.md", self.note_seq);
        let note_md = format!(
            "# Scattered {}\r\n\r\n![img](<{img_name}>)\r\n\r\n[aud](<{wav_name}>)\r\n\r\n{CODE_SENTINEL}\r\n",
            self.note_seq
        );
        fs::write(self.target.join(&note_rel), note_md.as_bytes()).unwrap();

        let ws =
            WorkspaceSession::open_unwatched(&self.target, WorkspaceConfig::default()).unwrap();
        let plan = plan_media_collection(&self.target, ws.config(), MANAGED_MEDIA_DIR, &[])
            .map_err(|e| format!("plan_media_collection failed: {e}"))?;
        if plan.is_empty() {
            return Err("plan_media_collection missed newly written scattered media!".into());
        }
        let disp = if rng.chance_percent(60) {
            CollectDisposition::RemoveOriginals
        } else {
            CollectDisposition::KeepOriginals
        };
        let last_bits = std::sync::atomic::AtomicU32::new(0.0f32.to_bits());
        let report = collect_scattered_media_with_progress(
            &self.target,
            ws.config(),
            MANAGED_MEDIA_DIR,
            &[],
            disp,
            false,
            |prog| {
                let f = prog.fraction();
                assert!(
                    (0.0..=1.0).contains(&f),
                    "progress fraction out of range: {f}"
                );
                let prev = f32::from_bits(last_bits.load(Ordering::SeqCst));
                if f > prev {
                    last_bits.store(f.to_bits(), Ordering::SeqCst);
                }
            },
        )
        .map_err(|e| format!("collect_scattered_media_with_progress failed: {e}"))?;
        if report.rewritten_notes == 0 {
            return Err("collect_scattered_media rewrote 0 notes!".into());
        }
        let rewritten = fs::read_to_string(self.target.join(&note_rel)).unwrap();
        if !rewritten.contains("fake-local.png") {
            return Err("collect_scattered_media mutated fenced code block!".into());
        }
        for vault_rel in extract_vault_links(&rewritten) {
            if !self.target.join(&vault_rel).is_file() {
                return Err(format!(
                    "collect_scattered_media produced broken link {vault_rel} in {note_rel}"
                ));
            }
        }
        self.committed_targets.push(note_rel);
        Ok(())
    }

    fn media_probe_and_vault_scan(&mut self) -> Result<(), String> {
        let ws =
            WorkspaceSession::open_unwatched(&self.target, WorkspaceConfig::default()).unwrap();
        let prober = ws.media_prober();
        let img_b = ws.resolve("gallery/02-b.png").unwrap();
        let probed = prober
            .probe(&img_b)
            .map_err(|e| format!("probe gallery/02-b.png failed: {e}"))?;
        assert_eq!(probed.probe.raster_size, Some([1, 1]));
        let [prev, next] = prober.adjacent_images(&img_b);
        assert_eq!(prev.as_ref().map(|p| p.as_str()), Some("gallery/01-a.png"));
        assert_eq!(next.as_ref().map(|p| p.as_str()), Some("gallery/03-c.png"));

        let sentinel_abs = self.target.join(&self.target_sentinel_asset_rel);
        let probed_sentinel = prober
            .probe_path(&sentinel_abs)
            .map_err(|e| format!("probe_path managed sentinel failed: {e}"))?;
        assert_eq!(probed_sentinel.probe.raster_size, Some([1, 1]));
        let (mime, dims) = sniff_image_header(&self.target_sentinel_asset_bytes, &sentinel_abs);
        assert_eq!(mime, Some("image/png"));
        assert_eq!(dims, Some((1, 1)));

        let scan = scan_media_vault(&self.target, ws.config(), MANAGED_MEDIA_DIR, &[])
            .map_err(|e| format!("scan_media_vault failed: {e}"))?;
        if scan.referenced_assets == 0 {
            return Err("scan_media_vault found 0 referenced assets!".into());
        }
        let dry_gc = gc_media_vault(&self.target, ws.config(), MANAGED_MEDIA_DIR, &[], 0, true)
            .map_err(|e| format!("dry-run gc_media_vault failed: {e}"))?;
        assert!(dry_gc.dry_run);
        if dry_gc
            .removed_paths
            .iter()
            .any(|p| p == &self.target_sentinel_asset_rel)
        {
            return Err("gc_media_vault falsely marked referenced sentinel as orphan!".into());
        }

        let listed =
            list_inbox_notes(&self.inbox).map_err(|e| format!("list_inbox_notes failed: {e}"))?;
        let listed_rels: BTreeSet<&str> = listed.iter().map(|n| n.rel_path.as_str()).collect();
        for note in &self.inbox_notes {
            if !listed_rels.contains(note.rel.as_str()) {
                return Err(format!("list_inbox_notes missed live note {}", note.rel));
            }
        }
        Ok(())
    }

    fn apply_illegal_probe(&mut self, probe: HandoffIllegalProbe) -> Result<(), String> {
        let target_before = snapshot_tree_files(&self.target);
        match probe {
            HandoffIllegalProbe::MissingAttachment => {
                let p = self.inbox.join("_probe_missing.md");
                fs::write(&p, b"![gone](does-not-exist.png)\n").unwrap();
                let opts = NoteHandoffOptions {
                    source_root: self.inbox.clone(),
                    source_rel: "_probe_missing.md".into(),
                    markdown_override: None,
                    target_root: self.target.clone(),
                    target_dir: String::new(),
                    desired_filename: "_probe_missing.md".into(),
                    collision_policy: TargetCollisionPolicy::AutoSuffix,
                    remove_source: true,
                    clean_source_vault: true,
                };
                assert!(!plan_note_handoff(&opts).unwrap().is_ready());
                assert!(handoff_note_to_workspace(&opts).is_err());
                let _ = fs::remove_file(&p);
            }
            HandoffIllegalProbe::EscapePath => {
                let p = self.inbox.join("_probe_escape.md");
                fs::write(&p, b"[leak](../outside-secret.txt)\n").unwrap();
                let opts = NoteHandoffOptions {
                    source_root: self.inbox.clone(),
                    source_rel: "_probe_escape.md".into(),
                    markdown_override: None,
                    target_root: self.target.clone(),
                    target_dir: String::new(),
                    desired_filename: "_probe_escape.md".into(),
                    collision_policy: TargetCollisionPolicy::AutoSuffix,
                    remove_source: true,
                    clean_source_vault: true,
                };
                assert!(!plan_note_handoff(&opts).unwrap().is_ready());
                assert!(matches!(
                    handoff_note_to_workspace(&opts),
                    Err(WorkspaceError::OutsideWorkspace { .. })
                ));
                let _ = fs::remove_file(&p);
            }
            HandoffIllegalProbe::CorruptPngAttachment => {
                let bad_png = self.inbox.join("_probe_bad.png");
                let p = self.inbox.join("_probe_corrupt.md");
                fs::write(&bad_png, b"not png bytes").unwrap();
                fs::write(&p, b"![bad](_probe_bad.png)\n").unwrap();
                let opts = NoteHandoffOptions {
                    source_root: self.inbox.clone(),
                    source_rel: "_probe_corrupt.md".into(),
                    markdown_override: None,
                    target_root: self.target.clone(),
                    target_dir: String::new(),
                    desired_filename: "_probe_corrupt.md".into(),
                    collision_policy: TargetCollisionPolicy::AutoSuffix,
                    remove_source: true,
                    clean_source_vault: true,
                };
                assert!(!plan_note_handoff(&opts).unwrap().is_ready());
                assert!(handoff_note_to_workspace(&opts).is_err());
                let _ = fs::remove_file(&p);
                let _ = fs::remove_file(&bad_png);
            }
            HandoffIllegalProbe::CrossWorkspaceNoteLink => {
                let peer = self.inbox.join("_probe_peer.md");
                let p = self.inbox.join("_probe_link.md");
                fs::write(&peer, b"# Peer\n").unwrap();
                fs::write(&p, b"See [peer](_probe_peer.md)\n").unwrap();
                let opts = NoteHandoffOptions {
                    source_root: self.inbox.clone(),
                    source_rel: "_probe_link.md".into(),
                    markdown_override: None,
                    target_root: self.target.clone(),
                    target_dir: String::new(),
                    desired_filename: "_probe_link.md".into(),
                    collision_policy: TargetCollisionPolicy::AutoSuffix,
                    remove_source: true,
                    clean_source_vault: true,
                };
                assert!(!plan_note_handoff(&opts).unwrap().is_ready());
                assert!(handoff_note_to_workspace(&opts).is_err());
                let _ = fs::remove_file(&p);
                let _ = fs::remove_file(&peer);
            }
            HandoffIllegalProbe::CorruptTargetLedger => {
                if let Some(note) = self.inbox_notes.first().cloned() {
                    let ledger_path = self.target.join(MANAGED_MEDIA_DIR).join(MEDIA_LEDGER_FILE);
                    let saved = fs::read(&ledger_path).unwrap();
                    let corrupt = b"{corrupt ledger must survive";
                    fs::write(&ledger_path, corrupt).unwrap();
                    let opts = NoteHandoffOptions {
                        source_root: self.inbox.clone(),
                        source_rel: note.rel,
                        markdown_override: None,
                        target_root: self.target.clone(),
                        target_dir: String::new(),
                        desired_filename: "corrupt-ledger-try.md".into(),
                        collision_policy: TargetCollisionPolicy::AutoSuffix,
                        remove_source: false,
                        clean_source_vault: false,
                    };
                    assert!(handoff_note_to_workspace(&opts).is_err());
                    if fs::read(&ledger_path).unwrap() != corrupt {
                        return Err("handoff overwrote corrupt target ledger.json!".into());
                    }
                    fs::write(&ledger_path, saved).unwrap();
                }
            }
            HandoffIllegalProbe::MediaProberInvalidTargets => {
                let prober = MediaProber::new(
                    fs::canonicalize(&self.target).unwrap(),
                    WorkspaceConfig::default(),
                );
                assert_eq!(
                    prober.probe_path(&self.outside_secret).unwrap_err(),
                    MediaProbeError::Unsafe
                );
                assert_eq!(
                    prober
                        .probe_path(&self.target.join("gallery/bad.png"))
                        .unwrap_err(),
                    MediaProbeError::Unrecognised
                );
                assert_eq!(
                    prober.probe_path(&self.target.join("gallery")).unwrap_err(),
                    MediaProbeError::NotAFile
                );
                assert_eq!(
                    prober
                        .probe_path(&self.target.join("gallery/missing.png"))
                        .unwrap_err(),
                    MediaProbeError::Missing
                );
            }
        }
        let target_after = snapshot_tree_files(&self.target);
        if target_after != target_before {
            return Err(format!("illegal probe {probe:?} mutated target workspace!"));
        }
        Ok(())
    }

    fn assert_invariants(&self) -> Result<(), String> {
        // 1. Pre-existing target sentinel note & asset bytes intact.
        if !self.target.join("keep-me.md").is_file() {
            return Err("keep-me.md disappeared!".into());
        }
        if fs::read(self.target.join(&self.target_sentinel_asset_rel)).unwrap()
            != self.target_sentinel_asset_bytes
        {
            return Err("pre-existing target sentinel asset mutated!".into());
        }
        // 2. Every remaining inbox note still has all its tracked inbox vault assets on disk.
        for note in &self.inbox_notes {
            if !self.inbox.join(&note.rel).is_file() {
                return Err(format!("tracked inbox note {} vanished!", note.rel));
            }
            for asset_rel in &note.vault_assets {
                if !self.inbox.join(asset_rel).is_file() {
                    return Err(format!(
                        "shared/referenced inbox asset {asset_rel} deleted while still used by {}!",
                        note.rel
                    ));
                }
            }
        }
        // 3. Every committed target note has zero broken vault links.
        for rel in &self.committed_targets {
            let abs = self.target.join(rel);
            if !abs.is_file() {
                return Err(format!("committed target note {rel} disappeared!"));
            }
            let text = fs::read_to_string(&abs).unwrap();
            for vault_rel in extract_vault_links(&text) {
                if !self.target.join(&vault_rel).is_file() {
                    return Err(format!("committed note {rel} has broken link {vault_rel}"));
                }
            }
        }
        // 4. Target ledger is valid and every ledger row points to an existing asset file.
        let target_vault = self.target.join(MANAGED_MEDIA_DIR);
        let ledger = AssetLedger::load(&target_vault);
        for row in ledger.entries.values() {
            if !self.target.join(&row.relative_path).is_file() {
                return Err(format!(
                    "target ledger references missing file {}",
                    row.relative_path
                ));
            }
        }
        Ok(())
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

#[test]
fn multi_seed_handoff_media_fault_simulation_preserves_rollback_dedup_and_zero_broken_links() {
    let mut op_hits: BTreeMap<HandoffOp, usize> = BTreeMap::new();
    let mut probe_hits: BTreeMap<HandoffIllegalProbe, usize> = BTreeMap::new();

    for seed in [0x4A1D_0001u64, 0x4A1D_0002u64, 0x4A1D_0003u64] {
        let mut sim = HandoffSim::new();
        let mut rng = SplitMix64::new(seed);
        let mut fp_op_hits: BTreeMap<(String, HandoffOp), usize> = BTreeMap::new();

        for step in 0..90 {
            let fp = sim.fingerprint();
            if rng.chance_percent(15) {
                let weights: Vec<usize> = HandoffIllegalProbe::ALL
                    .iter()
                    .map(|p| novelty_weight(*probe_hits.get(p).unwrap_or(&0)))
                    .collect();
                let probe = HandoffIllegalProbe::ALL[pick_weighted(&weights, &mut rng)];
                *probe_hits.entry(probe).or_insert(0) += 1;
                sim.apply_illegal_probe(probe).unwrap_or_else(|err| {
                    panic!("seed={seed:#x} step={step} illegal {probe:?}: {err}");
                });
            } else {
                let weights: Vec<usize> = HandoffOp::ALL
                    .iter()
                    .map(|&op| {
                        let g = *op_hits.get(&op).unwrap_or(&0);
                        let l = *fp_op_hits.get(&(fp.clone(), op)).unwrap_or(&0);
                        novelty_weight(g).max(novelty_weight(l))
                    })
                    .collect();
                let op = HandoffOp::ALL[pick_weighted(&weights, &mut rng)];
                *op_hits.entry(op).or_insert(0) += 1;
                *fp_op_hits.entry((fp, op)).or_insert(0) += 1;
                let res = match op {
                    HandoffOp::CreateInboxNoteWithAssets => sim.create_inbox_note(&mut rng),
                    HandoffOp::CommitHandoff => sim.commit_handoff(&mut rng),
                    HandoffOp::FaultInjectedHandoff => sim.fault_injected_handoff(&mut rng),
                    HandoffOp::SameWorkspaceMove => sim.same_workspace_move(&mut rng),
                    HandoffOp::CollectScatteredMedia => sim.collect_scattered_media_step(&mut rng),
                    HandoffOp::MediaProbeAndVaultScan => sim.media_probe_and_vault_scan(),
                };
                res.unwrap_or_else(|err| {
                    panic!("seed={seed:#x} step={step} op={op:?}: {err}");
                });
            }
            sim.assert_invariants().unwrap_or_else(|err| {
                panic!("seed={seed:#x} step={step} invariant failed: {err}");
            });
        }
    }

    assert_eq!(op_hits.len(), HandoffOp::ALL.len());
    assert_eq!(probe_hits.len(), HandoffIllegalProbe::ALL.len());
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
