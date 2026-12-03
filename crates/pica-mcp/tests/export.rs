//! `doc_export` sandbox checks and real bundled-runtime acceptance.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Fixture, fixture};
use pica_mcp::{ErrorCode, McpError, PreviewStatus, ProposalId, WriteMode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[cfg(unix)]
use pica_export::testing::{FakeRuntime, TYPST_RECORDER};
#[cfg(unix)]
use pica_export::{BundledEnvironment, ExportEnvironment};
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::Arc;

const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0xF8, 0xFF, 0xFF, 0x3F,
    0x00, 0x05, 0xFE, 0x02, 0xFE, 0xA7, 0x35, 0x81, 0x84, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

#[test]
fn doc_export_rejects_unsafe_outputs_before_starting_pandoc() {
    let mut f = fixture(
        WriteMode::ReadOnly,
        &[("a.md", b"# A\n"), ("other.md", b"# Other\n")],
    );
    for args in [
        json!({"path": "a.md", "format": "markdown", "output_path": "a.md"}),
        json!({"path": "a.md", "format": "html", "output_path": "out.txt"}),
        json!({"path": "a.md", "format": "html", "output_path": "out.htm", "standalone": false}),
        json!({"path": "a.md", "format": "html", "output_path": "../outside.html"}),
        json!({"path": "a.md", "format": "markdown", "output_path": "other.md"}),
    ] {
        assert_eq!(
            f.fail("doc_export", args.clone()).code(),
            match args["output_path"].as_str().unwrap() {
                "other.md" => "ALREADY_EXISTS",
                "../outside.html" => "OUTSIDE_WORKSPACE",
                _ => "INVALID_ARGUMENT",
            },
            "{args}"
        );
    }
    assert_eq!(f.read("a.md"), b"# A\n");
    assert_eq!(f.read("other.md"), b"# Other\n");

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = f.dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        symlink(&outside, f.root.join("linked")).unwrap();
        assert_eq!(
            f.fail(
                "doc_export",
                json!({"path": "a.md", "format": "html", "output_path": "linked/out.html"}),
            )
            .code(),
            "OUTSIDE_WORKSPACE"
        );
        assert!(!outside.join("out.html").exists());
    }
}

#[test]
#[ignore = "requires the packaged export runtime (PICA_TEST_EXPORT_RUNTIME)"]
fn doc_export_runs_real_pandoc_with_current_memory_and_safe_assets() {
    let mut f = fixture(
        WriteMode::ReadOnly,
        &[("a.md", b"old\n"), ("local.png", PNG)],
    );
    f.server
        .set_export_environment(std::sync::Arc::new(pica_export::BundledEnvironment::at(
            std::env::var_os("PICA_TEST_EXPORT_RUNTIME")
                .expect("PICA_TEST_EXPORT_RUNTIME names an installed export-runtime directory"),
        )));
    let revision = f.revision("a.md");
    let replacement = "# 当前 🙂\n\n<script>alert(1)</script>\n\n\
                       <div onclick=\"evil()\">safe</div>\n\n\
                       ![local](local.png)\n\n\
                       ![remote](http://127.0.0.1:9/private.png)\n\n\
                       ```mermaid\ngraph TD; A-->B\n```\n";
    // Simulate the user typing in an attached pane. The server remains
    // read-only and the dirty buffer has not been saved to disk.
    let path = f.server.workspace().resolve("a.md").unwrap();
    let id = f.server.workspace().find_open(&path).unwrap();
    let change = f
        .server
        .workspace_mut()
        .document_mut(id)
        .unwrap()
        .commit(
            None,
            &pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
                pica_buffer::BufferOffset::ZERO..pica_buffer::BufferOffset::new(4),
                replacement,
            )]),
            None,
            pica_buffer::Timestamp::from_millis(1),
        )
        .unwrap();
    assert_eq!(change.revision.get(), 1);
    let reply = f.ok(
        "doc_export",
        json!({"path": "a.md", "format": "html", "output_path": "dist/out.html", "theme": "dark"}),
    );
    assert_eq!(reply["status"], "exported");
    assert_eq!(reply["path"], "a.md");
    assert_eq!(reply["output_path"], "dist/out.html");
    assert_eq!(reply["format"], "html5");
    assert_eq!(reply["theme"], "dark");
    assert_eq!(reply["revision"], revision + 1);
    assert!(reply["bytes"].as_u64().unwrap() > 1000);
    assert!(reply["pandoc_version"].as_str().unwrap().starts_with('3'));

    let html = std::fs::read_to_string(f.root.join("dist/out.html")).unwrap();
    assert!(html.contains("当前") && html.contains("🙂"), "{html}");
    assert!(html.contains("<div>safe</div>"), "{html}");
    assert!(
        !html.contains("<script") && !html.contains("onclick"),
        "{html}"
    );
    assert!(
        !html.contains("127.0.0.1") && html.contains("remote"),
        "{html}"
    );
    assert!(html.contains("data:image/png;base64,"), "{html}");
    assert!(html.contains("data:image/svg+xml"), "{html}");
    assert!(html.contains("color-scheme:dark"), "{html}");
    assert!(!html.contains(".pica-generated/"), "{html}");
    assert!(!f.root.join("dist").join(".pica-generated").exists());
    assert_eq!(f.read("a.md"), b"old\n", "export does not save the source");
    assert_eq!(f.text("a.md"), replacement);
}

