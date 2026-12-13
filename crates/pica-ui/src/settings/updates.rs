//! One non-blocking release check and one explicit package transfer per window.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use pica_github::release::{self, DownloadError, ReleasePackage, UpdateCheck, UpdateError};

use super::SettingsPanel;
use crate::async_slot::{ProgressTaskSlot, TaskSlot, WakerSlot};

type Checked = Result<Box<UpdateCheck>, &'static str>;

#[derive(Debug, Default)]
pub(crate) enum UpdateCheckState {
    #[default]
    Idle,
    Checking,
    Done(Checked),
}

#[derive(Debug, Default)]
pub(crate) enum DownloadState {
    #[default]
    Idle,
    Downloading(u8),
    Ready(PathBuf),
    Verifying,
    Changed,
    Failed(DownloadError),
}

/// Only an explicit installer click followed by a successful local recheck
/// may reach the system's open-file action.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UpdateNotice {
    Available(String),
    Downloaded,
    Failed,
    OpenInstaller(PathBuf),
}

pub(super) struct Updates {
    state: UpdateCheckState,
    check: TaskSlot<Option<Checked>>,
    automatic: bool,
    notice: Option<UpdateNotice>,
    download: DownloadState,
    transfer: ProgressTaskSlot<u8, Result<PathBuf, DownloadError>>,
    cancel: Option<Arc<AtomicBool>>,
    action_error: Option<&'static str>,
}

impl Updates {
    pub(super) fn new(waker: WakerSlot) -> Self {
        Self {
            state: UpdateCheckState::Idle,
            check: TaskSlot::with_waker(waker.clone()),
            automatic: false,
            notice: None,
            download: DownloadState::Idle,
            transfer: ProgressTaskSlot::with_waker(waker),
            cancel: None,
            action_error: None,
        }
    }

    fn check(&mut self, automatic: bool) {
        if self.check.is_running() || self.transfer.is_running() {
            return;
        }
        self.notice = None;
        self.automatic = automatic;
        self.state = UpdateCheckState::Checking;
        self.download = DownloadState::Idle;
        self.action_error = None;
        if self
            .check
            .start("pica-update-check", move || {
                if automatic && !claim_daily_check(&pica_settings::user_data_dir()).unwrap_or(false)
                {
                    return None;
                }
                Some(
                    release::check_latest()
                        .map(Box::new)
                        .map_err(|err| match err {
                            UpdateError::HttpStatus(403 | 429) => "settings.update_limited",
                            UpdateError::HttpStatus(404) => "settings.update_no_release",
                            UpdateError::InvalidMetadata(_) | UpdateError::ResponseTooLarge => {
                                "settings.update_invalid"
                            }
                            _ => "settings.update_offline",
                        }),
                )
            })
            .is_err()
        {
            self.state = UpdateCheckState::Done(Err("settings.update_offline"));
        }
    }

    pub(super) fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(result) = self.check.poll() {
            if self.automatic
                && let Some(Ok(check)) = &result
                && check.is_update_available()
            {
                self.notice = Some(UpdateNotice::Available(check.latest.to_string()));
            }
            self.state = result.map_or(UpdateCheckState::Idle, UpdateCheckState::Done);
            self.automatic = false;
            changed = true;
        }
        let poll = self.transfer.poll();
        if let Some(percent) = poll.progress {
            self.download = DownloadState::Downloading(percent);
            changed = true;
        }
        if let Some(result) = poll.finished {
            self.cancel = None;
            let rechecking = matches!(self.download, DownloadState::Verifying);
            self.download = match result {
                Ok(path) => {
                    self.notice = Some(if rechecking {
                        UpdateNotice::OpenInstaller(path.clone())
                    } else {
                        UpdateNotice::Downloaded
                    });
                    DownloadState::Ready(path)
                }
                Err(DownloadError::Cancelled) => DownloadState::Idle,
                Err(error) => {
                    self.notice = Some(UpdateNotice::Failed);
                    if rechecking {
                        DownloadState::Changed
                    } else {
                        DownloadState::Failed(error)
                    }
                }
            };
            changed = true;
        }
        changed
    }

    fn package(&self) -> Option<&ReleasePackage> {
        match &self.state {
            UpdateCheckState::Done(Ok(check)) => check.package.as_ref(),
            _ => None,
        }
    }

    fn cancel_transfer(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Release);
            self.transfer.cancel();
            self.download = DownloadState::Idle;
        }
    }
}

