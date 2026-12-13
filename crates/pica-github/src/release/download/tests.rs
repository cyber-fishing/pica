#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::release::PackageKind;
use crate::testing::{Canned, Server};
use crate::transport;

fn package(data: &[u8]) -> ReleasePackage {
    ReleasePackage {
        kind: PackageKind::WindowsZip,
        name: "Pica-1.0.0-windows-x86_64.zip".to_owned(),
        url: "https://github.com/cyber-fishing/pica/releases/download/v1.0.0/Pica-1.0.0-windows-x86_64.zip".to_owned(),
        bytes: data.len() as u64,
        digest: Sha256::digest(data).into(),
    }
}

#[test]
fn verified_stream_is_published_once_and_reused_only_if_identical() {
    let directory = tempfile::tempdir().unwrap();
    let data = vec![15; 3 * BLOCK_BYTES + 7];
    let server = Server::start(vec![Canned::bytes(200, data.clone())]).unwrap();
    let agent = transport::agent(false);
    let mut steps = Vec::new();
    let asset = package(&data);
    let path = asset
        .save_with(
            directory.path(),
            &DownloadControl::default(),
            |p| {
                steps.push(p);
                true
            },
            || {
                let response = fetch_with(&agent, &format!("{}/download", server.base()))?;
                Ok(response.into_body().into_reader())
            },
        )
        .unwrap();
    assert!(steps.len() > 3 && steps.is_sorted());
    assert_eq!(steps.last(), Some(&asset.bytes));
    assert_eq!(path, directory.path().join(asset.file_name()));
    assert_eq!(fs::read(&path).unwrap(), data);
    let seen = server.seen();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].header("authorization").is_none());
    assert!(seen[0].header("cookie").is_none());
    assert_eq!(seen[0].header("accept-encoding"), Some("identity"));

    let offline = || -> Result<&'static [u8], DownloadError> { panic!("unexpected request") };
    assert_eq!(
        asset.save_with(
            directory.path(),
            &DownloadControl::default(),
            |_| true,
            offline
        ),
        Ok(path.clone())
    );
    let existing = vec![0; data.len()];
    fs::write(&path, &existing).unwrap();
    assert_eq!(
        asset.save_with(
            directory.path(),
            &DownloadControl::default(),
            |_| true,
            offline
        ),
        Err(DownloadError::Conflict)
    );
    assert_eq!(fs::read(&path).unwrap(), existing);
}

#[test]
fn rechecking_a_download_rejects_missing_renamed_changed_and_linked_files() {
    let directory = tempfile::tempdir().unwrap();
    let asset = package(b"update");
    let path = directory.path().join(asset.file_name());
    assert!(asset.verify_download(&path).is_err());
    fs::write(&path, b"update").unwrap();
    assert_eq!(asset.verify_download(&path), Ok(()));
    let other = directory.path().join("other.msi");
    fs::rename(&path, &other).unwrap();
    assert!(asset.verify_download(&other).is_err());
    fs::write(&path, b"tamper").unwrap();
    assert!(asset.verify_download(&path).is_err());
    fs::remove_file(&path).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(other, &path).unwrap();
        assert!(asset.verify_download(&path).is_err());
    }
}

#[test]
fn wrong_length_digest_cancellation_and_network_failure_remove_partial_files() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let data = vec![0xaa; 2 * BLOCK_BYTES + 2];
    let asset = package(&data);
    for body in [
        vec![0xaa; 2],
        vec![0; data.len()],
        vec![0xaa; data.len() + 1],
    ] {
        assert_eq!(
            asset.save_with(
                dir,
                &DownloadControl::default(),
                |_| true,
                || Ok(body.as_slice())
            ),
            Err(DownloadError::Integrity)
        );
    }
    assert_eq!(
        asset.save_with(
            dir,
            &DownloadControl::default(),
            |n| n < BLOCK_BYTES as u64,
            || Ok(data.as_slice())
        ),
        Err(DownloadError::Cancelled),
    );
    assert_eq!(
        asset.save_with(
            dir,
            &DownloadControl::default(),
            |_| false,
            || -> Result<&[u8], _> { panic!("cancelled before fetch") }
        ),
        Err(DownloadError::Cancelled),
    );
    assert_eq!(
        asset.save_with(
            dir,
            &DownloadControl::default(),
            |_| true,
            || -> Result<&[u8], _> { Err(DownloadError::Network) }
        ),
        Err(DownloadError::Network),
    );
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
}

