//! Look-alike converters in every place the old discovery searched are never
//! started: the bundled runtime is the only one.
#![cfg(unix)]
// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use pica_export::testing::FakeRuntime;
use pica_export::{
    AstOptions, BundledEnvironment, ExportEnvironment, ExportFormat, ExportRequest, to_pandoc,
};
use pica_markdown::{DialectFlags, SyntaxTree};
use tempfile::TempDir;

/// A decoy that leaves a marker next to itself when it runs.
fn decoy(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let marker = path.with_extension("ran");
    fs::write(
        path,
        format!("#!/bin/sh\necho ran > '{}'\nexit 0\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn decoys_in_env_path_home_and_old_settings_are_never_run() {
    let places = TempDir::new().unwrap();
    let home = places.path().join("home");
    let path_dir = places.path().join("on-path");
    let env_pandoc = places.path().join("env/pandoc");
    let setting_pandoc = places.path().join("setting/pandoc");
    let mut decoys = vec![env_pandoc.clone(), setting_pandoc.clone()];
    for dir in [".local/bin", "bin", ".cabal/bin", ".ghcup/bin"] {
        for tool in ["pandoc", "typst", "xelatex"] {
            decoys.push(home.join(dir).join(tool));
        }
    }
    for tool in ["pandoc", "typst", "xelatex", "lualatex", "weasyprint"] {
        decoys.push(path_dir.join(tool));
    }
    for path in &decoys {
        decoy(path);
    }

    let fake = FakeRuntime::recording().unwrap();
    let environment = BundledEnvironment::at(&fake.root);
    let markdown = "# 标题 😀\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let document = to_pandoc(&tree, markdown, &AstOptions::default());
    let out = TempDir::new().unwrap();
    let path_value = format!(
        "{}:{}",
        path_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    temp_env::with_vars(
        [
            ("PANDOC", Some(env_pandoc.to_str().unwrap())),
            ("HOME", Some(home.to_str().unwrap())),
            ("PATH", Some(path_value.as_str())),
            ("PICA_PANDOC", Some(setting_pandoc.to_str().unwrap())),
        ],
        || {
            let ready = environment.status().ready().cloned().unwrap();
            for (format, name) in [(ExportFormat::Html, "a.html"), (ExportFormat::Pdf, "a.pdf")] {
                let output = out.path().join(name);
                environment
                    .run(
                        &ready,
                        &ExportRequest {
                            document: &document,
                            format,
                            output: &output,
                            standalone: true,
                            resource_paths: &[],
                            stylesheets: &[],
                            embed_resources: false,
                            staging_root: None,
                            metadata: &[],
                            timeout: Duration::from_secs(20),
                            cancel: None,
                        },
                    )
                    .unwrap();
                assert!(output.is_file(), "{name}");
            }
        },
    );

    for path in &decoys {
        assert!(
            !path.with_extension("ran").exists(),
            "{} was started",
            path.display()
        );
    }
    // The bundled tools did the work.
    assert!(fake.bin().join("args.txt").exists());
    assert!(fake.bin().join("typst-args.txt").exists());
}
