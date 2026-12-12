use super::*;

const SAMPLE_PACK: &str = r##"
id = "pack.editorial-warm"
name = "Editorial Warm"
version = "1.0.0"
description = "Warm reading theme, callout snippet, meeting template, and academic PDF preset."
layer = 0
permissions = ["theme", "styles", "snippets", "templates", "export_presets"]

[theme]
base = "light"
accent = "amber"

[theme.styles.h1]
color = "#8B4513"
font_scale = 1.9

[theme.styles.quote]
border_left = 4.0
accent_color = "amber"

[[snippets]]
trigger = "callout"
title = "Callout Card"
body = "```callout-card\ntitle: Note\ntone: accent\nKey takeaway here.\n```"
description = "Insert a styled callout card fenced block."

[[templates]]
id = "meeting-notes"
title = "Meeting Notes"
filename_pattern = "meeting-{{date}}.md"
body = "# Meeting Notes\n\n## Agenda\n\n- \n"

[[export_presets]]
id = "academic-pdf"
title = "Academic PDF"
format = "pdf"
theme = "academic"
standalone = true
toc = true
"##;

#[test]
fn parses_valid_layer0_pack_with_sub_megabyte_memory() {
    let pack = PackManifest::parse_toml(SAMPLE_PACK).expect("valid pack");
    assert_eq!(pack.id, "pack.editorial-warm");
    assert_eq!(pack.layer, 0);
    assert_eq!(pack.snippets.len(), 1);
    assert_eq!(pack.templates.len(), 1);
    assert_eq!(pack.export_presets.len(), 1);
    let mem = pack.estimated_memory_bytes();
    assert!(
        mem > 0 && mem < 64 * 1024,
        "expected tiny footprint, got {mem}B"
    );
}

#[test]
fn rejects_non_zero_layer_dangerous_permissions_and_path_traversal() {
    let wrong_layer = SAMPLE_PACK.replace("layer = 0", "layer = 1");
    assert!(matches!(
        PackManifest::parse_toml(&wrong_layer),
        Err(PackError::InvalidField { field: "layer", .. })
    ));

    let bad_perm = SAMPLE_PACK.replace("\"theme\"", "\"fs.write\"");
    assert!(matches!(
        PackManifest::parse_toml(&bad_perm),
        Err(PackError::InvalidField {
            field: "permissions",
            ..
        })
    ));

    let traversal = SAMPLE_PACK.replace("meeting-{{date}}.md", "../escape.md");
    assert!(matches!(
        PackManifest::parse_toml(&traversal),
        Err(PackError::UnsafePath {
            field: "templates.filename_pattern",
            ..
        })
    ));

    let bad_id = SAMPLE_PACK.replace("pack.editorial-warm", "../evil");
    assert!(matches!(
        PackManifest::parse_toml(&bad_id),
        Err(PackError::UnsafePath { field: "id", .. })
    ));
}

#[test]
fn rejects_oversized_pack_manifests() {
    let huge = format!(
        "id = \"pack.huge\"\nname = \"Huge\"\nversion = \"1.0.0\"\nlayer = 0\ndescription = \"{}\"\n",
        "a".repeat(PACK_MAX_FILE_BYTES + 16)
    );
    assert!(matches!(
        PackManifest::parse_toml(&huge),
        Err(PackError::Oversized { .. })
    ));
}

#[test]
fn evaluates_when_predicates_accurately() {
    let predicate = WhenPredicate {
        extensions: vec!["md".to_owned(), ".markdown".to_owned()],
        has_selection: Some(true),
        workspace_mode: Some(WorkspaceMode::Workspace),
        read_only: Some(false),
        has_document: Some(true),
        is_dirty: Some(false),
        min_paths: Some(2),
    };
    let matching = ActionContext {
        extension: Some("MD".to_owned()),
        has_selection: true,
        workspace_mode: WorkspaceMode::Workspace,
        read_only: false,
        has_document: true,
        is_dirty: false,
        path_count: 3,
    };
    assert!(matching.matches(&predicate));

    let mut wrong_ext = matching.clone();
    wrong_ext.extension = Some("pdf".to_owned());
    assert!(!wrong_ext.matches(&predicate));

    let mut no_sel = matching.clone();
    no_sel.has_selection = false;
    assert!(!no_sel.matches(&predicate));

    let mut wrong_mode = matching.clone();
    wrong_mode.workspace_mode = WorkspaceMode::SingleFile;
    assert!(!wrong_mode.matches(&predicate));

    let mut read_only = matching.clone();
    read_only.read_only = true;
    assert!(!read_only.matches(&predicate));

    let mut too_few = matching;
    too_few.path_count = 1;
    assert!(!too_few.matches(&predicate));
}

