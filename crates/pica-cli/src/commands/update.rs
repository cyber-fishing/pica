//! Anonymous Pica release checks and opt-in verified downloads.

use std::io::Write;

use pica_github::release::{self, DownloadError, UpdateCheck, UpdateError};
use serde_json::json;

use crate::output::{escape_control, write_json, write_line};
use crate::{CliError, Outcome, UpdateArgs};

/// Check GitHub without opening a workspace or connecting to a live editor.
///
/// # Errors
/// Returns a command failure if GitHub cannot be checked, an explicitly
/// requested package cannot be verified, or the result cannot be printed.
pub fn run(args: &UpdateArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    report(args, release::check_latest(), out)
}

fn report(
    args: &UpdateArgs,
    result: Result<UpdateCheck, UpdateError>,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let check = match result {
        Ok(info) => info,
        Err(err) => {
            let (code, message) = match err {
                UpdateError::HttpStatus(404) => {
                    ("NO_RELEASE", "No stable release is available yet.")
                }
                UpdateError::HttpStatus(403 | 429) => (
                    "RATE_LIMIT",
                    "GitHub is limiting requests. Try again later.",
                ),
                UpdateError::InvalidMetadata(_) | UpdateError::ResponseTooLarge => (
                    "INVALID_RELEASE",
                    "Could not verify GitHub release metadata.",
                ),
                _ => ("UPDATE_OFFLINE", "Could not reach GitHub Releases."),
            };
            return failure(args, out, code, message);
        }
    };
    let available = check.is_update_available();
    let downloaded = if let Some(dir) = args.download.as_ref().filter(|_| available) {
        let Some(asset) = &check.package else {
            return failure(
                args,
                out,
                "NO_PACKAGE",
                "No verified package matches this installation.",
            );
        };
        match asset.download_to(dir, |_| true) {
            Ok(path) => Some(path),
            Err(err) => {
                let code = match err {
                    DownloadError::Integrity | DownloadError::Redirect => "UNVERIFIED_PACKAGE",
                    DownloadError::Conflict => "DESTINATION_CONFLICT",
                    DownloadError::Storage => "DESTINATION_ERROR",
                    DownloadError::Network | DownloadError::Cancelled => "DOWNLOAD_FAILED",
                };
                return failure(args, out, code, &err.to_string());
            }
        }
    } else {
        None
    };
    if args.json {
        write_json(
            out,
            &json!({
                "ok": true,
                "current": check.current.to_string(),
                "latest": check.latest.to_string(),
                "update_available": available,
                "release_url": check.release_url,
                "package": check.package.as_ref().map(|asset| json!({
                    "name": asset.file_name(),
                    "size_bytes": asset.size(),
                })),
                "verified_download": downloaded.as_ref().map(|path| path.to_string_lossy()),
            }),
        )?;
    } else if available {
        write_line(out, &format!("Pica {} → {}", check.current, check.latest))?;
        write_line(out, &check.release_url)?;
        if let Some(path) = downloaded {
            write_line(
                out,
                &format!(
                    "SHA-256 verified  {}",
                    escape_control(&path.to_string_lossy())
                ),
            )?;
        } else if let Some(pkg) = &check.package {
            write_line(
                out,
                "Run pica update --download <DIR> to save the verified package.",
            )?;
            if pkg.kind() == release::PackageKind::MacDmg {
                write_line(
                    out,
                    &format!(
                        "Or upgrade on macOS via Homebrew: {}",
                        release::MACOS_BREW_UPGRADE_COMMAND
                    ),
                )?;
                write_line(
                    out,
                    &format!(
                        "Or via the one-line installer:    {}",
                        release::MACOS_INSTALL_COMMAND
                    ),
                )?;
            }
        } else {
            write_line(out, "See the release page for available packages.")?;
        }
    } else {
        write_line(out, &format!("Pica {} is up to date.", check.current))?;
    }
    Ok(Outcome::Success)
}

fn failure(
    args: &UpdateArgs,
    out: &mut dyn Write,
    code: &str,
    message: &str,
) -> Result<Outcome, CliError> {
    if args.json {
        write_json(
            out,
            &json!({
                "ok": false, "code": code, "message": message, "release_url": release::RELEASES_URL,
            }),
        )?;
    }
    Err(CliError::CommandFailed {
        code: code.to_owned(),
        message: message.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;
    use crate::{Cli, Command};
    use clap::Parser;
    use serde_json::Value;
    use std::path::Path;

    fn check(current: &str) -> Result<UpdateCheck, UpdateError> {
        let assets: Vec<_> = [
            "arm64.dmg",
            "x86_64.dmg",
            "linux-x86_64.tar.gz",
            "linux-aarch64.tar.gz",
            "windows-x86_64.zip",
            "windows-x86_64.msi",
            "linux-amd64.deb",
        ]
        .iter()
        .map(|suffix| {
            let name = format!("Pica-1.0.0-{suffix}");
            json!({
                "name":name, "state":"uploaded", "size":3,
                "digest":"sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                "browser_download_url":format!("{}/download/v1.0.0/{name}",release::RELEASES_URL),
            })
        })
        .collect();
        release::evaluate(
            current,
            &json!({
                "tag_name":"v1.0.0", "html_url":format!("{}/tag/v1.0.0",release::RELEASES_URL),
                "assets":assets,
            })
            .to_string(),
        )
    }

    #[test]
    fn read_only_check_by_default_and_no_transfer_if_current() {
        let Some(Command::Update(mut args)) = Cli::try_parse_from(["pica", "update", "--json"])
            .unwrap()
            .command
        else {
            panic!("wrong command")
        };
        assert_eq!(args.download, None);
        let mut out = Vec::new();
        assert_eq!(
            report(&args, check("0.9.0"), &mut out).unwrap(),
            Outcome::Success
        );
        let info: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(info["update_available"], true);
        assert!(info["verified_download"].is_null());
        args.download = Some(Path::new("missing-destination").to_owned());
        out.clear();
        report(&args, check("1.0.0"), &mut out).unwrap();
        let info: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(info["update_available"], false);
        assert!(info["package"].is_null());
    }

    #[test]
    fn explicit_download_reports_only_verified_files_and_never_clobbers() {
        let Some(asset) = check("0.1.0").unwrap().package else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let args = UpdateArgs {
            download: Some(tmp.path().to_owned()),
            json: true,
        };
        let path = tmp.path().join(asset.file_name());
        std::fs::write(&path, b"abc").unwrap();
        let mut out = Vec::new();
        report(&args, check("0.1.0"), &mut out).unwrap();
        let info: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(info["verified_download"], path.to_string_lossy().as_ref());
        std::fs::write(&path, b"xyz").unwrap();
        out.clear();
        report(&args, check("0.1.0"), &mut out).unwrap_err();
        let info: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(info["code"], "DESTINATION_CONFLICT");
        assert_eq!(std::fs::read(&path).unwrap(), b"xyz");
    }

    #[test]
    fn transport_errors_do_not_echo_network_details() {
        let args = UpdateArgs {
            download: None,
            json: true,
        };
        let mut out = Vec::new();
        let err = report(
            &args,
            Err(UpdateError::Transport("sensitive".into())),
            &mut out,
        )
        .unwrap_err();
        let info: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(info["ok"], false);
        assert_eq!(info["code"], "UPDATE_OFFLINE");
        assert!(!err.to_string().contains("sensitive"));
        assert!(!info.to_string().contains("sensitive"));
    }
}
