//! A fake export runtime for the tests of this crate and its front ends: shell
//! scripts instead of Pandoc and Typst, a generated `runtime.toml` and real
//! digests. Compiled only with the `test-support` feature on Unix, never into
//! a product build. No network and no real converter are involved.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::runtime::{ExportRuntime, PANDOC_VERSION, ReadyRuntime, RuntimeStatus, TYPST_VERSION};

/// What the fake `pandoc` does for anything but `--version`: records its
/// arguments (one per line) in `args.txt`, then copies stdin to `--output=`.
pub const RECORDER: &str = r#"d="${0%/*}"
: > "$d/args.txt"
for a in "$@"; do printf '%s\n' "$a" >> "$d/args.txt"; done
out=""
for a in "$@"; do case "$a" in --output=*) out="${a#--output=}";; esac; done
cat > "$out""#;

/// What the fake `typst` does: records its arguments in `typst-args.txt` (so
/// they do not overwrite Pandoc's), then writes a fake PDF to its last
/// argument.
pub const TYPST_RECORDER: &str = r#"d="${0%/*}"
: > "$d/typst-args.txt"
last=""
for a in "$@"; do printf '%s\n' "$a" >> "$d/typst-args.txt"; last="$a"; done
printf '%%PDF-fake' > "$last""#;

const FONT: &str = "fonts/Test-Regular.otf";
const TYPST_PARTIAL: &str = "pandoc-data/templates/template.typst";

/// The mutable parts of a generated manifest.
#[derive(Clone, Debug)]
pub struct ManifestOptions {
    /// The manifest schema.
    pub schema: u32,
    /// The platform the runtime claims to be built for.
    pub target: String,
    /// The Pandoc version it pins.
    pub pandoc_version: String,
    /// The Typst version it pins.
    pub typst_version: String,
}

impl Default for ManifestOptions {
    fn default() -> Self {
        let os = if cfg!(target_os = "macos") {
            "apple-darwin"
        } else {
            "unknown-linux-gnu"
        };
        Self {
            schema: 1,
            target: format!("{}-{os}", std::env::consts::ARCH),
            pandoc_version: PANDOC_VERSION.to_owned(),
            typst_version: TYPST_VERSION.to_owned(),
        }
    }
}

/// A sealed fake runtime in a temporary directory.
#[derive(Debug)]
pub struct FakeRuntime {
    _dir: TempDir,
    /// The `export-runtime` directory.
    pub root: PathBuf,
}

fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, text)
}

fn write_executable(path: &Path, body: &str) -> io::Result<()> {
    write(path, &format!("#!/bin/sh\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

/// The script of a fake tool: `--version` answers first; everything else
/// dumps its environment and working directory next to itself, then restores
/// a normal `PATH` for the body's helper programs.
fn tool_script(version_line: &str, body: &str) -> String {
    format!(
        "if [ \"$1\" = --version ]; then echo '{version_line}'; exit 0; fi\n\
         d=\"${{0%/*}}\"\n\
         /usr/bin/env > \"$d/env.txt\"\n\
         pwd > \"$d/cwd.txt\"\n\
         PATH=/usr/bin:/bin\n\
         {body}"
    )
}

/// The lower-case hex SHA-256 of a file.
///
/// # Errors
///
/// The error of reading the file.
pub fn sha256(path: &Path) -> io::Result<String> {
    Ok(Sha256::digest(fs::read(path)?)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

impl FakeRuntime {
    /// A sealed runtime whose fake Pandoc and Typst run the given bodies.
    ///
    /// # Errors
    ///
    /// Any failure to build the tree.
    pub fn new(pandoc_body: &str, typst_body: &str) -> io::Result<Self> {
        let dir = TempDir::new()?;
        let root = dir.path().join("export-runtime");
        let fake = Self { _dir: dir, root };
        write_executable(
            &fake.root.join("bin/pandoc"),
            &tool_script(&format!("pandoc {PANDOC_VERSION}"), pandoc_body),
        )?;
        write_executable(
            &fake.root.join("bin/typst"),
            &tool_script(&format!("typst {TYPST_VERSION} (fake)"), typst_body),
        )?;
        write(&fake.root.join(TYPST_PARTIAL), "// pica\n")?;
        write(&fake.root.join(FONT), "not a font")?;
        write(&fake.root.join("licenses/NOTICE.txt"), "licences")?;
        fake.seal(&ManifestOptions::default())?;
        Ok(fake)
    }

    /// A runtime whose fake Pandoc and Typst record their arguments.
    ///
    /// # Errors
    ///
    /// Any failure to build the tree.
    pub fn recording() -> io::Result<Self> {
        Self::new(RECORDER, TYPST_RECORDER)
    }

    /// The `bin` directory; the fakes write their records there.
    #[must_use]
    pub fn bin(&self) -> PathBuf {
        self.root.join("bin")
    }

    /// Writes `runtime.toml` from the files as they are now.
    ///
    /// # Errors
    ///
    /// Any failure to hash or write.
    pub fn seal(&self, options: &ManifestOptions) -> io::Result<()> {
        let digest = |relative: &str| sha256(&self.root.join(relative));
        let mut manifest = format!(
            "schema = {}\ntarget = \"{}\"\n\
             [pandoc]\nversion = \"{}\"\npath = \"bin/pandoc\"\nsha256 = \"{}\"\n\
             [typst]\nversion = \"{}\"\npath = \"bin/typst\"\nsha256 = \"{}\"\n",
            options.schema,
            options.target,
            options.pandoc_version,
            digest("bin/pandoc")?,
            options.typst_version,
            digest("bin/typst")?,
        );
        for path in [TYPST_PARTIAL, FONT] {
            manifest.push_str(&format!(
                "[[file]]\npath = \"{path}\"\nsha256 = \"{}\"\n",
                digest(path)?
            ));
        }
        write(&self.root.join("runtime.toml"), &manifest)
    }

    /// A fresh [`ExportRuntime`] over the tree.
    #[must_use]
    pub fn runtime(&self) -> ExportRuntime {
        ExportRuntime::at(&self.root)
    }

    /// The verified status of the tree, as it is now.
    #[must_use]
    pub fn status(&self) -> RuntimeStatus {
        self.runtime().status()
    }

    /// The ready runtime, when the tree verifies.
    #[must_use]
    pub fn ready(&self) -> Option<ReadyRuntime> {
        self.status().ready().cloned()
    }
}