const EXISTING_HTML: &[u8] = b"<!doctype html>\n<title>known bytes</title>\n";
const EXISTING_DOCX: &[u8] = b"PK\x03\x04\x00\xffknown binary bytes\x00\x80";
const EXISTING_MARKDOWN: &[u8] = b"# Existing Markdown\n";

fn fingerprint(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn assert_lowercase_sha256(value: &str) {
    assert_eq!(value.len(), 64);
    assert!(
        value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "not lowercase SHA-256 hex: {value}"
    );
}

fn overwrite_args(output: &str, format: &str, expected: Option<&str>) -> Value {
    let mut args = json!({
        "path": "a.md",
        "format": format,
        "output_path": output,
        "overwrite": true,
    });
    if let Some(expected) = expected {
        args["expected_output_fingerprint"] = json!(expected);
    }
    args
}

fn submit_export(f: &mut Fixture, args: Value) -> ProposalId {
    let reply = f.ok("doc_export", args);
    assert_eq!(reply["status"], "pending_review");
    ProposalId::new(reply["proposal_id"].as_u64().unwrap())
}

fn make_source_stale(f: &mut Fixture) {
    let path = f.server.workspace().resolve("a.md").unwrap();
    let id = f.server.workspace().find_open(&path).unwrap();
    f.server
        .workspace_mut()
        .document_mut(id)
        .unwrap()
        .commit(
            None,
            &pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::insert(
                pica_buffer::BufferOffset::ZERO,
                "user edit ",
            )]),
            None,
            pica_buffer::Timestamp::from_millis(1),
        )
        .unwrap();
}

#[test]
fn existing_html_and_binary_artifacts_report_their_exact_current_fingerprints() {
    let mut f = fixture(
        WriteMode::ReadOnly,
        &[
            ("a.md", b"# A\n"),
            ("out.html", EXISTING_HTML),
            ("out.docx", EXISTING_DOCX),
        ],
    );

    for (format, output, bytes) in [
        ("html", "out.html", EXISTING_HTML),
        ("docx", "out.docx", EXISTING_DOCX),
    ] {
        let reply = f.fail(
            "doc_export",
            json!({"path": "a.md", "format": format, "output_path": output}),
        );
        assert_eq!(reply.code(), "ALREADY_EXISTS");
        let current = reply.content["current_output_fingerprint"]
            .as_str()
            .unwrap();
        assert_lowercase_sha256(current);
        assert_eq!(current, fingerprint(bytes));
        assert_eq!(f.read(output), bytes, "the existing artifact was modified");
    }
    assert_eq!(f.server.proposals().count(), 0);
}

