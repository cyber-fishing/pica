//! The installed `runtime.toml`: what a packaged export runtime promises.
//!
//! The build embeds version pins from the repository manifest. The installed
//! manifest must match those pins.

use std::path::{Component, Path};

use serde::Deserialize;

/// The only manifest schema this build understands.
pub(crate) const SCHEMA: u32 = 1;
/// The Pandoc version this Pica build is validated against.
pub const PANDOC_VERSION: &str = env!("PICA_PINNED_PANDOC_VERSION");
/// The Typst version this Pica build is validated against.
pub const TYPST_VERSION: &str = env!("PICA_PINNED_TYPST_VERSION");

/// The runtime's directory, relative to the install location.
pub(crate) const RUNTIME_DIR: &str = "export-runtime";
/// The manifest's file name inside the runtime directory.
pub(crate) const MANIFEST_FILE: &str = "runtime.toml";
/// Upstream licence texts; unlisted on purpose, they are never executed.
pub(crate) const LICENSES_DIR: &str = "licenses";
/// Pandoc's `--data-dir`.
pub(crate) const DATA_DIR: &str = "pandoc-data";
/// Bundled fonts: the only fonts a PDF may use.
pub(crate) const FONTS_DIR: &str = "fonts";
/// Pica's Typst page and font setup, installed as the `template.typst` partial
/// of Pandoc's Typst writer; `--data-dir` is what makes Pandoc pick it up.
pub(crate) const TYPST_PARTIAL: &str = "pandoc-data/templates/template.typst";

/// An installed executable and the digest it was packaged with.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Tool {
    pub version: String,
    pub path: String,
    pub sha256: String,
}

/// Any other file the export relies on.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub path: String,
    pub sha256: String,
}

/// `runtime.toml`, schema 1.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub schema: u32,
    pub target: String,
    pub pandoc: Tool,
    pub typst: Tool,
    #[serde(default)]
    pub file: Vec<Entry>,
}

impl Manifest {
    /// Every file the manifest lists, executables first.
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        [
            (self.pandoc.path.as_str(), self.pandoc.sha256.as_str()),
            (self.typst.path.as_str(), self.typst.sha256.as_str()),
        ]
        .into_iter()
        .chain(
            self.file
                .iter()
                .map(|entry| (entry.path.as_str(), entry.sha256.as_str())),
        )
    }
}

/// Whether `target` (a Rust-style triple) is the platform this build runs on.
pub(crate) fn target_matches(target: &str) -> bool {
    let arch = std::env::consts::ARCH;
    let os = if cfg!(target_os = "macos") {
        "apple-darwin"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    };
    target.starts_with(&format!("{arch}-")) && target.contains(os)
}

/// The file name of a bundled executable on this platform.
pub(crate) fn executable_path(name: &str) -> String {
    format!("bin/{name}{}", std::env::consts::EXE_SUFFIX)
}

/// A manifest path must stay inside the runtime: relative, `/`-separated,
/// made only of normal components.
pub(crate) fn is_contained(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':'])
        && Path::new(path)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_relative_paths_are_contained() {
        for good in ["bin/pandoc", "fonts/a b/字体.otf", "x"] {
            assert!(is_contained(good), "{good}");
        }
        for bad in [
            "",
            "/bin/pandoc",
            "../x",
            "a/../b",
            "./a",
            "a\\b",
            "C:/x",
            "a//..",
        ] {
            assert!(!is_contained(bad), "{bad}");
        }
    }

    #[test]
    fn a_manifest_parses_and_rejects_unknown_keys() {
        let text = r#"
schema = 1
target = "aarch64-apple-darwin"
[pandoc]
version = "3.14"
path = "bin/pandoc"
sha256 = "00"
[typst]
version = "0.15.1"
path = "bin/typst"
sha256 = "11"
[[file]]
path = "fonts/a.otf"
sha256 = "22"
"#;
        let manifest: Manifest = toml::from_str(text).unwrap();
        assert_eq!(manifest.entries().count(), 3);
        assert!(toml::from_str::<Manifest>(&format!("{text}\nextra = 1")).is_err());
    }
}
