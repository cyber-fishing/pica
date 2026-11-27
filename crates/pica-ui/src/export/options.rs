//! What the user chooses for one export, and which choices matter for which
//! format. Pure data and functions: nothing here needs a window.
//!
//! The panel builds its option rows from [`ExportOptions`] one section at a
//! time. The "portable directory" strategy (#102) is one field here and one
//! section there, feeding the same [`pica_export::ExportJob`].

use std::path::{Path, PathBuf};

use pica_export::{ExportFormat, ExportTheme, PdfEngine, supports_portable_directory};

/// The formats the panel offers, in display order, with their locale keys.
pub(crate) const FORMATS: [(ExportFormat, &str); 11] = [
    (ExportFormat::Html, "export.format_html"),
    (ExportFormat::Pdf, "export.format_pdf"),
    (ExportFormat::Docx, "export.format_docx"),
    (ExportFormat::Epub, "export.format_epub"),
    (ExportFormat::Odt, "export.format_odt"),
    (ExportFormat::Rtf, "export.format_rtf"),
    (ExportFormat::Latex, "export.format_latex"),
    (ExportFormat::Typst, "export.format_typst"),
    (ExportFormat::Pptx, "export.format_pptx"),
    (ExportFormat::Plain, "export.format_plain"),
    (ExportFormat::Markdown, "export.format_markdown"),
];

/// The value a format's drop-down entry stores.
pub(crate) fn format_value(format: ExportFormat) -> &'static str {
    format.as_pandoc_writer()
}

/// The format whose drop-down value is `value`.
pub(crate) fn format_from_value(value: &str) -> Option<ExportFormat> {
    FORMATS
        .iter()
        .map(|(format, _)| *format)
        .find(|format| format_value(*format) == value)
}

/// The user's choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExportOptions {
    pub format: ExportFormat,
    pub theme: ExportTheme,
    /// Produce a complete document; only asked for where it is optional.
    pub standalone: bool,
    /// Embed resources into the HTML file.
    pub embed_resources: bool,
    /// The chosen PDF engine; `None` picks the first installed one.
    pub pdf_engine: Option<PdfEngine>,
    /// Write a directory with the document and its media instead of one file;
    /// only for formats that have that form.
    pub portable: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::Html,
            theme: ExportTheme::Light,
            standalone: true,
            embed_resources: true,
            pdf_engine: None,
            portable: false,
        }
    }
}

/// Which format-specific controls the panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatControls {
    /// The standalone switch.
    pub standalone: bool,
    /// The embed-resources switch.
    pub embed_resources: bool,
    /// The PDF-engine choice.
    pub pdf_engine: bool,
    /// The portable-directory switch.
    pub portable: bool,
}

impl ExportOptions {
    /// The controls that mean something for the chosen format.
    pub(crate) fn controls(&self) -> FormatControls {
        let source_like = matches!(
            self.format,
            ExportFormat::Html
                | ExportFormat::Latex
                | ExportFormat::Typst
                | ExportFormat::Rtf
                | ExportFormat::Plain
                | ExportFormat::Markdown
        );
        FormatControls {
            standalone: source_like,
            embed_resources: self.format == ExportFormat::Html,
            pdf_engine: self.format == ExportFormat::Pdf,
            portable: supports_portable_directory(self.format),
        }
    }

    /// The `--standalone` value actually used: container formats are always
    /// complete documents.
    pub(crate) fn effective_standalone(&self) -> bool {
        !self.controls().standalone || self.standalone
    }

    /// The `--embed-resources` value actually used: only HTML, and only when
    /// it is a complete document.
    pub(crate) fn effective_embed(&self) -> bool {
        self.controls().embed_resources
            && self.effective_standalone()
            && self.embed_resources
            && !self.effective_portable()
    }

    /// Whether the export writes a directory: asked for and available for the
    /// format.
    pub(crate) fn effective_portable(&self) -> bool {
        self.portable && self.controls().portable
    }

    /// The engine to hand to the job: the chosen one if it is installed,
    /// else the first installed one.
    pub(crate) fn effective_engine(&self, installed: &[PdfEngine]) -> Option<PdfEngine> {
        self.pdf_engine
            .filter(|engine| installed.contains(engine))
            .or_else(|| installed.first().copied())
    }
}

