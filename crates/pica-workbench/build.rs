//! Rebuilds `pica-workbench` when the shared language pack changes.

fn main() {
    println!("cargo:rerun-if-changed=../pica-ui/locales");
    println!("cargo:rerun-if-changed=build.rs");
}
