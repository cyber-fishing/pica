//! Sets an 8 MiB main-thread stack on Windows builds to match Linux/macOS defaults.

fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_OS");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ENV");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg-bin=pica=/STACK:8388608");
        } else {
            println!("cargo:rustc-link-arg-bin=pica=-Wl,--stack,8388608");
        }
    }
}
