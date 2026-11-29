//! Embeds the Pica icon and product metadata in Windows desktop builds.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=../../docs/assets/pica.ico");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_OS");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("../../docs/assets/pica.ico")
            .set("ProductName", "Pica")
            .set("FileDescription", "Pica Markdown notes workbench")
            .set("LegalCopyright", "Pica contributors")
            .compile()?;
    }
    Ok(())
}
