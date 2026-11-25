//! Rebuilds the crate when a translation changes.

fn main() {
    // The locale files are embedded at compile time; without this a translation
    // edit would not rebuild the crate that embeds it.
    println!("cargo:rerun-if-changed=locales");
    println!("cargo:rerun-if-changed=build.rs");
}