#[test]
fn existing_markdown_is_refused_with_overwrite_in_every_write_mode() {
    for mode in [
        WriteMode::ReadOnly,
        WriteMode::ReviewRequired,
        WriteMode::AutoApply,
    ] {
        let mut f = fixture(mode, &[("a.md", b"# A\n"), ("note.md", EXISTING_MARKDOWN)]);
        let expected = fingerprint(EXISTING_MARKDOWN);
        let reply = f.fail(
            "doc_export",
            overwrite_args("note.md", "markdown", Some(&expected)),
        );
        assert_eq!(reply.code(), "ALREADY_EXISTS", "mode {}", mode.as_str());
        assert_eq!(f.read("note.md"), EXISTING_MARKDOWN);
        assert_eq!(f.server.proposals().count(), 0);
    }
}

#[test]
fn read_only_overwrite_is_forbidden_and_preserves_the_existing_bytes() {
    let mut f = fixture(
        WriteMode::ReadOnly,
        &[("a.md", b"# A\n"), ("out.html", EXISTING_HTML)],
    );
    let expected = fingerprint(EXISTING_HTML);
    let reply = f.fail(
        "doc_export",
        overwrite_args("out.html", "html", Some(&expected)),
    );
    assert_eq!(reply.code(), "WRITE_FORBIDDEN");
    assert_eq!(f.read("out.html"), EXISTING_HTML);
    assert_eq!(f.server.proposals().count(), 0);
}

#[test]
fn review_overwrite_has_a_terminal_zero_edit_preview_and_stale_accept_is_atomic() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[("a.md", b"# A\n"), ("out.html", EXISTING_HTML)],
    );
    let id = submit_export(&mut f, overwrite_args("out.html", "html", None));
    assert_eq!(f.read("out.html"), EXISTING_HTML);

    let manifests = f.server.review_manifests();
    assert_eq!(manifests.len(), 1);
    let manifest = &manifests[0];
    assert_eq!(manifest.id, id);
    assert_eq!(manifest.kind, "export");
    assert_eq!(manifest.paths, ["a.md", "out.html"]);
    assert_eq!(manifest.edit_count, 0);
    assert_eq!(manifest.status, PreviewStatus::Ready);
    assert_lowercase_sha256(&manifest.plan_hash);

    let preview = f.server.review_preview_page(id, None).unwrap();
    assert_eq!(preview.manifest, *manifest);
    assert!(preview.hunks.is_empty(), "export fabricated a text diff");
    assert!(
        preview.next_cursor.is_none(),
        "a zero-edit export preview must be terminal"
    );

    let original = f.server.proposals().next().unwrap().clone();
    assert_eq!(
        f.server
            .accept_proposal(id, "not-the-reviewed-plan-hash")
            .unwrap_err(),
        McpError::PlanHashMismatch(id)
    );
    assert_eq!(f.server.proposals().next(), Some(&original));
    assert_eq!(f.read("out.html"), EXISTING_HTML);

    make_source_stale(&mut f);
    let McpError::Apply(failure) = f.accept(id).unwrap_err() else {
        panic!("a stale source must reach the revision gate")
    };
    assert_eq!(failure.code, ErrorCode::RevisionConflict);
    assert_eq!(f.read("out.html"), EXISTING_HTML);
    assert_eq!(f.read("a.md"), b"# A\n", "the user edit stayed in memory");
    assert_eq!(
        f.server.proposals().next(),
        Some(&original),
        "a failed acceptance must retain the exact proposal"
    );
    assert!(matches!(
        f.server.review_manifests()[0].status,
        PreviewStatus::Stale { .. }
    ));
}

#[test]
fn review_accept_rechecks_the_output_fingerprint_before_starting_pandoc() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[("a.md", b"# A\n"), ("out.html", EXISTING_HTML)],
    );
    let id = submit_export(&mut f, overwrite_args("out.html", "html", None));
    std::fs::write(f.root.join("out.html"), "changed during review").unwrap();

    let McpError::Apply(failure) = f.accept(id).unwrap_err() else {
        panic!("a changed artifact must reach the output fingerprint gate")
    };
    assert_eq!(failure.code, ErrorCode::DiskConflict);
    assert_eq!(f.read("out.html"), b"changed during review");
    assert_eq!(f.server.proposals().count(), 1);
}

