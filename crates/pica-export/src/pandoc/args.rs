//! The argument arrays of the bundled tools. Pure functions, so every flag is
//! unit-tested without starting a process. Nothing here is shell-quoted
//! because no shell is ever involved.

use std::ffi::OsString;
use std::path::Path;

use super::format::ExportFormat;
use super::run::ExportRequest;
use crate::error::ExportError;
use crate::runtime::ReadyRuntime;

fn flag(name: &str, value: &Path) -> OsString {
    let mut argument = OsString::from(name);
    argument.push(value);
    argument
}

/// `pandoc --from=json …` writing `output`. PDF is written as Typst source;
/// Pica's template is the `template.typst` partial under `--data-dir`, which
/// no user directory can shadow. The bundled Typst compiles it afterwards.
pub(super) fn pandoc_args(
    runtime: &ReadyRuntime,
    request: &ExportRequest<'_>,
    output: &Path,
) -> Result<Vec<OsString>, ExportError> {
    let pdf = request.format == ExportFormat::Pdf;
    let writer = if pdf {
        "typst"
    } else {
        request.format.as_pandoc_writer()
    };
    let mut args: Vec<OsString> = vec![
        "--from=json".into(),
        format!("--to={writer}").into(),
        flag("--output=", output),
        flag("--data-dir=", &runtime.data_dir()),
    ];
    if pdf || request.standalone {
        args.push("--standalone".into());
    }
    if !request.resource_paths.is_empty() {
        let joined = std::env::join_paths(request.resource_paths)
            .map_err(|error| ExportError::invalid_argument(error.to_string()))?;
        let mut argument = OsString::from("--resource-path=");
        argument.push(joined);
        args.push(argument);
    }
    if !pdf {
        for stylesheet in request.stylesheets {
            args.push(flag("--css=", stylesheet));
        }
        if request.embed_resources {
            args.push("--embed-resources".into());
        }
    }
    for (key, value) in request.metadata {
        if key.is_empty() || key.contains('=') {
            return Err(ExportError::invalid_argument(format!(
                "metadata key {key:?} is empty or contains '='"
            )));
        }
        args.push(format!("--metadata={key}={value}").into());
    }
    Ok(args)
}

/// The private directories a Typst compile is confined to.
pub(super) struct TypstPaths<'a> {
    /// The only directory Typst may read files from.
    pub root: &'a Path,
    /// The Typst source, inside `root`.
    pub input: &'a Path,
    /// The PDF to write.
    pub output: &'a Path,
    /// An empty local package store.
    pub packages: &'a Path,
    /// An empty package cache.
    pub package_cache: &'a Path,
}

/// `typst compile` with the bundled fonts only and no package source.
pub(super) fn typst_args(runtime: &ReadyRuntime, paths: &TypstPaths<'_>) -> Vec<OsString> {
    vec![
        "compile".into(),
        "--format=pdf".into(),
        flag("--root=", paths.root),
        flag("--font-path=", &runtime.fonts_dir()),
        "--ignore-system-fonts".into(),
        flag("--package-path=", paths.packages),
        flag("--package-cache-path=", paths.package_cache),
        paths.input.into(),
        paths.output.into(),
    ]
}
