//! Output formats and PDF engines.

use std::ffi::OsStr;

use super::locate::{find_in_path, with_fallback_dirs};

/// An output format Pica exports to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExportFormat {
    /// HTML 5.
    Html,
    /// Word (`.docx`).
    Docx,
    /// EPUB.
    Epub,
    /// OpenDocument text.
    Odt,
    /// Rich text format.
    Rtf,
    /// LaTeX source.
    Latex,
    /// Typst source.
    Typst,
    /// PowerPoint.
    Pptx,
    /// PDF, produced through a [`PdfEngine`].
    Pdf,
    /// Plain text.
    Plain,
    /// Pandoc Markdown.
    Markdown,
}

impl ExportFormat {
    /// The writer name passed to `pandoc --to`.
    #[must_use]
    pub fn as_pandoc_writer(self) -> &'static str {
        match self {
            Self::Html => "html5",
            Self::Docx => "docx",
            Self::Epub => "epub",
            Self::Odt => "odt",
            Self::Rtf => "rtf",
            Self::Latex => "latex",
            Self::Typst => "typst",
            Self::Pptx => "pptx",
            Self::Pdf => "pdf",
            Self::Plain => "plain",
            Self::Markdown => "markdown",
        }
    }

    /// The conventional file extension, without the dot.
    #[must_use]
    pub fn default_extension(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Docx => "docx",
            Self::Epub => "epub",
            Self::Odt => "odt",
            Self::Rtf => "rtf",
            Self::Latex => "tex",
            Self::Typst => "typ",
            Self::Pptx => "pptx",
            Self::Pdf => "pdf",
            Self::Plain => "txt",
            Self::Markdown => "md",
        }
    }

    /// Parses a tool-facing format name (case-insensitive).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "typst" => Some(Self::Typst),
            "ppt" => Some(Self::Pptx),
            _ => Self::from_extension(&name),
        }
    }

    /// The format for a file extension (case-insensitive, without the dot).
    #[must_use]
    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension.to_ascii_lowercase().as_str() {
            "html" | "htm" => Some(Self::Html),
            "docx" => Some(Self::Docx),
            "epub" => Some(Self::Epub),
            "odt" => Some(Self::Odt),
            "rtf" => Some(Self::Rtf),
            "tex" | "latex" => Some(Self::Latex),
            "typ" => Some(Self::Typst),
            "pptx" => Some(Self::Pptx),
            "pdf" => Some(Self::Pdf),
            "txt" | "text" => Some(Self::Plain),
            "md" | "markdown" => Some(Self::Markdown),
            _ => None,
        }
    }
}

/// A program Pandoc uses to turn its intermediate output into a PDF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PdfEngine {
    /// `typst`.
    Typst,
    /// `xelatex`.
    Xelatex,
    /// `lualatex`.
    Lualatex,
    /// `weasyprint`.
    Weasyprint,
}

impl PdfEngine {
    /// Every engine, in order of preference.
    const ALL: [Self; 4] = [Self::Typst, Self::Xelatex, Self::Lualatex, Self::Weasyprint];

    /// The executable name, also the value of `--pdf-engine`.
    #[must_use]
    pub fn executable_name(self) -> &'static str {
        match self {
            Self::Typst => "typst",
            Self::Xelatex => "xelatex",
            Self::Lualatex => "lualatex",
            Self::Weasyprint => "weasyprint",
        }
    }

    /// Every engine whose executable is in `search_path` (a `PATH`-style
    /// list) or in [`fallback_dirs`](super::locate::fallback_dirs), in order
    /// of preference.
    #[must_use]
    pub fn available(search_path: &OsStr) -> Vec<Self> {
        let search_path = with_fallback_dirs(Some(search_path));
        Self::ALL
            .into_iter()
            .filter(|engine| find_in_path(engine.executable_name(), &search_path).is_some())
            .collect()
    }

    /// The first engine, in the order Typst, XeLaTeX, LuaLaTeX, WeasyPrint,
    /// whose executable is in `search_path` (a `PATH`-style list).
    #[must_use]
    pub fn detect(search_path: &OsStr) -> Option<Self> {
        Self::available(search_path).into_iter().next()
    }
}