#[test]
fn review_submission_rechecks_a_supplied_output_fingerprint() {
    let mut f = fixture(
        WriteMode::ReviewRequired,
        &[("a.md", b"# A\n"), ("out.html", EXISTING_HTML)],
    );
    let failure = f.fail(
        "doc_export",
        overwrite_args("out.html", "html", Some(&"0".repeat(64))),
    );
    assert_eq!(failure.code(), "DISK_CONFLICT");
    assert_eq!(f.read("out.html"), EXISTING_HTML);
    assert_eq!(f.server.proposals().count(), 0);
}

#[cfg(unix)]
const FAKE_OUTPUT: &[u8] = b"synthetic pandoc artifact\n";

/// The fake Pandoc: writes a synthetic artifact to its `--output=`, after
/// running `mutation` (shell text baked in at build time, because the bundled
/// tools start with an empty environment).
#[cfg(unix)]
fn fake_pandoc(mutation: &str) -> String {
    format!(
        r#"out=""
for arg in "$@"; do
    case "$arg" in
        --output=*) out="${{arg#--output=}}" ;;
    esac
done
[ -n "$out" ] || exit 64
cat > /dev/null
{mutation}
printf '%s\n' 'synthetic pandoc artifact' > "$out""#
    )
}

#[cfg(unix)]
enum FakeMutation<'a> {
    Replace(&'a Path, &'a str),
    Delete(&'a Path),
    Create(&'a Path, &'a str),
}

#[cfg(unix)]
fn quoted(path: &Path) -> String {
    format!("'{}'", path.display())
}

#[cfg(unix)]
fn with_fake_pandoc<R>(
    mutation: Option<FakeMutation<'_>>,
    run: impl FnOnce(&Arc<dyn ExportEnvironment>) -> R,
) -> R {
    let script = match mutation {
        None => String::new(),
        Some(FakeMutation::Replace(target, content) | FakeMutation::Create(target, content)) => {
            format!("printf '%s' '{content}' > {}", quoted(target))
        }
        Some(FakeMutation::Delete(target)) => format!("rm -f -- {}", quoted(target)),
    };
    let runtime = FakeRuntime::new(&fake_pandoc(&script), TYPST_RECORDER).unwrap();
    let environment: Arc<dyn ExportEnvironment> = Arc::new(BundledEnvironment::at(&runtime.root));
    run(&environment)
}

/// A fixture whose server exports through `environment`.
#[cfg(unix)]
fn fixture_in(
    environment: &Arc<dyn ExportEnvironment>,
    mode: WriteMode,
    files: &[(&str, &[u8])],
) -> Fixture {
    let mut f = fixture(mode, files);
    f.server.set_export_environment(environment.clone());
    f
}

#[cfg(unix)]
fn assert_no_staging_files(root: &Path) {
    for entry in fs::read_dir(root).unwrap() {
        let name = entry.unwrap().file_name();
        assert!(
            !name.to_string_lossy().starts_with(".pica-"),
            "staged output was not cleaned up: {}",
            PathBuf::from(&name).display()
        );
    }
}

#[cfg(unix)]
#[test]
fn the_advertised_plain_format_exports_an_artifact() {
    with_fake_pandoc(None, |environment| {
        let mut f = fixture_in(environment, WriteMode::ReadOnly, &[("a.md", b"# A\n")]);
        let listed = f.rpc("tools/list", json!({}));
        let export = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "doc_export")
            .unwrap();
        assert_eq!(
            export["inputSchema"]["properties"]["format"]["enum"],
            json!([
                "html", "pdf", "docx", "epub", "odt", "rtf", "latex", "typst", "pptx", "plain",
                "markdown"
            ])
        );
        f.ok(
            "doc_export",
            json!({"path": "a.md", "format": "plain", "output_path": "out.txt"}),
        );
        assert_eq!(f.read("out.txt"), FAKE_OUTPUT);
    });
}

