//! The bundled runtime fails closed: every way it can be wrong is a state
//! other than `Ready`, never a fallback to something else.
#![cfg(unix)]
// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::os::unix::fs::PermissionsExt;

use pica_export::testing::{FakeRuntime, ManifestOptions};
use pica_export::{ExportError, RuntimeStatus, require_ready};

fn assert_missing(status: &RuntimeStatus) {
    assert!(
        matches!(status, RuntimeStatus::Missing { .. }),
        "{status:?}"
    );
}

fn assert_corrupt(status: &RuntimeStatus) {
    assert!(
        matches!(status, RuntimeStatus::Corrupt { .. }),
        "{status:?}"
    );
}

fn assert_incompatible(status: &RuntimeStatus) {
    assert!(
        matches!(status, RuntimeStatus::Incompatible { .. }),
        "{status:?}"
    );
}

#[test]
fn an_intact_runtime_is_ready_with_the_pinned_versions() {
    let fake = FakeRuntime::recording().unwrap();
    let status = fake.status();
    let ready = status.ready().unwrap();
    assert_eq!(ready.pandoc().version, pica_export::PANDOC_VERSION);
    assert_eq!(ready.typst().version, pica_export::TYPST_VERSION);
    assert_eq!(ready.pandoc().path, fake.root.join("bin/pandoc"));
    assert!(require_ready(&status).is_ok());
}

#[test]
fn a_missing_runtime_directory_manifest_or_file_is_missing() {
    let fake = FakeRuntime::recording().unwrap();
    fs::remove_file(fake.root.join("bin/typst")).unwrap();
    assert_missing(&fake.status());

    let fake = FakeRuntime::recording().unwrap();
    fs::remove_file(fake.root.join("runtime.toml")).unwrap();
    assert_missing(&fake.status());

    let fake = FakeRuntime::recording().unwrap();
    fs::remove_dir_all(&fake.root).unwrap();
    assert_missing(&fake.status());

    let fake = FakeRuntime::recording().unwrap();
    fs::remove_file(fake.root.join("fonts/Test-Regular.otf")).unwrap();
    assert_missing(&fake.status());
}

#[test]
fn a_directory_instead_of_a_file_is_corrupt() {
    let fake = FakeRuntime::recording().unwrap();
    fs::remove_file(fake.root.join("bin/pandoc")).unwrap();
    fs::create_dir(fake.root.join("bin/pandoc")).unwrap();
    assert_corrupt(&fake.status());
}