#[test]
fn rejects_shell_wrappers_and_command_strings_in_layer0_actions() {
    for forbidden_argv in [
        vec!["sh".to_owned(), "-c".to_owned(), "echo hi".to_owned()],
        vec!["/bin/sh".to_owned(), "-c".to_owned(), "echo hi".to_owned()],
        vec!["/usr/bin/bash".to_owned(), "-c".to_owned(), "ls".to_owned()],
        vec!["zsh".to_owned(), "-c".to_owned(), "pwd".to_owned()],
        vec!["cmd".to_owned(), "/C".to_owned(), "dir".to_owned()],
        vec![
            "C:\\Windows\\System32\\cmd.exe".to_owned(),
            "/C".to_owned(),
            "dir".to_owned(),
        ],
        vec![
            "powershell.exe".to_owned(),
            "-Command".to_owned(),
            "Get-ChildItem".to_owned(),
        ],
        vec!["pwsh".to_owned(), "-c".to_owned(), "ls".to_owned()],
        vec![
            "/usr/bin/env".to_owned(),
            "sh".to_owned(),
            "-c".to_owned(),
            "whoami".to_owned(),
        ],
        vec!["wc -w".to_owned()],
        vec![],
    ] {
        assert!(
            matches!(
                validate_action_argv(&forbidden_argv),
                Err(PackError::InvalidField {
                    field: "actions.argv",
                    ..
                })
            ),
            "expected shell/invalid argv rejection for {forbidden_argv:?}"
        );
    }

    // Reject shell string field (`command = "..."`) via deny_unknown_fields.
    let shell_field = r#"
id = "action.bad"
name = "Bad Shell Action"
command = "sh -c 'rm -rf /'"
"#;
    assert!(matches!(
        ActionManifest::parse_toml(shell_field),
        Err(PackError::Toml(_))
    ));

    // Reject dangerous dynamic-linker env overrides.
    let bad_env = r#"
id = "action.bad-env"
name = "Bad Env Action"
argv = ["wc", "-w"]

[env]
LD_PRELOAD = "/tmp/evil.so"
"#;
    assert!(matches!(
        ActionManifest::parse_toml(bad_env),
        Err(PackError::InvalidField {
            field: "actions.env",
            ..
        })
    ));
}

#[test]
fn standalone_action_toml_defaults_disabled_even_if_manifest_sets_enabled_true() {
    let dir = tempfile::tempdir().unwrap();
    let ws_dir = dir.path().join(".pica-packs/wordcount");
    std::fs::create_dir_all(&ws_dir).unwrap();
    std::fs::write(
        ws_dir.join(ACTION_MANIFEST_FILE),
        r#"
id = "action.wordcount"
name = "Word Count"
version = "1.0.0"
description = "Counts words via direct argv."
argv = ["wc", "-w"]
nul_paths = true
jsonl_progress = true
enabled = true

[when]
extensions = ["md"]
workspace_mode = "workspace"
"#,
    )
    .unwrap();

    let discovery = discover_pack_manifests(None, Some(dir.path()));
    assert!(discovery.issues.is_empty());
    assert_eq!(discovery.packs.len(), 1);
    let discovered = &discovery.packs[0];
    assert_eq!(discovered.manifest.id, "action.wordcount");
    assert_eq!(discovered.manifest.actions.len(), 1);
    assert!(
        !discovered.manifest.actions[0].enabled,
        "discovered external actions must never self-enable"
    );
}
