//! Rebuilds `pica-workbench` when the shared language pack changes.

fn main() {
    println!("cargo:rerun-if-changed=locales");
    println!("cargo:rerun-if-changed=build.rs");
}
