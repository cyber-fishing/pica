//! Embeds the Pica icon and product metadata in Windows desktop builds.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=../../docs/assets/pica.ico");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_OS");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ENV");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg-bin=pica-desktop=/STACK:8388608");
        } else {
            println!("cargo:rustc-link-arg-bin=pica-desktop=-Wl,--stack,8388608");
        }
        winresource::WindowsResource::new()
            .set_icon("../../docs/assets/pica.ico")
            .set("ProductName", "Pica")
            .set("FileDescription", "Pica Markdown notes workbench")
            .set("LegalCopyright", "Pica contributors")
            .compile()?;
    }
    Ok(())
}
