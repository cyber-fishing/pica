//! Output formats.

// Keep the enum and the list used by format pickers and schemas in lockstep.
macro_rules! export_formats {
    ($($(#[$doc:meta])* $variant:ident $(= $value:literal)?: $name:literal, $writer:literal, $extension:literal $(| $alias:literal)*;)*) => {
        /// An output format Pica exports to.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum ExportFormat {
            $($(#[$doc])* $variant $(= $value)?,)*
        }

        impl ExportFormat {
            /// All converted formats, in the order used by the desktop and MCP.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];

            /// The canonical name used in tool and UI contracts.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// The Pandoc writer name. PDF is handled via Typst in the runner.
            #[must_use]
            pub const fn as_pandoc_writer(self) -> &'static str {
                match self {
                    $(Self::$variant => $writer,)*
                }
            }

            /// The conventional file extension, without the dot.
            #[must_use]
            pub const fn default_extension(self) -> &'static str {
                match self {
                    $(Self::$variant => $extension,)*
                }
            }

            /// The format for a file extension (case-insensitive, without the dot).
            #[must_use]
            pub fn from_extension(extension: &str) -> Option<Self> {
                match extension.to_ascii_lowercase().as_str() {
                    $($extension $(| $alias)* => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

// Canonical name, Pandoc writer, default extension, additional extensions.
// The explicit values preserve the public enum discriminants in display order.
export_formats! {
    /// HTML 5.
    Html: "html", "html5", "html" | "htm";
    /// PDF, compiled by the bundled Typst after Pandoc writes Typst source.
    Pdf = 8: "pdf", "pdf", "pdf";
    /// Word (`.docx`).
    Docx = 1: "docx", "docx", "docx";
    /// EPUB.
    Epub: "epub", "epub", "epub";
    /// OpenDocument text.
    Odt: "odt", "odt", "odt";
    /// Rich text format.
    Rtf: "rtf", "rtf", "rtf";
    /// LaTeX source.
    Latex: "latex", "latex", "tex" | "latex";
    /// Typst source.
    Typst: "typst", "typst", "typ";
    /// PowerPoint.
    Pptx: "pptx", "pptx", "pptx";
    /// Plain text.
    Plain = 9: "plain", "plain", "txt" | "text";
    /// Pandoc Markdown.
    Markdown: "markdown", "markdown", "md" | "markdown";
}

impl ExportFormat {
    /// Parses a case-insensitive tool name, file extension, or the legacy `ppt` alias.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|format| format.name().eq_ignore_ascii_case(name))
            .or_else(|| {
                if name.eq_ignore_ascii_case("ppt") {
                    Some(Self::Pptx)
                } else {
                    Self::from_extension(name)
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::ExportFormat;

    #[test]
    fn every_format_round_trips_through_its_name_and_extension() {
        for &format in ExportFormat::ALL {
            assert_eq!(ExportFormat::from_name(format.name()), Some(format));
            assert_eq!(
                ExportFormat::from_name(&format.name().to_ascii_uppercase()),
                Some(format)
            );
            assert_eq!(
                ExportFormat::from_extension(format.default_extension()),
                Some(format)
            );
        }
    }

    #[test]
    fn tool_aliases_and_extension_aliases_keep_their_scopes() {
        use ExportFormat::{Html, Latex, Markdown, Plain, Pptx, Typst};
        for (alias, format) in [
            ("HTM", Html),
            ("tex", Latex),
            ("typ", Typst),
            ("txt", Plain),
            ("text", Plain),
            ("md", Markdown),
        ] {
            assert_eq!(ExportFormat::from_name(alias), Some(format));
            assert_eq!(ExportFormat::from_extension(alias), Some(format));
        }
        assert_eq!(ExportFormat::from_name("PPT"), Some(Pptx));
        for name in ["ppt", "plain", "typst"] {
            assert_eq!(ExportFormat::from_extension(name), None);
        }
        assert_eq!(ExportFormat::from_name("html5"), None);
    }
}
