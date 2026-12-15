//! `pica export-site`: the dry run, the refusals and a run through a fake
//! installed runtime.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

use crate::common::{run, s, workspace};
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
    assert!(!dir.path().join(".pica-cache").exists());
}

#[test]
fn a_dry_run_lists_the_pages_that_are_not_published() {
    let dir = workspace(&[
        ("笔记/周报 🙂.md", b"# W\n"),
        ("草稿 1.md", b"---\ndraft: true\n---\n# D\n"),
        ("私人/a.md", b"# P\n"),
        ("a.md", b"# A\n"),
        (".pica-site.toml", "hidden = [\"私人/\"]\n".as_bytes()),
    ]);
    let out = tempfile::tempdir().unwrap();
    let r = run(&[
        "export-site",
        "--workspace",
        s(dir.path()),
        "-o",
        s(&out.path().join("site")),
        "--dry-run",
    ]);
    r.result.unwrap();
    let lines: Vec<&str> = r.stdout.lines().collect();
    assert!(lines.contains(&"(hidden) 草稿 1.md"), "{lines:?}");
    assert!(lines.contains(&"(hidden) 私人/a.md"), "{lines:?}");
    assert_eq!(lines.last(), Some(&"2 page(s) not published"));
    assert!(!lines.iter().any(|line| line.starts_with("私人/a.md ->")));
}

#[test]
fn a_dry_run_warns_about_unmatched_entries_and_unclear_front_matter() {
    let dir = workspace(&[
        ("a.md", b"# A\n"),
        ("不清 🙂.md", b"---\npublish: maybe\n---\n# x\n"),
        (".pica-site.toml", "hidden = [\"拼错 🙂.md\"]\n".as_bytes()),
    ]);
    let out = tempfile::tempdir().unwrap();
    let r = run(&[
        "export-site",
        "--workspace",
        s(dir.path()),
        "-o",
        s(&out.path().join("site")),
        "--dry-run",
    ]);
    r.result.unwrap();
    let lines: Vec<&str> = r.stdout.lines().collect();
    assert!(
        lines.contains(&"(hidden) 不清 🙂.md (front matter unclear)"),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"warning: .pica-site.toml: 拼错 🙂.md matches nothing in the workspace"),
        "{lines:?}"
    );
}

#[test]
fn a_corrupt_site_config_refuses_the_export() {
    let dir = workspace(&[("a.md", b"# A\n"), (".pica-site.toml", b"hidden = [")]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    for extra in [&["--dry-run"][..], &[][..]] {
        let mut args = vec!["export-site", "--workspace", s(dir.path()), "-o", s(&site)];
        args.extend_from_slice(extra);
        let error = run(&args).result.unwrap_err();
        assert!(error.one_line().contains(".pica-site.toml"), "{error}");
    }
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
    use crate::common::Installed;
    use pica_export::testing::FakeRuntime;

    #[test]
    fn full_exports_keep_reusable_html_out_of_git_and_the_exported_site() {
        let runtime = FakeRuntime::recording().unwrap();
        let notes = workspace(&[("a.md", b"# A\n")]);
        let out = tempfile::tempdir().unwrap();
        let site = out.path().join("site");
        let app_cache = out.path().join("application");
        let export = || {
            // Use fresh installations of the same fake conversion runtime.
            // The application cache and the workspace persist across commands.
            let installed = Installed::new(&runtime);
            let output = installed
                .command()
                .env("PICA_DATA_DIR", &app_cache)
                .args([
                    "export-site",
                    "--workspace",
                    s(notes.path()),
                    "-o",
                    s(&site),
                ])
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            installed
        };
        let clean_runtime = Installed::new(&runtime);
        let runtime_files =
            |installation: &Installed| std::fs::read_dir(installation.bin()).unwrap().count();
        let cold = export();
        let original = std::fs::read(site.join("a.html")).unwrap();
        assert!(runtime_files(&cold) > runtime_files(&clean_runtime));
        let warm = export();
        assert_eq!(runtime_files(&warm), runtime_files(&clean_runtime));
        assert_eq!(std::fs::read(site.join("a.html")).unwrap(), original);
        assert!(!site.join(".pica-cache").exists());

        let git = |arguments: &[&str]| {
            std::process::Command::new("git")
                .args(["-C", s(notes.path())])
                .args(arguments)
                .output()
                .unwrap()
        };
        assert!(git(&["init", "--quiet"]).status.success());
        assert!(
            git(&[
                "check-ignore",
                "--quiet",
                ".pica-cache/site-html/.gitignore"
            ])
            .status
            .success()
        );
        let status = git(&["status", "--porcelain", "--untracked-files=all"]);
        assert!(status.status.success(), "{status:?}");
        assert_eq!(status.stdout, b"?? a.md\n");
    }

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