#[test]
fn a_non_executable_tool_is_corrupt() {
    let fake = FakeRuntime::recording().unwrap();
    fs::set_permissions(
        fake.root.join("bin/pandoc"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert_corrupt(&fake.status());
}

#[test]
fn a_changed_file_fails_its_digest() {
    for relative in [
        "bin/pandoc",
        "fonts/Test-Regular.otf",
        "pandoc-data/templates/template.typst",
    ] {
        let fake = FakeRuntime::recording().unwrap();
        let path = fake.root.join(relative);
        let mut bytes = fs::read(&path).unwrap();
        bytes.push(b'#');
        fs::write(&path, bytes).unwrap();
        assert_corrupt(&fake.status());
    }
}

#[test]
fn an_unlisted_file_or_link_in_the_runtime_is_corrupt() {
    let fake = FakeRuntime::recording().unwrap();
    fs::write(fake.root.join("fonts/Sneaky-Bold.otf"), "x").unwrap();
    assert_corrupt(&fake.status());

    let fake = FakeRuntime::recording().unwrap();
    fs::write(fake.root.join("pandoc-data/templates/default.docx"), "x").unwrap();
    assert_corrupt(&fake.status());

    let fake = FakeRuntime::recording().unwrap();
    std::os::unix::fs::symlink("/usr/bin/true", fake.root.join("fonts/link.otf")).unwrap();
    assert_corrupt(&fake.status());

    // Licence texts are allowed without being listed.
    let fake = FakeRuntime::recording().unwrap();
    fs::write(fake.root.join("licenses/EXTRA.txt"), "x").unwrap();
    assert!(fake.status().ready().is_some());
}

#[test]
fn a_symlinked_tool_is_corrupt() {
    let fake = FakeRuntime::recording().unwrap();
    let path = fake.root.join("bin/typst");
    let real = fake.root.join("licenses/typst-real");
    fs::rename(&path, &real).unwrap();
    std::os::unix::fs::symlink(&real, &path).unwrap();
    assert_corrupt(&fake.status());
}

#[test]
fn a_tool_that_reports_another_version_is_incompatible() {
    let fake = FakeRuntime::recording().unwrap();
    let path = fake.root.join("bin/pandoc");
    let script = fs::read_to_string(&path)
        .unwrap()
        .replace("pandoc 3.14", "pandoc 3.1.9");
    fs::write(&path, script).unwrap();
    fake.seal(&ManifestOptions::default()).unwrap();
    assert_incompatible(&fake.status());

    let fake = FakeRuntime::recording().unwrap();
    let path = fake.root.join("bin/typst");
    let script = fs::read_to_string(&path)
        .unwrap()
        .replace("typst 0.15.1", "typst 0.14.0");
    fs::write(&path, script).unwrap();
    fake.seal(&ManifestOptions::default()).unwrap();
    assert_incompatible(&fake.status());

    let fake = FakeRuntime::recording().unwrap();
    let path = fake.root.join("bin/pandoc");
    fs::write(&path, "#!/bin/sh\necho 'something else 3.14'\n").unwrap();
    fake.seal(&ManifestOptions::default()).unwrap();
    assert_incompatible(&fake.status());
}

#[test]
fn a_tool_that_cannot_start_is_not_ready() {
    let fake = FakeRuntime::recording().unwrap();
    fs::write(fake.root.join("bin/pandoc"), "not a program").unwrap();
    fake.seal(&ManifestOptions::default()).unwrap();
    assert!(fake.status().ready().is_none());
}

#[test]
fn a_manifest_that_pins_other_versions_schema_or_platform_is_incompatible() {
    let fake = FakeRuntime::recording().unwrap();
    fake.seal(&ManifestOptions {
        pandoc_version: "3.1.9".into(),
        ..ManifestOptions::default()
    })
    .unwrap();
    assert_incompatible(&fake.status());

    fake.seal(&ManifestOptions {
        typst_version: "0.99.0".into(),
        ..ManifestOptions::default()
    })
    .unwrap();
    assert_incompatible(&fake.status());

    fake.seal(&ManifestOptions {
        schema: 2,
        ..ManifestOptions::default()
    })
    .unwrap();
    assert_incompatible(&fake.status());

    fake.seal(&ManifestOptions {
        target: "riscv64-unknown-plan9".into(),
        ..ManifestOptions::default()
    })
    .unwrap();
    assert_incompatible(&fake.status());
}

#[test]
fn a_garbled_or_escaping_manifest_is_corrupt() {
    let fake = FakeRuntime::recording().unwrap();
    fs::write(fake.root.join("runtime.toml"), "schema = [").unwrap();
    assert_corrupt(&fake.status());

    let fake = FakeRuntime::recording().unwrap();
    let manifest = fs::read_to_string(fake.root.join("runtime.toml")).unwrap();
    fs::write(
        fake.root.join("runtime.toml"),
        format!(
            "{manifest}[[file]]\npath = \"../outside.otf\"\nsha256 = \"{}\"\n",
            "0".repeat(64)
        ),
    )
    .unwrap();
    assert_corrupt(&fake.status());

    let fake = FakeRuntime::recording().unwrap();
    let manifest = fs::read_to_string(fake.root.join("runtime.toml")).unwrap();
    fs::write(
        fake.root.join("runtime.toml"),
        manifest.replacen("path = \"bin/pandoc\"", "path = \"/usr/bin/true\"", 1),
    )
    .unwrap();
    assert_corrupt(&fake.status());
}

#[test]
fn a_manifest_without_the_template_or_fonts_is_not_usable() {
    let fake = FakeRuntime::recording().unwrap();
    let manifest = fs::read_to_string(fake.root.join("runtime.toml")).unwrap();
    let without_font = manifest
        .split("[[file]]")
        .filter(|block| !block.contains("fonts/"))
        .collect::<Vec<_>>()
        .join("[[file]]");
    fs::write(fake.root.join("runtime.toml"), without_font).unwrap();
    assert!(fake.status().ready().is_none());
}

#[test]
fn the_digests_are_computed_once_and_a_retry_checks_again() {
    let fake = FakeRuntime::recording().unwrap();
    let runtime = fake.runtime();
    assert!(runtime.status().ready().is_some());
    fs::write(fake.root.join("fonts/Test-Regular.otf"), "damaged").unwrap();
    assert!(
        runtime.status().ready().is_some(),
        "the cached result is reused"
    );
    assert_corrupt(&runtime.recheck());
    assert_corrupt(&runtime.status());
    assert_corrupt(&fake.runtime().status());
}

#[test]
fn a_runtime_that_is_not_ready_refuses_every_export() {
    let fake = FakeRuntime::recording().unwrap();
    fs::remove_file(fake.root.join("bin/typst")).unwrap();
    let status = fake.status();
    match require_ready(&status) {
        Err(ExportError::RuntimeUnavailable { detail }) => assert!(detail.contains("bin/typst")),
        other => panic!("{other:?}"),
    }
}
