//! Multi-seed randomized simulation walker for `pica_workspace::glossary`.
//!
//! Exercises `GlossaryVault::load`, `upsert_term` (live & dry-run),
//! `set_mastered`, `lookup`, `list`, `search`, `all_tags`, `to_entries`,
//! legacy `.pica-glossary.md` + global vault precedence, and adversarial
//! symlink-escape containment inside `.pica-glossary/`.

use std::collections::BTreeMap;

use pica_workspace::{GlossaryFilter, GlossaryScope, GlossarySort, GlossaryUpsert, GlossaryVault};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x6105_5A87_1234_5678) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        usize::try_from(self.next_u64() % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }

    fn bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }

    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.usize(slice.len())]
    }
}

#[test]
fn multi_seed_glossary_vault_walker_preserves_model_and_symlink_containment() {
    const TERMS: [&str; 8] = [
        "KV Cache",
        "注意力机制",
        "RoPE",
        "FlashAttention-2",
        "分词器 Tokenizer",
        "RLHF",
        "Speculative Decoding",
        "量子比特 🔬",
    ];
    const ALIASES: [&str; 6] = ["键值缓存", "attn", "旋转位置编码", "FA2", "tok", "sd"];
    const TAGS: [&str; 5] = ["llm", "systems", "中文标签", "math", "inference"];

    for seed in 0..16u64 {
        let mut rng = Rng::new(seed);
        let root = tempfile::tempdir().expect("tempdir");
        let ws = root.path().join("ws");
        let global = root.path().join("global");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        std::fs::create_dir_all(&global).expect("mkdir global");
        std::fs::create_dir_all(&outside).expect("mkdir outside");

        // Seed a legacy `.pica-glossary.md` and a global term to exercise precedence.
        std::fs::write(
            ws.join(".pica-glossary.md"),
            "*[LegacyOnly]: Defined in legacy glossary file\n*[KV Cache]: Legacy loses to vault\n",
        )
        .expect("write legacy");
        std::fs::write(
            global.join("global-only.md"),
            "---\nterm: GlobalOnly\nsummary: Global fallback definition\ntags:\n  - global\n---\n\nGlobal body.\n",
        )
        .expect("write global");

        // Prepare outside secret note that symlinks inside `.pica-glossary/` must NEVER expose.
        let secret_file = outside.join("secret.md");
        std::fs::write(
            &secret_file,
            "---\nterm: EscapedSecret\nsummary: Must never be loaded\n---\n",
        )
        .expect("write secret");

        let mut model: BTreeMap<String, (String, bool)> = BTreeMap::new();

        for step in 0..24usize {
            let term = (*rng.pick(&TERMS)).to_owned();
            let summary = format!("Summary seed={seed} step={step} for {term}");
            let alias = (*rng.pick(&ALIASES)).to_owned();
            let tag = (*rng.pick(&TAGS)).to_owned();
            let dry_run = rng.usize(5) == 0;
            let mastered = rng.bool().then(|| rng.bool());

            let input = GlossaryUpsert {
                term: term.clone(),
                summary: summary.clone(),
                aliases: vec![alias.clone()],
                tags: vec![tag.clone()],
                sources: vec![format!("notes/day-{step}.md")],
                mastered,
                body: Some(format!("Body note {step} for {term}")),
                dry_run,
            };

            let res = GlossaryVault::upsert_term(&ws, &input).expect("upsert term");
            assert_eq!(res.dry_run, dry_run);
            assert!(res.rendered_markdown.contains(&summary));
            if !dry_run {
                let expected_mastered = mastered.unwrap_or_else(|| {
                    model
                        .get(&term.to_lowercase())
                        .is_some_and(|(_, prev)| *prev)
                });
                model.insert(term.to_lowercase(), (summary.clone(), expected_mastered));

                // Occasionally toggle mastered via `set_mastered`.
                if rng.usize(3) == 0 {
                    let toggled = !expected_mastered;
                    let updated =
                        GlossaryVault::set_mastered(&res.record.file_path, Some(&ws), toggled)
                            .expect("set_mastered");
                    assert_eq!(updated.mastered, toggled);
                    model.insert(term.to_lowercase(), (summary.clone(), toggled));
                }
            }

            #[cfg(unix)]
            if step == 8 {
                use std::os::unix::fs::symlink;
                let vault_dir = ws.join(".pica-glossary");
                std::fs::create_dir_all(&vault_dir).expect("mkdir vault");
                let _ = symlink(&secret_file, vault_dir.join("escape-file.md"));
                let _ = symlink(&outside, vault_dir.join("escape-dir"));
            }

            // Reload vault and verify every model invariant + query surface.
            let vault = GlossaryVault::load(&ws, Some(&global));
            assert_eq!(vault.workspace_root(), ws.as_path());
            assert_eq!(vault.global_dir(), Some(global.as_path()));
            assert!(
                vault.lookup("EscapedSecret").is_none(),
                "seed={seed} step={step}: escaping symlink leaked into glossary vault"
            );
            assert!(vault.lookup("LegacyOnly").is_some());
            assert!(vault.lookup("GlobalOnly").is_some());

            for (key, (expected_summary, expected_mastered)) in &model {
                let rec = vault
                    .lookup(key)
                    .expect("committed term must be found case-insensitively");
                assert_eq!(rec.scope, GlossaryScope::Workspace);
                assert_eq!(&rec.summary, expected_summary);
                assert_eq!(rec.mastered, *expected_mastered);
            }

            let entries = vault.to_entries();
            assert_eq!(entries.len(), vault.records().len());
            let _ = vault.all_tags();
            let _ = vault.list(&GlossaryFilter {
                tag: Some(tag),
                mastered: Some(true),
                sort: if rng.bool() {
                    GlossarySort::Alphabetical
                } else {
                    GlossarySort::Recent
                },
                limit: Some(5),
            });
            let _ = vault.search(&term, Some(5));
        }

        // Replacing `.pica-glossary` with a symlink pointing outside the workspace
        // MUST be rejected by `upsert_term` and MUST NOT leak on `load`.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let vault_dir = ws.join(".pica-glossary");
            let _ = std::fs::remove_dir_all(&vault_dir);
            symlink(&outside, &vault_dir).expect("symlink vault root outside");

            let escaped_write = GlossaryVault::upsert_term(
                &ws,
                &GlossaryUpsert {
                    term: "ShouldFail".to_owned(),
                    summary: "Must reject escaped vault root".to_owned(),
                    ..Default::default()
                },
            );
            assert!(
                escaped_write.is_err(),
                "seed={seed}: upsert_term must reject symlinked .pica-glossary escaping workspace"
            );
            let vault = GlossaryVault::load(&ws, None);
            assert!(
                vault.lookup("EscapedSecret").is_none(),
                "seed={seed}: load must ignore symlinked .pica-glossary escaping workspace"
            );

            // Replacing `.pica-glossary.md` with an escaping symlink must also be ignored.
            let legacy_secret = outside.join("legacy-secret.md");
            std::fs::write(
                &legacy_secret,
                "*[LegacyEscape]: Secret outside workspace\n",
            )
            .expect("write legacy secret");
            let legacy_link = ws.join(".pica-glossary.md");
            let _ = std::fs::remove_file(&legacy_link);
            symlink(&legacy_secret, &legacy_link).expect("symlink legacy outside");
            let vault_after_legacy = GlossaryVault::load(&ws, None);
            assert!(
                vault_after_legacy.lookup("LegacyEscape").is_none(),
                "seed={seed}: load must ignore escaping .pica-glossary.md symlink"
            );
        }
    }
}

