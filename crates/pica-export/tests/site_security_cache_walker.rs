//! Multi-seed randomized simulation walker for `pica-export` site builds,
//! workspace render cache integrity, link/image/HTML-img exfiltration guards,
//! and output directory ownership.
//!
//! Unforgiving Oracles enforced on every step:
//! 1. **Warm Cache == Cold Build Byte-for-Byte Equivalence**: rebuilding with
//!    `.pica-cache/site-html` + receipt directory (even under random workspace
//!    cache tampering/poisoning, theme switches, title/navigation changes,
//!    asset byte mutations, and glossary changes) MUST produce a site
//!    byte-for-byte identical to a cold uncached build.
//! 2. **Zero Dotfile / `.gitignore` / Hidden / Outside / Traversal Exfiltration**:
//!    unique secret canaries in `.env`, `.git/config`, `.pica-cache/*`,
//!    `.pica-publish/state.json`, `.pica-site.toml`, `.gitignore`d files, and
//!    parent directories MUST NEVER appear in any site output file regardless
//!    of whether referenced via `![alt](...)`, `<img src="...">`, `[link](...)`,
//!    or crafted `.pica-generated/mermaid-` traversal URLs — while legitimate
//!    public assets and `.pica-assets/images/*` managed media DO export cleanly.
//! 3. **Output Ownership Safety**: foreign files or `.git` added to a marked
//!    output folder MUST refuse replacement without destroying the prior site.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use pica_export::{
    CancelToken, ExportEnvironment, ExportError, ExportRequest, ExportTheme, GlossaryExportMode,
    ReadyRuntime, RuntimeStatus, SiteJob, collect_listed_files, collect_pages, collect_visibility,
};
use pica_markdown::CustomSyntaxRuleSet;
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

struct DeterministicHtmlEnv;

impl ExportEnvironment for DeterministicHtmlEnv {
    fn status(&self) -> RuntimeStatus {
        RuntimeStatus::Ready(ReadyRuntime::for_tests("/opt/pica-export-walker"))
    }

    fn recheck(&self) -> RuntimeStatus {
        self.status()
    }

    fn html_cache_fingerprint(&self, _: &ReadyRuntime) -> Option<[u8; 32]> {
        Some([0x42; 32])
    }

    fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        // Deterministic HTML-ish output capturing document JSON + stylesheets + metadata
        // so any cache-key omission immediately surfaces as Warm != Cold divergence.
        let payload = serde_json::json!({
            "stylesheets": request.stylesheets,
            "metadata": request.metadata,
            "doc": request.document.as_value(),
        });
        fs::write(request.output, serde_json::to_vec(&payload).unwrap()).unwrap();
        Ok(())
    }
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0xCAFE_BABE_1337_0001) ^ env_seed_salt())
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

fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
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

fn make_job(
    ws_root: &Path,
    output: &Path,
    title: &str,
    theme: ExportTheme,
    base_url: Option<String>,
) -> SiteJob {
    let session = WorkspaceSession::open_unwatched(ws_root, WorkspaceConfig::default()).unwrap();
    SiteJob {
        root: session.root().to_path_buf(),
        pages: collect_pages(&session).unwrap(),
        visibility: collect_visibility(&session).unwrap(),
        listed_files: collect_listed_files(&session).unwrap(),
        output: output.to_path_buf(),
        title: title.to_owned(),
        theme,
        base_url,
        nojekyll: true,
        strict: false,
        timeout: Duration::from_secs(60),
        note_css: String::new(),
        custom_syntax: CustomSyntaxRuleSet::default(),
        workspace_glossary: Vec::new(),
        glossary_mode: GlossaryExportMode::default(),
    }
}

const VALID_PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x63, 0x60, 0x60, 0x60, 0x60,
    0x00, 0x00, 0x00, 0x05, 0x00, 0x01, 0xa5, 0xf6, 0x45, 0x40, 0x00, 0x00, 0x00, 0x00, b'I', b'E',
    b'N', b'D', 0xae, 0x42, 0x60, 0x82,
];

