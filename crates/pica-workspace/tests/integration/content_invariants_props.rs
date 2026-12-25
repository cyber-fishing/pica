//! Workspace content-invariant randomized property tests (`#624`):
//!
//! - Rule 4 (`#622`): multi-file `safe_workspace_fix_edits` converges cleanly
//!   without overlapping-edit conflicts on short table rows with trailing spaces.
//! - Rule 5 (`#623`): randomized note, image, video, and directory renames
//!   preserve every Markdown and HTML (`<img src>`, `<a href>`, `<video src poster>`)
//!   link target and suffix, leaving code blocks/spans/comments untouched and
//!   emitting zero `VMD203` errors.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::Timestamp;
use pica_buffer::Transaction;
use pica_markdown::DiagnosticCode;
use pica_workspace::{WorkspaceConfig, WorkspacePath, WorkspaceSession, safe_workspace_fix_edits};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x6230_2026_1225_0005)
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
}

fn parse_u64_env(name: &str) -> Option<u64> {
    let raw = std::env::var(name).ok()?;
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u64>().ok()
    }
}

fn seed_config(default_base: u64, default_count: usize) -> (u64, usize) {
    let base = parse_u64_env("PICA_SEED").unwrap_or(default_base);
    let count = std::env::var("PICA_TEST_SEEDS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default_count);
    (base, count)
}

#[derive(Clone)]
struct TrackedFile {
    id: &'static str,
    path: WorkspacePath,
}

fn rebase_all(files: &mut [TrackedFile], from: &WorkspacePath, to: &WorkspacePath) {
    for f in files {
        if let Some(updated) = f.path.rebase(from, to) {
            f.path = updated;
        }
    }
}

fn rel_encoded(from: &WorkspacePath, to: &WorkspacePath) -> String {
    pica_workspace::uri::encode_markdown_path(&from.relative_path_to(Some(to)))
}

#[test]
fn prop_rename_preserves_markdown_and_html_link_targets() {
    let (base, count) = seed_config(0x623_0001, 10);
    let png = b"\x89PNG\r\n\x1a\n";

    for i in 0..count {
        let seed = base.wrapping_add(i as u64);
        let mut rng = Rng::new(seed);
        let root = tempfile::tempdir().unwrap();
        let dir_names = ["docs", "notes", "assets", "archive", "目录 空间"];

        std::fs::create_dir_all(root.path().join("docs/sub")).unwrap();
        std::fs::create_dir_all(root.path().join("assets")).unwrap();
        std::fs::create_dir_all(root.path().join("notes")).unwrap();

        let mut ws = WorkspaceSession::open(root.path(), WorkspaceConfig::default()).unwrap();
        let mut files = vec![
            TrackedFile {
                id: "note_a",
                path: ws.resolve("docs/alpha.md").unwrap(),
            },
            TrackedFile {
                id: "note_b",
                path: ws.resolve("docs/sub/beta note.md").unwrap(),
            },
            TrackedFile {
                id: "note_c",
                path: ws.resolve("notes/gamma.md").unwrap(),
            },
            TrackedFile {
                id: "img_1",
                path: ws.resolve("assets/pic one.png").unwrap(),
            },
            TrackedFile {
                id: "img_2",
                path: ws.resolve("assets/poster.png").unwrap(),
            },
            TrackedFile {
                id: "vid_1",
                path: ws.resolve("assets/clip.mp4").unwrap(),
            },
        ];

        let decoy = concat!(
            "\n<!-- <img src=\"assets/pic%20one.png\"><a href=\"docs/alpha.md\">x</a> -->\n",
            "`<img src=\"assets/pic%20one.png\">`\n",
            "```html\n<img src=\"assets/pic%20one.png\">\n<a href=\"docs/alpha.md\">x</a>\n```\n",
        );

        let md_a = format!(
            "# Alpha\n\n[beta]({}#sec)\n<a href=\"{}?tab=1#top\">gamma</a>\n![p]({})\n<img src=\"{}?w=10#h\">\n<div>\n  <video src=\"{}\" poster=\"{}\"></video>\n</div>\n{decoy}",
            rel_encoded(&files[0].path, &files[1].path),
            rel_encoded(&files[0].path, &files[2].path),
            rel_encoded(&files[0].path, &files[3].path),
            rel_encoded(&files[0].path, &files[3].path),
            rel_encoded(&files[0].path, &files[5].path),
            rel_encoded(&files[0].path, &files[4].path),
        );
        let md_b = format!(
            "# Beta\n\n[alpha]({})\n<img src=\"{}\">\n[r]: {}\n{decoy}",
            rel_encoded(&files[1].path, &files[0].path),
            rel_encoded(&files[1].path, &files[3].path),
            rel_encoded(&files[1].path, &files[2].path),
        );
        let md_c = format!(
            "# Gamma\n\n<a href=\"{}#part\">alpha</a>\n<a href='{}'>beta</a>\n{decoy}",
            rel_encoded(&files[2].path, &files[0].path),
            rel_encoded(&files[2].path, &files[1].path),
        );

        std::fs::write(root.path().join(files[0].path.as_str()), md_a).unwrap();
        std::fs::write(root.path().join(files[1].path.as_str()), md_b).unwrap();
        std::fs::write(root.path().join(files[2].path.as_str()), md_c).unwrap();
        std::fs::write(root.path().join(files[3].path.as_str()), png).unwrap();
        std::fs::write(root.path().join(files[4].path.as_str()), png).unwrap();
        let boxed = |kind: &[u8; 4], body: &[u8]| {
            let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
            out.extend_from_slice(kind);
            out.extend_from_slice(body);
            out
        };
        let mut hdlr = vec![0_u8; 8];
        hdlr.extend_from_slice(b"vide");
        hdlr.extend_from_slice(&[0_u8; 12]);
        let mp4 = [
            boxed(b"ftyp", b"isom\0\0\0\0isom"),
            boxed(
                b"moov",
                &boxed(b"trak", &boxed(b"mdia", &boxed(b"hdlr", &hdlr))),
            ),
        ]
        .concat();
        std::fs::write(root.path().join(files[5].path.as_str()), mp4).unwrap();

        // Record expected (source_id, target_id, suffix) multiset for every note link.
        let expected_links = |ws: &mut WorkspaceSession, files: &[TrackedFile]| {
            let index = ws.snapshot().index();
            let mut map = std::collections::BTreeMap::new();
            for f in files.iter().filter(|f| f.path.is_markdown()) {
                let links = index
                    .document(&f.path)
                    .map(|d| d.links().to_vec())
                    .unwrap_or_default();
                let mut pairs = Vec::new();
                for l in links {
                    let target_id = l
                        .target
                        .as_ref()
                        .and_then(|t| files.iter().find(|x| &x.path == t))
                        .map(|x| x.id);
                    pairs.push((target_id, l.suffix));
                }
                pairs.sort();
                map.insert(f.id, pairs);
            }
            map
        };
        let baseline = expected_links(&mut ws, &files);

        for step in 0..6 {
            let (from, to) = if step % 3 == 2 {
                // Rename a directory that currently exists.
                let candidates = ["docs", "assets", "notes", "archive", "目录 空间"];
                let existing: Vec<_> = candidates
                    .iter()
                    .filter(|d| root.path().join(d).is_dir())
                    .copied()
                    .collect();
                let src_dir = existing[rng.range(existing.len())];
                let dst_base = dir_names[rng.range(dir_names.len())];
                let dst_name = format!("{dst_base}-{i}-{step}");
                let from = ws.resolve(src_dir).unwrap();
                let to = ws.resolve(&dst_name).unwrap();
                (from, to)
            } else {
                let idx = rng.range(files.len());
                let from = files[idx].path.clone();
                let ext = std::path::Path::new(from.as_str())
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("md");
                let parent = from
                    .parent()
                    .map(|p| p.as_str().to_owned())
                    .unwrap_or_default();
                let new_file = format!("renamed_{i}_{step} 名.{ext}");
                let rel = if parent.is_empty() {
                    new_file
                } else {
                    format!("{parent}/{new_file}")
                };
                let to = ws.resolve(&rel).unwrap();
                (from, to)
            };

            ws.rename_with_references(&from, &to).unwrap_or_else(|err| {
                panic!(
                    "rule 5 (#623) FAILED: rename {from} -> {to} errored: {err}\n\
                     Reproduce: PICA_SEED={seed:#x} cargo test -p pica-workspace --test integration content_invariants_props"
                )
            });
            rebase_all(&mut files, &from, &to);
            // Save any dirtied open docs; here none stay open across steps.
            let after = expected_links(&mut ws, &files);
            assert_eq!(
                after, baseline,
                "rule 5 (#623) FAILED on step {step} ({from} -> {to})!\n\
                 Reproduce: PICA_SEED={seed:#x} cargo test -p pica-workspace --test integration content_invariants_props"
            );
            for f in files.iter().filter(|f| f.path.is_markdown()) {
                let text = std::fs::read_to_string(root.path().join(f.path.as_str())).unwrap();
                assert!(
                    text.ends_with(decoy),
                    "rule 5 (#623) FAILED: decoy comment/code was mutated in {}\n\
                     Reproduce: PICA_SEED={seed:#x}",
                    f.path
                );
                let doc_id = ws.open_document(&f.path).unwrap();
                let diags = ws.diagnostics_with_resources(doc_id);
                let vmd203: Vec<_> = diags
                    .iter()
                    .filter(|d| d.code == DiagnosticCode::Vmd203)
                    .collect();
                ws.close_document(doc_id);
                assert!(
                    vmd203.is_empty(),
                    "rule 5 (#623) FAILED: unexpected VMD203 in {} after {from} -> {to}: {vmd203:?}\n\
                     Reproduce: PICA_SEED={seed:#x}",
                    f.path
                );
            }
        }
    }
}

#[test]
fn prop_workspace_safe_fix_edits_converge_without_conflicts() {
    let (base, count) = seed_config(0x622_0001, 12);
    let fixtures = [
        "| a | b |\n|---|---|\n| 1 | \n",
        "text\n\n\\[\nx^2 + 1\n",
        "hello   \n\n\n\n- one\n* two\n",
        "```rust\nfn main() {}\n",
    ];
    for i in 0..count {
        let seed = base.wrapping_add(i as u64);
        let mut rng = Rng::new(seed);
        let root = tempfile::tempdir().unwrap();
        let names = ["a.md", "b.md", "c.md"];
        for name in names {
            std::fs::write(root.path().join(name), fixtures[rng.range(fixtures.len())]).unwrap();
        }
        let mut ws = WorkspaceSession::open(root.path(), WorkspaceConfig::default()).unwrap();
        for name in names {
            let wp = ws.resolve(name).unwrap();
            let id = ws.open_document(&wp).unwrap();
            let mut converged = false;
            for round in 0..5 {
                let set = ws.diagnostics_with_resources(id);
                let edits = safe_workspace_fix_edits(&set).unwrap_or_else(|err| {
                    panic!(
                        "rule 4 (#622) FAILED in {name} round {round}: {err}\n\
                         Reproduce: PICA_SEED={seed:#x} cargo test -p pica-workspace --test integration content_invariants_props"
                    )
                });
                if edits.is_empty() {
                    converged = true;
                    break;
                }
                ws.document_mut(id)
                    .unwrap()
                    .commit(
                        None,
                        &Transaction::new(edits),
                        None,
                        Timestamp::from_millis(round + 1),
                    )
                    .unwrap();
            }
            assert!(
                converged,
                "rule 4 (#621/#622) FAILED: safe_workspace_fix_edits did not converge for {name} (PICA_SEED={seed:#x})"
            );
            ws.close_document(id);
        }
    }
}
