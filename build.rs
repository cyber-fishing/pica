fn main() {
    println!("cargo:rerun-if-changed=resources/windows/pica.rc");
    println!("cargo:rerun-if-changed=assets/icon/pica.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("resources/windows/pica.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("failed to compile Pica Windows resources");
    }
}
