//! Optional Pandoc backend for non-HTML/PDF document export.
//!
//! The editor and CommonMark core do not depend on Pandoc. This module invokes
//! an executable directly with argument arrays, never through a shell.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, bail};

/// Additional export formats delegated to a locally installed Pandoc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum PandocExportFormat {
    Docx,
    Epub,
    Odt,
    Rtf,
    Latex,
}

impl PandocExportFormat {
    #[allow(dead_code)]
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Epub => "epub",
            Self::Odt => "odt",
            Self::Rtf => "rtf",
            Self::Latex => "tex",
        }
    }

    fn pandoc_name(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Epub => "epub",
            Self::Odt => "odt",
            Self::Rtf => "rtf",
            Self::Latex => "latex",
        }
    }
}

/// Exports a saved Markdown document using Pandoc without shell interpolation.
#[allow(dead_code)]
pub(crate) fn export_saved_markdown(
    input: &Path,
    output: &Path,
    format: PandocExportFormat,
) -> anyhow::Result<()> {
    let executable = std::env::var_os("PANDOC").unwrap_or_else(|| OsString::from("pandoc"));
    let arguments = pandoc_arguments(input, output, format);
    let result = Command::new(&executable)
        .args(&arguments)
        .output()
        .with_context(|| {
            format!(
                "Pandoc is required for {} export; install Pandoc or set PANDOC to its executable",
                format.extension()
            )
        })?;
    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        bail!(
            "Pandoc {} export failed ({}): {}",
            format.extension(),
            result.status,
            stderr.trim()
        );
    }
    Ok(())
}

fn pandoc_arguments(input: &Path, output: &Path, format: PandocExportFormat) -> Vec<OsString> {
    let mut arguments = vec![
        input.as_os_str().to_owned(),
        OsString::from(
            "--from=markdown+tex_math_dollars+footnotes+pipe_tables+strikeout+task_lists+subscript+superscript",
        ),
        OsString::from(format!("--to={}", format.pandoc_name())),
        OsString::from("--output"),
        output.as_os_str().to_owned(),
    ];
    if let Some(parent) = input.parent() {
        arguments.push(OsString::from("--resource-path"));
        arguments.push(parent.as_os_str().to_owned());
    }
    arguments
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{PandocExportFormat, pandoc_arguments};

    #[test]
    fn pandoc_arguments_preserve_paths_without_shell_commands() {
        let input = Path::new("/tmp/a document;$(unset)/input.md");
        let output = Path::new("/tmp/output file.docx");
        let arguments = pandoc_arguments(input, output, PandocExportFormat::Docx);
        assert_eq!(arguments[0], input.as_os_str());
        assert!(arguments.iter().any(|argument| argument == "--to=docx"));
        assert!(
            arguments
                .iter()
                .any(|argument| argument == output.as_os_str())
        );
        assert!(
            arguments
                .iter()
                .any(|argument| { argument == "--resource-path" })
        );
        assert!(!arguments.iter().any(|argument| argument == "sh"));
    }
}