impl Drop for Updates {
    fn drop(&mut self) {
        self.cancel_transfer();
    }
}

impl SettingsPanel {
    pub(crate) fn update_check(&self) -> &UpdateCheckState {
        &self.updates.state
    }

    pub(crate) fn download_state(&self) -> &DownloadState {
        &self.updates.download
    }

    pub(crate) fn start_update_check(&mut self) {
        self.updates.check(false);
    }

    pub(crate) fn check_updates_on_startup(&mut self) {
        if self.baseline.general.check_updates_on_startup {
            self.updates.check(true);
        }
    }

    pub(crate) fn set_check_updates_on_startup(&mut self, enabled: bool) {
        Rc::make_mut(&mut self.draft)
            .general
            .check_updates_on_startup = enabled;
        self.preview_draft();
    }

    pub(crate) fn take_update_notice(&mut self) -> Option<UpdateNotice> {
        let notice = self.updates.notice.take()?;
        let on_page = self.is_open()
            && self.active_section == crate::settings_sections::SettingsSection::About;
        match (on_page, notice) {
            (true, open @ UpdateNotice::OpenInstaller(_)) => Some(open),
            (true, _) => None,
            // Don't launch an installer over a document if the user left About.
            (false, UpdateNotice::OpenInstaller(_)) => Some(UpdateNotice::Downloaded),
            (false, notice) => Some(notice),
        }
    }

    pub(crate) fn open_verified_installer(&mut self) {
        let updates = &mut self.updates;
        let (Some(asset), DownloadState::Ready(path)) = (updates.package(), &updates.download)
        else {
            return;
        };
        if updates.transfer.is_running() || !asset.kind().is_installer() {
            return;
        }
        let asset = asset.clone();
        let path = path.clone();
        updates.notice = None;
        updates.action_error = None;
        if updates
            .transfer
            .start("pica-verify-installer", None, move |_| {
                asset.verify_download(&path)?;
                Ok(path)
            })
            .is_ok()
        {
            updates.download = DownloadState::Verifying;
        } else {
            updates.action_error = Some("settings.update_open_error");
        }
    }

    pub(crate) fn update_action_error(&self) -> Option<&'static str> {
        self.updates.action_error
    }

    pub(crate) fn set_update_action_error(&mut self, error: Option<&'static str>) {
        self.updates.action_error = error;
    }

    pub(crate) fn cancel_update_download(&mut self) {
        self.updates.cancel_transfer();
    }

    pub(crate) fn download_update(&mut self, expected: &ReleasePackage, directory: PathBuf) {
        let updates = &mut self.updates;
        // A native file chooser may outlive an older metadata result.
        if updates.transfer.is_running() || updates.package() != Some(expected) {
            return;
        }
        let asset = expected.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        updates.notice = None;
        updates.cancel = Some(Arc::clone(&cancel));
        updates.action_error = None;
        updates.download = DownloadState::Downloading(0);
        let started = updates
            .transfer
            .start("pica-update-download", Some(0), move |reporter| {
                let mut previous = 0;
                asset.download_to(&directory, |bytes| {
                    if cancel.load(Ordering::Acquire) {
                        return false;
                    }
                    let percent = (100 * bytes / asset.size()).min(99) as u8;
                    if percent > previous {
                        reporter.report(percent);
                        previous = percent;
                    }
                    true
                })
            });
        if started.is_err() {
            updates.cancel = None;
            updates.download = DownloadState::Failed(DownloadError::Storage);
        }
    }
}

/// Record an attempt before the network call so repeated offline launches
/// also back off. The empty file stores only its modification time.
fn claim_daily_check(directory: &Path) -> io::Result<bool> {
    if !directory.is_absolute() {
        return Ok(false);
    }
    fs::create_dir_all(directory)?;
    let stamp = directory.join("last-update-check");
    match OpenOptions::new().write(true).create_new(true).open(&stamp) {
        Ok(_) => return Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    if !fs::symlink_metadata(&stamp)?.is_file() {
        return Ok(false);
    }
    let file = OpenOptions::new().read(true).write(true).open(stamp)?;
    if file.try_lock().is_err() {
        return Ok(false);
    }
    let now = SystemTime::now();
    let then = file.metadata()?.modified()?;
    if now
        .duration_since(then)
        .is_ok_and(|age| age < Duration::from_secs(86400))
    {
        return Ok(false);
    }
    file.set_modified(now)?;
    Ok(true)
}

#[cfg(test)]
mod tests;