/// The file name the panel suggests for `stem`. Markdown output is named
/// `stem.export.md` so that it can never collide with the source `stem.md`.
fn suggested_name(stem: &str, format: ExportFormat) -> String {
    if format == ExportFormat::Markdown {
        format!("{stem}.export.md")
    } else {
        format!("{stem}.{}", format.default_extension())
    }
}

/// The output the panel suggests: a file next to the document, or for a
/// portable export a new folder next to it.
pub(crate) fn default_output(directory: &Path, stem: &str, options: &ExportOptions) -> PathBuf {
    if options.effective_portable() {
        directory.join(format!("{stem}-portable"))
    } else {
        directory.join(suggested_name(stem, options.format))
    }
}

/// The document's file name inside a portable directory.
pub(crate) fn portable_file_name(stem: &str, format: ExportFormat) -> String {
    suggested_name(stem, format)
}

/// `output` as a file of `format`: a name that already has one of the
/// format's extensions is kept, any other gets the extension appended (so
/// `report.v2` becomes `report.v2.docx`, never `report.docx`).
pub(crate) fn normalize_output(output: &Path, format: ExportFormat) -> PathBuf {
    let matches = output
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| ExportFormat::from_extension(extension) == Some(format));
    if matches {
        return output.to_path_buf();
    }
    let mut name = output.as_os_str().to_owned();
    name.push(".");
    name.push(format.default_extension());
    PathBuf::from(name)
}