#[cfg(unix)]
#[test]
fn accepted_review_overwrite_exports_and_replaces_the_fingerprinted_bytes() {
    with_fake_pandoc(None, |environment| {
        let mut f = fixture_in(
            environment,
            WriteMode::ReviewRequired,
            &[("a.md", b"# A\n"), ("out.html", EXISTING_HTML)],
        );
        let id = submit_export(&mut f, overwrite_args("out.html", "html", None));
        assert_eq!(f.read("out.html"), EXISTING_HTML);
        assert_eq!(
            f.server.accept_proposal(id, "wrong-hash").unwrap_err(),
            McpError::PlanHashMismatch(id)
        );
        assert_eq!(f.read("out.html"), EXISTING_HTML);

        let outcome = f.accept(id).unwrap();
        assert!(matches!(
            outcome,
            pica_mcp::ProposalOutcome::Exported { .. }
        ));
        assert_eq!(f.read("out.html"), FAKE_OUTPUT);
        assert_eq!(f.server.proposals().count(), 0);
    });
}

#[cfg(unix)]
#[test]
fn auto_apply_overwrite_requires_a_valid_current_fingerprint() {
    with_fake_pandoc(None, |environment| {
        let mut f = fixture_in(
            environment,
            WriteMode::AutoApply,
            &[("a.md", b"# A\n"), ("out.docx", EXISTING_DOCX)],
        );
        let missing = f.fail("doc_export", overwrite_args("out.docx", "docx", None));
        assert_eq!(missing.code(), "INVALID_ARGUMENT");
        assert_eq!(f.read("out.docx"), EXISTING_DOCX);

        let uppercase = "A".repeat(64);
        for malformed in ["abc", uppercase.as_str()] {
            let reply = f.fail(
                "doc_export",
                overwrite_args("out.docx", "docx", Some(malformed)),
            );
            assert_eq!(reply.code(), "INVALID_ARGUMENT");
            assert_eq!(f.read("out.docx"), EXISTING_DOCX);
        }

        let wrong = "0".repeat(64);
        let mismatch = f.fail(
            "doc_export",
            overwrite_args("out.docx", "docx", Some(&wrong)),
        );
        assert_eq!(mismatch.code(), "DISK_CONFLICT");
        assert_eq!(f.read("out.docx"), EXISTING_DOCX);

        let expected = fingerprint(EXISTING_DOCX);
        let reply = f.ok(
            "doc_export",
            overwrite_args("out.docx", "docx", Some(&expected)),
        );
        assert_eq!(reply["status"], "exported");
        assert_eq!(reply["bytes"], FAKE_OUTPUT.len() as u64);
        assert_eq!(f.read("out.docx"), FAKE_OUTPUT);
    });
}

#[cfg(unix)]
#[test]
fn create_new_is_immediate_in_every_mode_and_allows_hidden_and_ignored_directories() {
    with_fake_pandoc(None, |environment| {
        for (mode, format, output) in [
            (WriteMode::ReadOnly, "html", ".隐藏/导出🙂.html"),
            (WriteMode::ReviewRequired, "docx", "ignored/审阅🙂.docx"),
            (WriteMode::AutoApply, "html", "dist/新規🙂.html"),
        ] {
            let mut f = fixture_in(
                environment,
                mode,
                &[("a.md", b"# A\n"), (".gitignore", b"ignored/\n")],
            );
            let reply = f.ok(
                "doc_export",
                json!({"path": "a.md", "format": format, "output_path": output}),
            );
            assert_eq!(reply["status"], "exported", "mode {}", mode.as_str());
            assert_eq!(reply["output_path"], output);
            assert_eq!(f.read(output), FAKE_OUTPUT);
            assert_eq!(
                f.server.proposals().count(),
                0,
                "create-new must not enter review in {}",
                mode.as_str()
            );
        }
    });
}

