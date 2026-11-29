//! `pica export-site`: the dry run, the refusals and a run through a fake
//! installed runtime.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::{run, s, workspace};
use pica_cli::CliError;

#[test]
fn a_dry_run_lists_pages_and_generated_files_and_writes_nothing() {
    let dir = workspace(&[
        ("笔记/周报 🙂.md", b"# W\n"),
        (".pica-x/hidden.md", b"# no\n"),
        ("a.md", b"# A\n"),
    ]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let r = run(&[
        "export-site",
        "--workspace",
        s(dir.path()),
        "-o",
        s(&site),
        "--base-url",
        "https://example.org/repo/",
        "--dry-run",
    ]);
    r.result.unwrap();
    assert_eq!(
        r.stdout.lines().collect::<Vec<_>>(),
        [
            "a.md -> a.html",
            "笔记/周报 🙂.md -> 笔记/周报 🙂.html",
            "(generated) index.html",
            "(generated) 笔记/index.html",
            "(generated) 404.html",
            "(generated) site.json",
            "(generated) sitemap.xml",
            "(generated) .nojekyll",
            "(generated) .pica-site",
        ]
    );
    assert!(!site.exists());
}

#[test]
fn a_missing_runtime_fails_closed_and_writes_nothing() {
    let dir = workspace(&[("a.md", b"# A\n")]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let r = run(&["export-site", "--workspace", s(dir.path()), "-o", s(&site)]);
    let error = r.result.unwrap_err();
    assert!(matches!(error, CliError::Export(_)), "{error}");
    assert!(error.one_line().contains("reinstall Pica"), "{error}");
    assert!(!site.exists());
}

#[cfg(unix)]
mod installed {
    use super::*;
    use common::Installed;
    use pica_export::testing::FakeRuntime;

    #[test]
    fn the_bundled_pandoc_writes_every_page_and_notes_are_never_overwritten() {
        let runtime = FakeRuntime::recording().unwrap();
        let installed = Installed::new(&runtime);
        let dir = workspace(&[
            (
                "首页.md",
                "# 首页\n\n[去](子/页 2.md) [断](none.md)\n"
                    .replace("页 2", "页%202")
                    .as_bytes(),
            ),
            ("子/页 2.md", b"# P\n"),
        ]);
        let out = tempfile::tempdir().unwrap();
        let site = out.path().join("site");
        let result = installed
            .command()
            .args(["export-site", "--workspace", s(dir.path()), "-o", s(&site)])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(0), "{result:?}");
        let stdout = String::from_utf8(result.stdout).unwrap();
        assert!(
            stdout.contains("warning: 首页.md: broken link: none.md"),
            "{stdout}"
        );
        assert!(stdout.contains("wrote 2 page(s)"), "{stdout}");
        for file in [
            "index.html",
            "404.html",
            "首页.html",
            "子/页 2.html",
            ".pica-site",
        ] {
            assert!(site.join(file).is_file(), "{file}");
        }

        // The fakes write records into their own directory, which a second run
        // of the same installation would refuse; each run gets a fresh copy.
        let strict = Installed::new(&runtime)
            .command()
            .args([
                "export-site",
                "--strict",
                "--workspace",
                s(dir.path()),
                "-o",
                s(&site),
            ])
            .output()
            .unwrap();
        assert_eq!(strict.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&strict.stderr).contains("broken link"),
            "{strict:?}"
        );

        let refused = Installed::new(&runtime)
            .command()
            .args([
                "export-site",
                "--workspace",
                s(dir.path()),
                "-o",
                s(dir.path()),
            ])
            .output()
            .unwrap();
        assert_eq!(refused.status.code(), Some(2));
        assert_eq!(
            std::fs::read(dir.path().join("子/页 2.md")).unwrap(),
            b"# P\n"
        );
    }
}
