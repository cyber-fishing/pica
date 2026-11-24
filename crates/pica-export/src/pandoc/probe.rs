//! Probing a `pandoc` executable for its version.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::process::{Job, run};
use crate::error::ExportError;

/// The oldest supported major version.
const MIN_MAJOR: u32 = 3;

/// A pandoc version number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PandocVersion {
    /// Major version.
    pub major: u32,
    /// Minor version.
    pub minor: u32,
    /// Patch version (`0` when pandoc reports fewer components).
    pub patch: u32,
}

impl fmt::Display for PandocVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl PandocVersion {
    /// Parses a version such as `3.1.9`, `3.2` or `3.1.9-nightly`.
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|part| {
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u32>().ok()
        });
        let major = parts.next()??;
        let minor = parts.next().flatten().unwrap_or(0);
        let patch = parts.next().flatten().unwrap_or(0);
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    /// Parses the first line of `pandoc --version` (`pandoc 3.1.9`).
    fn from_first_line(line: &str) -> Option<Self> {
        let mut words = line.split_whitespace();
        let program = words.next()?;
        if !program.to_ascii_lowercase().contains("pandoc") {
            return None;
        }
        Self::parse(words.next()?)
    }
}

/// A located and verified pandoc.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PandocInfo {
    /// The executable.
    pub path: PathBuf,
    /// Its version.
    pub version: PandocVersion,
}

/// Runs `pandoc --version` and checks that it is pandoc 3 or newer.
///
/// # Errors
///
/// [`ExportError::UnsupportedVersion`] when the major version is below 3 or
/// the output is not a pandoc version line, [`ExportError::Timeout`] when it
/// does not answer within `timeout`, [`ExportError::PandocNotFound`] when the
/// path does not exist, [`ExportError::Io`] otherwise.
pub fn probe(path: &Path, timeout: Duration) -> Result<PandocInfo, ExportError> {
    let args = [OsString::from("--version")];
    let captured = run(&Job {
        program: path,
        args: &args,
        stdin: None,
        timeout,
        cancel: None,
    })?;
    let stdout = String::from_utf8_lossy(&captured.stdout);
    let first_line = stdout.lines().next().unwrap_or_default().trim();
    let version = PandocVersion::from_first_line(first_line).ok_or_else(|| {
        ExportError::UnsupportedVersion {
            found: if first_line.is_empty() {
                "no version output".to_owned()
            } else {
                first_line.to_owned()
            },
        }
    })?;
    if version.major < MIN_MAJOR {
        return Err(ExportError::UnsupportedVersion {
            found: version.to_string(),
        });
    }
    Ok(PandocInfo {
        path: path.to_path_buf(),
        version,
    })
}