#[cfg(unix)]
#[test]
fn replacement_during_export_is_detected_before_publication() {
    const EXTERNAL: &str = "external replacement\n";
    let mut f = fixture(
        WriteMode::AutoApply,
        &[("a.md", b"# A\n"), ("out.html", EXISTING_HTML)],
    );
    let target = f.root.join("out.html");
    with_fake_pandoc(
        Some(FakeMutation::Replace(&target, EXTERNAL)),
        |environment| {
            f.server.set_export_environment(environment.clone());
            let expected = fingerprint(EXISTING_HTML);
            let reply = f.fail(
                "doc_export",
                overwrite_args("out.html", "html", Some(&expected)),
            );
            assert_eq!(reply.code(), "DISK_CONFLICT");
            assert_eq!(f.read("out.html"), EXTERNAL.as_bytes());
            assert_no_staging_files(&f.root);
        },
    );
}

#[cfg(unix)]
#[test]
fn deletion_during_export_is_detected_before_publication() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[("a.md", b"# A\n"), ("out.html", EXISTING_HTML)],
    );
    let target = f.root.join("out.html");
    with_fake_pandoc(Some(FakeMutation::Delete(&target)), |environment| {
        f.server.set_export_environment(environment.clone());
        let expected = fingerprint(EXISTING_HTML);
        let reply = f.fail(
            "doc_export",
            overwrite_args("out.html", "html", Some(&expected)),
        );
        assert_eq!(reply.code(), "DISK_CONFLICT");
        assert!(!target.exists(), "the deleted target was republished");
        assert_no_staging_files(&f.root);
    });
}

#[cfg(unix)]
#[test]
fn creation_during_create_new_export_fails_atomically_and_preserves_external_bytes() {
    const EXTERNAL: &str = "externally created first\n";
    let mut f = fixture(WriteMode::ReadOnly, &[("a.md", b"# A\n")]);
    let target = f.root.join("out.docx");
    with_fake_pandoc(
        Some(FakeMutation::Create(&target, EXTERNAL)),
        |environment| {
            f.server.set_export_environment(environment.clone());
            let reply = f.fail(
                "doc_export",
                json!({"path": "a.md", "format": "docx", "output_path": "out.docx"}),
            );
            assert_eq!(reply.code(), "ALREADY_EXISTS");
            assert_eq!(
                reply.content["current_output_fingerprint"],
                fingerprint(EXTERNAL.as_bytes())
            );
            assert_eq!(f.read("out.docx"), EXTERNAL.as_bytes());
            assert_eq!(f.server.proposals().count(), 0);
            assert_no_staging_files(&f.root);
        },
    );
}

#[test]
fn directories_lexical_git_paths_and_lexical_source_aliases_are_rejected() {
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", b"# A\n")]);
    std::fs::create_dir(f.root.join("directory.html")).unwrap();
    let directory = f.fail(
        "doc_export",
        json!({"path": "a.md", "format": "html", "output_path": "directory.html"}),
    );
    assert_eq!(directory.code(), "INVALID_PATH");

    for output in [".git/out.html", "nested/.git/out.html"] {
        let reply = f.fail(
            "doc_export",
            json!({"path": "a.md", "format": "html", "output_path": output}),
        );
        assert_eq!(reply.code(), "INVALID_PATH", "output {output}");
    }

    let lexical = f.fail(
        "doc_export",
        json!({"path": "a.md", "format": "html", "output_path": "./a.md"}),
    );
    assert_eq!(lexical.code(), "INVALID_ARGUMENT");
    assert_eq!(f.read("a.md"), b"# A\n");
}