#[test]
fn vault_loads_subdirectories_legacy_file_and_global_with_precedence() {
    let tmp = tempfile::tempdir().expect("tmp");
    let ws = tmp.path().join("workspace");
    let global = tmp.path().join("global-glossary");
    std::fs::create_dir_all(ws.join(".pica-glossary/llm")).expect("ws vault");
    std::fs::create_dir_all(&global).expect("global vault");

    std::fs::write(
        ws.join(".pica-glossary/llm/kv-cache.md"),
        "---\nterm: KV Cache\naliases:\n  - 键值缓存\nsummary: Workspace KV Cache definition.\ntags:\n  - llm\nsources:\n  - daily/2026-04-01.md\nmastered: false\n---\n\nPersonal workspace note.\n",
    )
    .expect("write ws kv");

    std::fs::write(
        ws.join(".pica-glossary.md"),
        "*[KV Cache]: Legacy should lose to vault dir\n*[CST]: Legacy CST definition\n",
    )
    .expect("write legacy");

    std::fs::write(
        global.join("kv-cache.md"),
        "---\nterm: KV Cache\nsummary: Global should lose to workspace\n---\n",
    )
    .expect("write global kv");
    std::fs::write(
        global.join("rlhf.md"),
        "---\nterm: RLHF\naliases:\n  - 基于人类反馈的强化学习\nsummary: Reinforcement Learning from Human Feedback.\ntags:\n  - alignment\nmastered: true\n---\n",
    )
    .expect("write global rlhf");

    let vault = GlossaryVault::load(&ws, Some(&global));
    assert_eq!(vault.records().len(), 3);

    let kv = vault.lookup("键值缓存").expect("lookup by alias");
    assert_eq!(kv.term, "KV Cache");
    assert_eq!(kv.summary, "Workspace KV Cache definition.");
    assert_eq!(kv.scope, GlossaryScope::Workspace);
    assert_eq!(
        kv.relative_path.as_deref(),
        Some(".pica-glossary/llm/kv-cache.md")
    );

    let cst = vault.lookup("CST").expect("legacy CST");
    assert_eq!(cst.summary, "Legacy CST definition");
    assert_eq!(cst.scope, GlossaryScope::Workspace);

    let rlhf = vault.lookup("rlhf").expect("global RLHF");
    assert_eq!(rlhf.scope, GlossaryScope::Global);
    assert!(rlhf.mastered);

    let unmastered = vault.list(&GlossaryFilter {
        mastered: Some(false),
        ..GlossaryFilter::default()
    });
    assert_eq!(unmastered.len(), 2);

    let llm_tagged = vault.list(&GlossaryFilter {
        tag: Some("LLM".to_owned()),
        ..GlossaryFilter::default()
    });
    assert_eq!(llm_tagged.len(), 1);
    assert_eq!(llm_tagged[0].term, "KV Cache");
}