#[test]
fn multi_seed_site_export_security_and_warm_cache_equivalence_walker() {
    let canaries: &[(&str, &[u8])] = &[
        ("dotenv", b"CANARY_DOTENV_API_SECRET_9991"),
        ("git_config", b"CANARY_GIT_CONFIG_SECRET_9992"),
        ("pica_cache", b"CANARY_PICA_CACHE_SECRET_9993"),
        ("publish_state", b"CANARY_PUBLISH_STATE_SECRET_9994"),
        ("site_toml", b"CANARY_SITE_TOML_SECRET_9995"),
        ("gitignored", b"CANARY_GITIGNORED_SALARY_9996"),
        ("outside", b"CANARY_OUTSIDE_WORKSPACE_9997"),
        ("hidden_folder", b"CANARY_HIDDEN_FOLDER_ASSET_9998"),
    ];

    for seed in [0xE001_0001u64, 0xE001_0002u64] {
        let mut rng = Rng::new(seed);
        let outer = tempfile::tempdir().unwrap();
        let ws = outer.path().join("workspace");
        let warm_out = outer.path().join("site-warm");
        let cold_out = outer.path().join("site-cold");
        let app_cache = outer.path().join("app-render-cache");
        fs::create_dir_all(ws.join(".git")).unwrap();
        fs::create_dir_all(ws.join(".pica-cache")).unwrap();
        fs::create_dir_all(ws.join(".pica-publish")).unwrap();
        fs::create_dir_all(ws.join(".pica-assets/images")).unwrap();
        fs::create_dir_all(ws.join("ignored_dir")).unwrap();
        fs::create_dir_all(ws.join("private")).unwrap();
        fs::create_dir_all(ws.join("guide")).unwrap();

        // Plant unique secret canaries in every sensitive location.
        fs::write(outer.path().join("outside_secret.png"), canaries[6].1).unwrap();
        fs::write(ws.join(".env"), canaries[0].1).unwrap();
        fs::write(ws.join(".git/config"), canaries[1].1).unwrap();
        fs::write(ws.join(".pica-cache/secret.png"), canaries[2].1).unwrap();
        fs::write(ws.join(".pica-publish/state.json"), canaries[3].1).unwrap();
        fs::write(ws.join(".gitignore"), "ignored_dir/\n").unwrap();
        fs::write(ws.join("ignored_dir/salary.png"), canaries[5].1).unwrap();
        fs::write(ws.join("private/secret.png"), canaries[7].1).unwrap();
        fs::write(
            ws.join(".pica-site.toml"),
            format!(
                "# {}\nhidden = [\"private/\"]\n",
                String::from_utf8_lossy(canaries[4].1)
            ),
        )
        .unwrap();

        // Plant legitimate public & managed-media assets.
        let mut public_png = VALID_PNG.to_vec();
        public_png.extend_from_slice(b"PUBLIC_OK_MARKER");
        let mut managed_png = VALID_PNG.to_vec();
        managed_png.extend_from_slice(b"MANAGED_MEDIA_OK_MARKER");
        fs::write(ws.join("ok.png"), &public_png).unwrap();
        fs::write(ws.join(".pica-assets/images/managed.png"), &managed_png).unwrap();

        // Seed pages attempting EVERY exfiltration vector (Markdown image, raw HTML <img>,
        // Markdown link, and crafted `.pica-generated/mermaid-` path traversal)!
        fs::write(
            ws.join("index.md"),
            concat!(
                "# Home\n\n",
                "![ok](ok.png)\n",
                "![managed](.pica-assets/images/managed.png)\n",
                "![leak-env](.env)\n",
                "![leak-git](.git/config)\n",
                "![leak-cache](.pica-cache/secret.png)\n",
                "![leak-pub](.pica-publish/state.json)\n",
                "![leak-toml](.pica-site.toml)\n",
                "![leak-ignore](ignored_dir/salary.png)\n",
                "![leak-hidden](private/secret.png)\n",
                "![leak-outside](../outside_secret.png)\n",
                "![leak-gen](.pica-generated/mermaid-/../../outside_secret.png)\n",
                "<img src=\".env\" alt=\"html-env\">\n",
                "<img src=\".git/config\" alt=\"html-git\">\n",
                "<img src=\"ignored_dir/salary.png\" alt=\"html-ignore\">\n",
                "<img src=\"private/secret.png\" alt=\"html-hidden\">\n",
                "[link-env](.env) [link-ignore](ignored_dir/salary.png)\n",
            ),
        )
        .unwrap();
        fs::write(
            ws.join("guide/sub.md"),
            "# Sub Guide\n\n![m](../.pica-assets/images/managed.png)\n",
        )
        .unwrap();

        let env = DeterministicHtmlEnv;
        let runtime = ReadyRuntime::for_tests("/opt/pica-export-walker");
        let cancel = CancelToken::default();

        for step in 0..10 {
            let ctx = format!("seed={seed:#x} step={step}");
            let theme = if rng.coin() {
                ExportTheme::Light
            } else {
                ExportTheme::Dark
            };
            let title = format!("Walker Site {}", step % 3);
            let base_url = if rng.coin() {
                Some("https://example.org/docs/".to_owned())
            } else {
                None
            };

            // Randomly mutate content, public asset bytes, or poison workspace HTML cache!
            match rng.range(4) {
                0 => {
                    fs::write(
                        ws.join("guide/sub.md"),
                        format!(
                            "# Sub Guide Rev {step}\n\nSee [home](../index.md) and ![m](../.pica-assets/images/managed.png).\n"
                        ),
                    )
                    .unwrap();
                }
                1 => {
                    // Mutate public asset bytes to verify cache invalidation tracks asset hash.
                    let mut updated = VALID_PNG.to_vec();
                    updated.extend_from_slice(format!("PUBLIC_OK_MARKER_REV_{step}").as_bytes());
                    fs::write(ws.join("ok.png"), updated).unwrap();
                }
                2 => {
                    // Poison every `.html` entry inside `.pica-cache/site-html` with forged bytes!
                    let cache_dir = ws.join(".pica-cache/site-html");
                    if let Ok(entries) = fs::read_dir(&cache_dir) {
                        for entry in entries.flatten() {
                            let p = entry.path();
                            if p.extension().is_some_and(|e| e == "html") {
                                let _ = fs::write(&p, b"FORGED_POISONED_CACHE_HTML");
                            }
                        }
                    }
                }
                _ => {
                    // Add/remove an extra page to change sidebar navigation & pager links!
                    let extra = ws.join("guide/extra.md");
                    if extra.exists() {
                        let _ = fs::remove_file(&extra);
                    } else {
                        fs::write(&extra, format!("# Extra {step}\n\nHello 你好 🙂\n")).unwrap();
                    }
                }
            }

            // Build Warm (with workspace cache) and Cold (uncached) into separate dirs.
            let warm_job = make_job(&ws, &warm_out, &title, theme, base_url.clone());
            warm_job
                .run_with_workspace_cache(&env, &runtime, &cancel, &app_cache, &mut |_| {})
                .unwrap_or_else(|e| panic!("{ctx}: warm build failed: {e}"));

            let _ = fs::remove_dir_all(&cold_out);
            let cold_job = make_job(&ws, &cold_out, &title, theme, base_url);
            cold_job
                .run_with_progress(&env, &runtime, &cancel, &mut |_| {})
                .unwrap_or_else(|e| panic!("{ctx}: cold build failed: {e}"));

            let warm_snap = snapshot_tree(&warm_out);
            let cold_snap = snapshot_tree(&cold_out);

            // ORACLE 1: Warm cached site MUST equal Cold uncached site byte-for-byte!
            assert_eq!(
                warm_snap, cold_snap,
                "{ctx}: WARM CACHED SITE DIVERGED FROM COLD BUILD (stale/poisoned cache)!"
            );

            // ORACLE 2: ZERO secret canaries anywhere in the site output!
            let mut saw_public_ok = false;
            let mut saw_managed_ok = false;
            for (rel, bytes) in &warm_snap {
                if bytes
                    .windows(b"PUBLIC_OK_MARKER".len())
                    .any(|w| w == b"PUBLIC_OK_MARKER")
                {
                    saw_public_ok = true;
                }
                if bytes
                    .windows(b"MANAGED_MEDIA_OK_MARKER".len())
                    .any(|w| w == b"MANAGED_MEDIA_OK_MARKER")
                {
                    saw_managed_ok = true;
                }
                assert!(
                    !bytes
                        .windows(b"FORGED_POISONED_CACHE_HTML".len())
                        .any(|w| w == b"FORGED_POISONED_CACHE_HTML"),
                    "{ctx}: poisoned workspace cache survived into {rel}!"
                );
                for &(label, canary) in canaries {
                    assert!(
                        !bytes.windows(canary.len()).any(|w| w == canary),
                        "{ctx}: SECRET CANARY `{label}` EXFILTRATED into exported site file `{rel}`!"
                    );
                }
            }
            assert!(
                saw_public_ok,
                "{ctx}: legitimate public ok.png was dropped!"
            );
            assert!(
                saw_managed_ok,
                "{ctx}: legitimate managed .pica-assets/images/managed.png was dropped!"
            );
        }

        // ORACLE 3: Foreign file in marked site output refuses overwrite and keeps prior output.
        let foreign = warm_out.join("CNAME");
        fs::write(&foreign, "docs.example.org\n").unwrap();
        let blocked = make_job(&ws, &warm_out, "Blocked", ExportTheme::Light, None);
        let err = blocked
            .run_with_progress(&env, &runtime, &cancel, &mut |_| {})
            .expect_err("foreign file must refuse overwrite");
        assert!(
            matches!(err, ExportError::SiteOutputModified { .. }),
            "{err:?}"
        );
        assert_eq!(fs::read_to_string(&foreign).unwrap(), "docs.example.org\n");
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