#[cfg(unix)]
#[test]
fn symlink_and_hard_link_outputs_cannot_alias_the_open_source() {
    use std::os::unix::fs::symlink;

    let mut f = fixture(
        WriteMode::AutoApply,
        &[("a.md", b"# A\n"), ("other.md", EXISTING_MARKDOWN)],
    );
    symlink(f.root.join("a.md"), f.root.join("symlink.html")).unwrap();
    fs::hard_link(f.root.join("a.md"), f.root.join("hard-link.html")).unwrap();
    let expected = fingerprint(b"# A\n");
    for output in ["symlink.html", "hard-link.html"] {
        let reply = f.fail(
            "doc_export",
            overwrite_args(output, "html", Some(&expected)),
        );
        assert_eq!(reply.code(), "INVALID_ARGUMENT", "output {output}");
    }
    assert_eq!(f.read("a.md"), b"# A\n");

    symlink(f.root.join("other.md"), f.root.join("markdown-alias.html")).unwrap();
    let markdown = f.fail(
        "doc_export",
        overwrite_args(
            "markdown-alias.html",
            "html",
            Some(&fingerprint(EXISTING_MARKDOWN)),
        ),
    );
    assert_eq!(markdown.code(), "ALREADY_EXISTS");
    assert_eq!(f.read("other.md"), EXISTING_MARKDOWN);

    std::fs::create_dir(f.root.join(".git")).unwrap();
    symlink(f.root.join(".git"), f.root.join("git-link")).unwrap();
    let git = f.fail(
        "doc_export",
        json!({"path": "a.md", "format": "html", "output_path": "git-link/out.html"}),
    );
    assert_eq!(git.code(), "INVALID_PATH");
    assert!(!f.root.join(".git/out.html").exists());
}

#[cfg(unix)]
#[test]
fn staged_live_export_cancel_keeps_the_review_and_rechecks_the_output_on_retry() {
    use pica_export::CancelToken;
    use pica_mcp::{LiveAgent, LiveMessage, McpServer};

    fn request(
        server: &mut McpServer,
        session: u64,
        agent: &LiveAgent,
        method: &str,
        params: Value,
    ) -> LiveMessage {
        let request = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
        server.handle_live_message_as(session, agent.clone(), &request.to_string())
    }

    fn result(message: LiveMessage) -> Value {
        let LiveMessage::Response(Some(response)) = message else {
            panic!("expected an immediate authorization or metadata response")
        };
        serde_json::from_str::<Value>(&response).unwrap()["result"]["structuredContent"].clone()
    }

    with_fake_pandoc(None, |environment| {
        let mut f = fixture_in(
            environment,
            WriteMode::ReviewRequired,
            &[("a.md", b"# hello\n"), ("out.html", b"old")],
        );
        let author = LiveAgent::Author("author".into());
        let reviewer = LiveAgent::Reviewer("reviewer".into());
        f.server.enable_live();
        f.server.set_agent_review(true);
        for (session, agent) in [(1, &author), (2, &reviewer)] {
            request(
                &mut f.server,
                session,
                agent,
                "initialize",
                json!({"protocolVersion":"2025-06-18"}),
            );
        }
        let offered = result(request(
            &mut f.server,
            1,
            &author,
            "tools/call",
            json!({
                "name": "doc_export",
                "arguments": {"path":"a.md", "format":"html", "output_path":"out.html", "overwrite":true}
            }),
        ));
        let id = offered["proposal_id"].as_u64().unwrap();
        let page = result(request(
            &mut f.server,
            2,
            &reviewer,
            "tools/call",
            json!({
                "name":"proposal_read", "arguments":{"proposal_id":id}
            }),
        ));
        assert!(page["next_cursor"].is_null());
        let params = json!({
            "name": "proposal_accept",
            "arguments": {"proposal_id":id, "expected_plan_hash":page["plan_hash"], "expected_base_revisions":page["base_revisions"]}
        });
        let LiveMessage::Export(job) =
            request(&mut f.server, 2, &reviewer, "tools/call", params.clone())
        else {
            panic!("expected review-bound export work");
        };
        let staged = job.run(&CancelToken::new());
        assert_eq!(f.read("out.html"), b"old");
        assert!(staged.cancel().contains("CANCELLED"));
        assert_eq!(f.server.proposals().count(), 1);
        assert_no_staging_files(&f.root);

        let LiveMessage::Export(job) = request(&mut f.server, 2, &reviewer, "tools/call", params)
        else {
            panic!("the exact review remains available");
        };
        let staged = job.run(&CancelToken::new());
        std::fs::write(f.root.join("out.html"), "external").unwrap();
        let (_, error) = f.server.complete_live_export(2, reviewer, staged);
        assert!(error.is_some());
        assert_eq!(f.read("out.html"), b"external");
        assert_eq!(f.server.proposals().count(), 1);
        assert_no_staging_files(&f.root);
    });
}