#[test]
fn upsert_creates_merges_and_toggles_mastered_atomically() {
    let tmp = tempfile::tempdir().expect("tmp");
    let ws = tmp.path();

    let preview = GlossaryVault::upsert_term(
        ws,
        &GlossaryUpsert {
            term: "Speculative Decoding".to_owned(),
            summary: "Use a small draft model to accelerate autoregressive decoding.".to_owned(),
            aliases: vec!["投机解码".to_owned()],
            tags: vec!["inference".to_owned()],
            sources: vec!["reports/2026-04-02.md".to_owned()],
            mastered: None,
            body: Some("Draft + verify in parallel.".to_owned()),
            dry_run: true,
        },
    )
    .expect("dry run");
    assert!(preview.dry_run);
    assert!(preview.created);
    assert!(!ws.join(".pica-glossary").exists());

    let created = GlossaryVault::upsert_term(
        ws,
        &GlossaryUpsert {
            term: "Speculative Decoding".to_owned(),
            summary: "Use a small draft model to accelerate autoregressive decoding.".to_owned(),
            aliases: vec!["投机解码".to_owned()],
            tags: vec!["inference".to_owned()],
            sources: vec!["reports/2026-04-02.md".to_owned()],
            mastered: None,
            body: Some("Draft + verify in parallel.".to_owned()),
            dry_run: false,
        },
    )
    .expect("create");
    assert!(created.created);
    assert!(created.record.file_path.is_file());

    let updated = GlossaryVault::upsert_term(
        ws,
        &GlossaryUpsert {
            term: "Speculative Decoding".to_owned(),
            summary: "Accelerate LLM decoding via draft-and-verify.".to_owned(),
            aliases: vec!["SD".to_owned()],
            tags: vec!["llm".to_owned()],
            sources: vec!["reports/2026-04-03.md".to_owned()],
            mastered: None,
            body: None,
            dry_run: false,
        },
    )
    .expect("update");
    assert!(!updated.created);
    assert_eq!(updated.record.aliases, vec!["投机解码", "SD"]);
    assert_eq!(updated.record.tags, vec!["inference", "llm"]);
    assert_eq!(
        updated.record.sources,
        vec!["reports/2026-04-02.md", "reports/2026-04-03.md"]
    );
    assert_eq!(updated.record.body, "Draft + verify in parallel.");

    let mastered =
        GlossaryVault::set_mastered(&updated.record.file_path, Some(ws), true).expect("master");
    assert!(mastered.mastered);
    let reloaded = GlossaryVault::load(ws, None);
    assert!(reloaded.lookup("投机解码").expect("reloaded").mastered);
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