#[test]
fn a_destination_created_during_transfer_is_never_overwritten() {
    let directory = tempfile::tempdir().unwrap();
    let asset = package(b"update");
    let path = directory.path().join(asset.file_name());
    assert_eq!(
        asset.save_with(
            directory.path(),
            &DownloadControl::default(),
            |_| true,
            || {
                fs::write(&path, b"other").unwrap();
                Ok(&b"update"[..])
            }
        ),
        Err(DownloadError::Conflict),
    );
    assert_eq!(fs::read(&path).unwrap(), b"other");
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
#[cfg(unix)]
fn a_symlink_to_an_identical_file_is_not_a_verified_package() {
    let directory = tempfile::tempdir().unwrap();
    let asset = package(b"data");
    let path = directory.path().join(asset.file_name());
    let original = directory.path().join("original");
    fs::write(&original, b"data").unwrap();
    std::os::unix::fs::symlink(&original, &path).unwrap();
    assert_eq!(
        asset.save_with(
            directory.path(),
            &DownloadControl::default(),
            |_| true,
            || Ok(&b"data"[..])
        ),
        Err(DownloadError::Conflict),
    );
    assert!(path.is_symlink());
}

#[test]
fn only_github_release_storage_is_accepted_for_a_single_redirect() {
    let asset =
        "release-assets.githubusercontent.com/github-production-release-asset/12/abcd?sig=test";
    assert!(allowed_asset_url(&format!("https://{asset}")));
    for url in [
        format!("http://{asset}"),
        format!("https://token@{asset}"),
        format!("https://{asset}#fragment"),
        format!("https://{ASSET_HOST}:8443/github-production-release-asset/12/test"),
        format!("https://{ASSET_HOST}/other/"),
        format!("https://{ASSET_HOST}.invalid/github-production-release-asset/12/test"),
        format!("https://{ASSET_HOST}@example.org/github-production-release-asset/12/test"),
    ] {
        assert!(!allowed_asset_url(&url), "{url}");
    }
    let server = Server::start(vec![
        Canned::bytes(302, vec![]).with_header("Location", "https://example.org/asset?secret"),
        Canned::bytes(206, vec![1]),
        Canned::bytes(404, vec![]),
    ])
    .unwrap();
    let agent = transport::agent(false);
    let url = server.base();
    for error in [
        DownloadError::Redirect,
        DownloadError::Network,
        DownloadError::Network,
    ] {
        assert_eq!(fetch_with(&agent, url).unwrap_err(), error);
    }
    assert_eq!(server.seen().len(), 3);
}

#[test]
fn window_exit_unlinks_the_partial_file_without_waiting_for_the_network() {
    use std::sync::mpsc;
    let dir = tempfile::tempdir().unwrap();
    let directory = dir.path();
    let asset = package(b"data");
    let control = DownloadControl::default();
    let other = directory.join(".pica-unrelated.part");
    fs::write(&other, b"never touch").unwrap();
    let (started, ready) = mpsc::channel();
    let (resume, paused) = mpsc::channel();
    std::thread::scope(|scope| {
        let asset = &asset;
        let token = &control;
        let download = scope.spawn(move || {
            asset.save_with(
                directory,
                token,
                |_| true,
                || {
                    started.send(()).unwrap();
                    paused.recv_timeout(Duration::from_secs(5)).unwrap();
                    Ok(&b"data"[..])
                },
            )
        });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(fs::read_dir(directory).unwrap().count(), 2);
        control.cancel();
        assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
        resume.send(()).unwrap();
        assert_eq!(download.join().unwrap(), Err(DownloadError::Cancelled));
    });
    assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
    assert_eq!(fs::read(&other).unwrap(), b"never touch");
    assert!(control.is_cancelled());
}