/// Follows a format change: a name ending in the old format's extension is
/// renamed the way the panel would name it for the new format; any other name
/// is the user's own and stays.
pub(crate) fn retarget_output(output: &Path, old: ExportFormat, new: ExportFormat) -> PathBuf {
    let had_old_extension = output
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| ExportFormat::from_extension(extension) == Some(old));
    let Some(stem) = output.file_stem().and_then(|stem| stem.to_str()) else {
        return output.to_path_buf();
    };
    if !had_old_extension {
        return output.to_path_buf();
    }
    let stem = if old == ExportFormat::Markdown {
        stem.strip_suffix(".export").unwrap_or(stem)
    } else {
        stem
    };
    output.with_file_name(suggested_name(stem, new))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(format: ExportFormat) -> ExportOptions {
        ExportOptions {
            format,
            ..ExportOptions::default()
        }
    }

    #[test]
    fn controls_follow_the_format() {
        let html = options(ExportFormat::Html).controls();
        assert!(html.standalone && html.embed_resources && !html.pdf_engine);
        let pdf = options(ExportFormat::Pdf).controls();
        assert!(!pdf.standalone && !pdf.embed_resources && pdf.pdf_engine);
        let docx = options(ExportFormat::Docx).controls();
        assert!(!docx.standalone && !docx.embed_resources && !docx.pdf_engine);
        assert!(options(ExportFormat::Latex).controls().standalone);
    }

    #[test]
    fn container_formats_are_always_standalone() {
        let docx = ExportOptions {
            standalone: false,
            ..options(ExportFormat::Docx)
        };
        assert!(docx.effective_standalone());
        assert!(!docx.effective_embed());
    }

    #[test]
    fn embedding_needs_standalone_html() {
        let html = options(ExportFormat::Html);
        assert!(html.effective_embed());
        let fragment = ExportOptions {
            standalone: false,
            ..html
        };
        assert!(!fragment.effective_standalone());
        assert!(!fragment.effective_embed());
        assert!(!options(ExportFormat::Latex).effective_embed());
    }

    #[test]
    fn the_chosen_engine_wins_only_while_installed() {
        let installed = [PdfEngine::Typst, PdfEngine::Xelatex];
        let chosen = ExportOptions {
            pdf_engine: Some(PdfEngine::Xelatex),
            ..options(ExportFormat::Pdf)
        };
        assert_eq!(
            chosen.effective_engine(&installed),
            Some(PdfEngine::Xelatex)
        );
        assert_eq!(
            chosen.effective_engine(&[PdfEngine::Typst]),
            Some(PdfEngine::Typst)
        );
        assert_eq!(chosen.effective_engine(&[]), None);
    }

    #[test]
    fn every_format_round_trips_through_its_value() {
        for (format, _) in FORMATS {
            assert_eq!(format_from_value(format_value(format)), Some(format));
        }
        assert_eq!(format_from_value("nonsense"), None);
    }

    #[test]
    fn default_output_sits_next_to_the_document() {
        assert_eq!(
            default_output(
                Path::new("/笔记 本"),
                "周报 📝",
                &options(ExportFormat::Docx)
            ),
            Path::new("/笔记 本/周报 📝.docx")
        );
    }

    #[test]
    fn normalizing_keeps_a_matching_extension() {
        assert_eq!(
            normalize_output(Path::new("/o/a.HTM"), ExportFormat::Html),
            Path::new("/o/a.HTM")
        );
        assert_eq!(
            normalize_output(Path::new("/o/报告.docx"), ExportFormat::Docx),
            Path::new("/o/报告.docx")
        );
    }

    #[test]
    fn normalizing_appends_a_missing_extension() {
        assert_eq!(
            normalize_output(Path::new("/o/report.v2"), ExportFormat::Docx),
            Path::new("/o/report.v2.docx")
        );
        assert_eq!(
            normalize_output(Path::new("/o/note.md"), ExportFormat::Html),
            Path::new("/o/note.md.html")
        );
        assert_eq!(
            normalize_output(Path::new("/o/无扩展名"), ExportFormat::Pdf),
            Path::new("/o/无扩展名.pdf")
        );
    }

    #[test]
    fn markdown_output_never_suggests_the_source_name() {
        assert_eq!(
            default_output(Path::new("/o"), "笔记 📝", &options(ExportFormat::Markdown)),
            Path::new("/o/笔记 📝.export.md")
        );
        let to_markdown = retarget_output(
            Path::new("/o/a.html"),
            ExportFormat::Html,
            ExportFormat::Markdown,
        );
        assert_eq!(to_markdown, Path::new("/o/a.export.md"));
        assert_eq!(
            retarget_output(&to_markdown, ExportFormat::Markdown, ExportFormat::Docx),
            Path::new("/o/a.docx")
        );
    }

    #[test]
    fn a_format_change_swaps_only_the_suggested_extension() {
        assert_eq!(
            retarget_output(
                Path::new("/o/a.html"),
                ExportFormat::Html,
                ExportFormat::Pdf
            ),
            Path::new("/o/a.pdf")
        );
        assert_eq!(
            retarget_output(Path::new("/o/mine"), ExportFormat::Html, ExportFormat::Pdf),
            Path::new("/o/mine")
        );
    }

    #[test]
    fn portable_applies_only_to_formats_that_have_a_directory_form() {
        let portable = |format| ExportOptions {
            portable: true,
            ..options(format)
        };
        for format in [
            ExportFormat::Html,
            ExportFormat::Markdown,
            ExportFormat::Latex,
            ExportFormat::Typst,
        ] {
            assert!(portable(format).effective_portable(), "{format:?}");
        }
        for format in [
            ExportFormat::Pdf,
            ExportFormat::Docx,
            ExportFormat::Epub,
            ExportFormat::Odt,
            ExportFormat::Pptx,
        ] {
            assert!(!portable(format).effective_portable(), "{format:?}");
            assert!(!portable(format).controls().portable);
        }
        assert!(!options(ExportFormat::Html).effective_portable());
        assert!(
            !portable(ExportFormat::Html).effective_embed(),
            "links, never embeds"
        );
    }

    #[test]
    fn a_portable_export_is_suggested_as_a_new_folder_next_to_the_document() {
        let portable = ExportOptions {
            portable: true,
            ..options(ExportFormat::Html)
        };
        assert_eq!(
            default_output(Path::new("/笔记 本"), "周报 📝", &portable),
            Path::new("/笔记 本/周报 📝-portable")
        );
        assert_eq!(
            portable_file_name("周报 📝", ExportFormat::Markdown),
            "周报 📝.export.md"
        );
    }
}
