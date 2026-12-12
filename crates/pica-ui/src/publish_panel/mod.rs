//! Publish Sidebar Panel and 5-step Schema-Driven Publish Wizard (`site_publishing` plugin).
//!
//! Targets come strictly from [`pica_publish::Registry`]. Stored records in
//! `.pica-publish/state.json` are untrusted: every target is validated and
//! titled through [`Registry::restore`], one-shot and advanced flags reset on
//! load, and URLs pass [`is_site_link`].

mod form;
mod format;
mod sidebar;
mod wizard;
mod wizard_view;

/// Stable element keys for keyboard focus and headless tests.
pub(crate) const PUBLISH_SIDEBAR_KEY: &str = "publish-sidebar";
pub(crate) const PUBLISH_WIZARD_DIALOG_KEY: &str = "publish-wizard-dialog";
pub(crate) const PUBLISH_REMOVE_DIALOG_KEY: &str = "publish-remove-dialog";

const DISCLOSURE_PAGE: usize = 25;

/// Safe HTTP(S) check for published site URLs before displaying or opening them.
pub(crate) use crate::ui_kit::is_site_link;

#[allow(unused_imports)]
pub(crate) use self::form::SchemaFormState;
#[allow(unused_imports)]
pub(crate) use self::format::{
    PublishHostAction, PublishNotice, PublishNoticeKind, age_text, age_text_at, result_text,
};
#[allow(unused_imports)]
pub(crate) use self::sidebar::{PublishSidebarState, TargetRow};
#[allow(unused_imports)]
pub(crate) use self::wizard::{PublishWizardState, WizardLaunch, WizardStep};

#[cfg(test)]
#[allow(unused_imports)]
use {
    crate::async_slot::lock_mutex as lock_or_recover,
    crate::i18n,
    crate::theme::WorkbenchTheme,
    pica_export::SiteBuildProgress,
    pica_publish::{
        Cancellation, Choice, ConfigError, ConfigSchema, ConfigValues, FailureKind, Field,
        FieldKind, GITHUB_PAGES_KIND, LastResult, Line, Notice, Outcome, Preview, ProgressSink,
        PublishError, PublishPlan, PublishService, Receipt, Registry, Restored, StateStore, Step,
        TargetId, TargetRecord,
    },
    pica_workspace::WorkspaceConfig,
    rune::{El, ScrollSpec, TextEdit, Tx, Waker, col, el, row, spacer, text},
    rune_kit::{
        Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, CopyButton,
        CopyButtonState, Dialog, Progress, SegmentedControl, TextInput,
    },
    std::path::PathBuf,
    std::sync::{Arc, Mutex},
    std::time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#[path = "../publish_panel_tests.rs"]
mod tests;
