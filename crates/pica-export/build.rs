//! Reads the version pins shared with the export runtime installer.

use std::error::Error;

const MANIFEST: &str = "../../export-runtime/manifest.toml";

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed={MANIFEST}");
    let manifest: toml::Table = std::fs::read_to_string(MANIFEST)?.parse()?;
    for (tool, variable) in [
        ("pandoc", "PICA_PINNED_PANDOC_VERSION"),
        ("typst", "PICA_PINNED_TYPST_VERSION"),
    ] {
        let version = manifest
            .get("component")
            .and_then(|components| components.get(tool))
            .and_then(|component| component.get("version"))
            .and_then(toml::Value::as_str)
            .filter(|version| !version.is_empty() && !version.contains(char::is_whitespace))
            .ok_or_else(|| format!("{MANIFEST}: expected a version at component.{tool}.version"))?;
        println!("cargo:rustc-env={variable}={version}");
    }
    Ok(())
}
