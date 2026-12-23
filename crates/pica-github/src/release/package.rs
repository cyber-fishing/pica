//! Keep installer identity local. A release cannot supply a path or choose
//! another architecture, a different package type, or an unrelated repository.

use semver::Version;
use serde::Deserialize;

use super::RELEASES_URL;

/// An installed copy should be upgraded by its original installation method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageKind {
    /// A macOS disk image containing Pica.app.
    MacDmg,
    /// An in-place, per-user Windows setup program.
    WindowsMsi,
    /// A Windows archive for a portable installation.
    WindowsZip,
    /// A Debian package managed by the system.
    Debian,
    /// A Linux user installation or unpacked portable copy.
    LinuxTar,
}

impl PackageKind {
    /// Formats the user can hand to the operating system for installation.
    /// Portable archives are only revealed in the file manager.
    #[must_use]
    pub const fn is_installer(self) -> bool {
        matches!(self, Self::MacDmg | Self::WindowsMsi | Self::Debian)
    }
}

/// A package authenticated by the metadata from Pica's GitHub release.
/// All fields are private so the downloader never accepts an arbitrary URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleasePackage {
    pub(super) kind: PackageKind,
    pub(super) name: String,
    pub(super) url: String,
    pub(super) bytes: u64,
    pub(super) digest: [u8; 32],
}

impl ReleasePackage {
    /// Installation instructions depend on the package format.
    #[must_use]
    pub const fn kind(&self) -> PackageKind {
        self.kind
    }

    /// A locally generated filename with no directory components.
    #[must_use]
    pub fn file_name(&self) -> &str {
        &self.name
    }

    /// Exact size declared by GitHub.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.bytes
    }
}

#[derive(Deserialize)]
pub(super) struct Asset {
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    size: u64,
}

const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Target {
    kind: PackageKind,
    arch: &'static str,
}

pub(super) fn native_target() -> Option<Target> {
    // Only the installer and the .deb ship a marker next to the executable.
    // This also works for custom install directories and symlinked launchers.
    let installed = std::env::current_exe().is_ok_and(|exe| {
        exe.with_file_name("pica-installed").is_file()
            || std::fs::canonicalize(&exe)
                .is_ok_and(|canon| canon.with_file_name("pica-installed").is_file())
    });
    target_for(std::env::consts::OS, std::env::consts::ARCH, installed)
}

pub(super) fn target_for(os: &str, arch: &str, installed: bool) -> Option<Target> {
    use PackageKind::{Debian, LinuxTar, MacDmg, WindowsMsi, WindowsZip};
    let (kind, arch) = match (os, arch, installed) {
        ("macos", "aarch64", _) => (MacDmg, "arm64"),
        ("macos", "x86_64", _) => (MacDmg, "x86_64"),
        ("windows", "x86_64", true) => (WindowsMsi, "x86_64"),
        ("windows", "x86_64", false) => (WindowsZip, "x86_64"),
        ("linux", "x86_64", true) => (Debian, "amd64"),
        ("linux", "x86_64", false) => (LinuxTar, "x86_64"),
        ("linux", "aarch64", false) => (LinuxTar, "aarch64"),
        _ => return None,
    };
    Some(Target { kind, arch })
}

impl Target {
    fn name(self, version: &Version) -> String {
        let arch = self.arch;
        match self.kind {
            PackageKind::MacDmg => format!("Pica-{version}-{arch}.dmg"),
            PackageKind::WindowsMsi => format!("Pica-{version}-windows-{arch}.msi"),
            PackageKind::WindowsZip => format!("Pica-{version}-windows-{arch}.zip"),
            PackageKind::Debian => format!("Pica-{version}-linux-{arch}.deb"),
            PackageKind::LinuxTar => format!("Pica-{version}-linux-{arch}.tar.gz"),
        }
    }

    pub(super) fn select(
        self,
        version: &Version,
        tag: &str,
        assets: &[Asset],
    ) -> Option<ReleasePackage> {
        let name = self.name(version);
        let url = format!("{RELEASES_URL}/download/{tag}/{name}");
        let mut matching = assets.iter().filter(|asset| asset.name == name);
        let asset = matching.next()?;
        if matching.next().is_some()
            || asset.state != "uploaded"
            || asset.browser_download_url != url
            || !(1..=MAX_PACKAGE_BYTES).contains(&asset.size)
        {
            return None;
        }
        let digest = parse_digest(asset.digest.as_deref()?)?;
        Some(ReleasePackage {
            kind: self.kind,
            name,
            bytes: asset.size,
            digest,
            url,
        })
    }
}

