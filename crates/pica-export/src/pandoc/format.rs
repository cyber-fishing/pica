//! Output formats.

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
    /// PDF: Pandoc writes Typst source and the bundled Typst compiles it.
    Pdf,
    /// Plain text.
    Plain,
    /// Pandoc Markdown.
    Markdown,
}

impl ExportFormat {
    /// The name of the format. PDF has no Pandoc writer of its own; it is
    /// written as Typst first (see `run`).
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