fn parse_digest(value: &str) -> Option<[u8; 32]> {
    let hex = value.strip_prefix("sha256:")?;
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut digest = [0; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        let start = index * 2;
        *byte = u8::from_str_radix(hex.get(start..start + 2)?, 16).ok()?;
    }
    Some(digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release::evaluate_for;
    use serde_json::json;

    fn asset(name: &str) -> serde_json::Value {
        json!({
            "name": name, "size": 1234, "state": "uploaded",
            "browser_download_url": format!("{RELEASES_URL}/download/v1.0.0/{name}"),
            "digest": format!("sha256:{}", "aB".repeat(32)),
        })
    }

    fn response(assets: &[serde_json::Value]) -> String {
        json!({
            "tag_name": "v1.0.0",
            "html_url": format!("{RELEASES_URL}/tag/v1.0.0"),
            "assets": assets,
        })
        .to_string()
    }

    #[test]
    fn native_packages_match_their_own_architecture_and_installation_type() {
        let cases = [
            ("macos", "aarch64", false, "Pica-1.0.0-arm64.dmg"),
            ("macos", "x86_64", true, "Pica-1.0.0-x86_64.dmg"),
            ("windows", "x86_64", true, "Pica-1.0.0-windows-x86_64.msi"),
            ("windows", "x86_64", false, "Pica-1.0.0-windows-x86_64.zip"),
            ("linux", "x86_64", true, "Pica-1.0.0-linux-amd64.deb"),
            ("linux", "x86_64", false, "Pica-1.0.0-linux-x86_64.tar.gz"),
        ];
        let json = response(&cases.iter().map(|case| asset(case.3)).collect::<Vec<_>>());
        for (os, arch, installed, name) in cases {
            let target = target_for(os, arch, installed);
            let check = evaluate_for("0.1.0", &json, target).unwrap();
            let package = check.package.expect("native package");
            assert_eq!(package.file_name(), name);
            assert_eq!(package.digest, [0xab; 32]);
            assert_eq!(package.size(), 1234);
            for version in ["1.0.0", "1.0.0+local", "2.0.0"] {
                let check = evaluate_for(version, &json, target).unwrap();
                assert!(!check.is_update_available());
                assert!(check.package.is_none());
            }
        }
        for os in ["freebsd", "windows", "linux"] {
            let target = target_for(os, "aarch64", false);
            let check = evaluate_for("0.9.0", &json, target).unwrap();
            assert!(check.is_update_available());
            assert!(check.package.is_none());
        }
    }

    #[test]
    fn incomplete_ambiguous_or_misdirected_assets_fall_back_to_the_release_page() {
        let target = target_for("macos", "aarch64", false);
        let valid = asset("Pica-1.0.0-arm64.dmg");
        let mut cases = vec![vec![], vec![valid.clone(), valid.clone()]];
        for (field, value) in [
            ("name", json!("../Pica-1.0.0-arm64.dmg")),
            ("state", json!("starter")),
            ("size", json!(0)),
            ("size", json!(MAX_PACKAGE_BYTES + 1)),
            ("digest", json!(null)),
            ("digest", json!("sha256:01")),
            ("digest", json!(format!("sha256:{}", "中1".repeat(16)))),
            ("digest", json!(format!("sha256:{}", "z0".repeat(32)))),
            (
                "browser_download_url",
                json!("https://github.com/other/repo/download/evil"),
            ),
            (
                "browser_download_url",
                json!(format!(
                    "{RELEASES_URL}/download/v2.0.0/Pica-1.0.0-arm64.dmg"
                )),
            ),
        ] {
            let mut bad = valid.clone();
            bad[field] = value;
            cases.push(vec![bad]);
        }
        for case in cases {
            let check = evaluate_for("0.9.0", &response(&case), target).unwrap();
            assert!(
                check.is_update_available() && check.package.is_none(),
                "{case:?}"
            );
        }
    }
}
