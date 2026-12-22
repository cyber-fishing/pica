use std::sync::Condvar;
use std::thread;

use pica_export::{BundledEnvironment, ExportEnvironment};
use pica_git::GitConfig;
use pica_publish::{
    Capabilities, Changes, GIT_REMOTE_KIND, Initial, PlanHandle, PublishContext, PublishTarget,
    Run, ThemeSupport,
};
use rune::{App, AppSpec, Env};

use super::*;

type PublishGate = Arc<(Mutex<bool>, Condvar)>;

const CUSTOM_TARGET_KIND: &str = "custom-test-target";
const TEST_CHOICES: &[Choice] = &[
    Choice {
        value: "light",
        label: "site_publish.light",
    },
    Choice {
        value: "dark",
        label: "site_publish.dark",
    },
];

struct CustomTestTarget {
    replaces_history: bool,
    gate: Option<PublishGate>,
}

impl CustomTestTarget {
    fn new() -> Self {
        Self {
            replaces_history: false,
            gate: None,
        }
    }
}

impl PublishTarget for CustomTestTarget {
    fn kind(&self) -> &'static str {
        CUSTOM_TARGET_KIND
    }
    fn name(&self) -> &'static str {
        "publish_center.target_git_remote"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            whole_site: true,
            can_update: true,
            uploads_media: true,
            themes: ThemeSupport::Local,
            offline_preview: true,
            guided_flow: false,
        }
    }
    fn schema(&self) -> ConfigSchema {
        ConfigSchema {
            fields: vec![
                Field::text("title", "site_publish.site_title")
                    .required()
                    .initial(Initial::Text("我的文档")),
                Field::text("remote", "site_publish.remote").required(),
                Field::text("url", "site_publish.url").kind(FieldKind::Url),
                Field::text("theme", "site_publish.theme")
                    .kind(FieldKind::Choice(TEST_CHOICES))
                    .initial(Initial::Text("light")),
                Field::text("replace", "site_publish.replace")
                    .kind(FieldKind::Flag)
                    .one_shot()
                    .advanced()
                    .initial(Initial::Flag(false)),
            ],
        }
    }
    fn describe(&self, values: &ConfigValues) -> String {
        format!("custom:{}", values.text("title"))
    }
    fn preview(&self, run: &Run<'_>, values: &ConfigValues) -> Result<Preview, PublishError> {
        run.progress.report(Step::CollectPages);
        Ok(Preview {
            values: values.clone(),
            pages: 4,
            assets: 2,
            notices: vec![
                Notice::Hidden("private/秘密.md".to_owned()),
                Notice::Unmatched("typo.md".to_owned()),
            ],
        })
    }
    fn plan(&self, run: &Run<'_>, values: &ConfigValues) -> Result<PublishPlan, PublishError> {
        run.progress.report(Step::CompareBranch);
        Ok(PublishPlan {
            values: values.clone(),
            destination: vec![Line::Text("https://docs.example.com/笔记/".to_owned())],
            changes: Changes {
                added: vec!["index.html".to_owned()],
                modified: vec!["notes.html".to_owned()],
                removed: Vec::new(),
            },
            replaces_history: self.replaces_history || values.flag("replace"),
            kind: CUSTOM_TARGET_KIND,
            handle: PlanHandle::new(()),
        })
    }
    fn publish(&self, run: &Run<'_>, _plan: &PublishPlan) -> Result<Receipt, PublishError> {
        run.progress.report(Step::Upload);
        if let Some(gate) = &self.gate {
            let (lock, cv) = &**gate;
            let mut released = lock_or_recover(lock);
            while !*released {
                if run.cancel.is_cancelled() {
                    return Err(PublishError::Cancelled);
                }
                let (next, _) = cv
                    .wait_timeout(released, Duration::from_millis(10))
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                released = next;
            }
        }
        if run.cancel.is_cancelled() {
            return Err(PublishError::Cancelled);
        }
        Ok(Receipt {
            outcome: Outcome::Published,
            url: Some("https://docs.example.com/笔记/".to_owned()),
            detail: Some("commit abc123".to_owned()),
            not_remembered: false,
        })
    }
}

fn wait_wizard(wizard: &mut PublishWizardState, pred: impl Fn(&PublishWizardState) -> bool) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        let _ = wizard.poll(0.0, None);
        if pred(wizard) {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for PublishWizardState condition");
}

fn test_service(root: &std::path::Path, extra: Option<Arc<dyn PublishTarget>>) -> PublishService {
    let mut registry = Registry::builtin();
    if let Some(target) = extra {
        registry.register(target).unwrap();
    }
    PublishService::new(
        Arc::new(registry),
        PublishContext {
            root: root.to_path_buf(),
            config: WorkspaceConfig::default(),
            environment: Arc::new(BundledEnvironment::installed()) as Arc<dyn ExportEnvironment>,
            git: GitConfig::system(),
            note_css: String::new(),
            custom_syntax: Default::default(),
        },
    )
}

#[test]
fn relative_age_covers_seconds_minutes_hours_and_days() {
    let now = 1_700_000_000;
    let just_now = age_text_at(now - 10, now);
    let mins = age_text_at(now - 5 * 60, now);
    let hours = age_text_at(now - 3 * 3600, now);
    let days = age_text_at(now - 2 * 86_400, now);
    assert!(!just_now.is_empty());
    assert!(mins.contains('5'), "{mins}");
    assert!(hours.contains('3'), "{hours}");
    assert!(days.contains('2'), "{days}");
}

#[test]
fn sidebar_strictly_restores_targets_and_rejects_forged_names_and_flags() {
    let temp = tempfile::tempdir().unwrap();
    let store = StateStore::new(temp.path(), WorkspaceConfig::default());
    store
        .update(|state| {
            let mut vals = ConfigValues::new();
            vals.set_text("remote", "https://github.com/octo/site.git");
            vals.set_text("branch", "gh-pages");
            vals.set_flag("force", true); // forged one-shot flag
            let id = state.upsert(GIT_REMOTE_KIND, "FORGED FAKE NAME", &vals);
            state.record_result(
                &id,
                LastResult {
                    at: 1_700_000_000,
                    ok: true,
                    url: Some("javascript:alert(1)".to_owned()),
                    message: "ok".to_owned(),
                },
            );
            // Invalid stored target (bad theme choice).
            let mut bad = ConfigValues::new();
            bad.set_text("remote", "https://github.com/octo/bad.git");
            bad.set_text("theme", "neon");
            let _ = state.upsert(GIT_REMOTE_KIND, "Looks fine", &bad);
        })
        .unwrap();

    let mut sidebar = PublishSidebarState::new(
        temp.path().to_path_buf(),
        WorkspaceConfig::default(),
        Arc::new(Registry::builtin()),
    );
    // Lazy: nothing loaded while hidden.
    assert!(sidebar.targets().is_none());

    sidebar.refresh_sync();
    let rows = sidebar.targets().expect("rows loaded");
    assert_eq!(rows.len(), 2);

    // Row 0: title comes from Registry::restore (describe), NOT "FORGED FAKE NAME".
    assert_ne!(rows[0].title(), Some("FORGED FAKE NAME"));
    assert_eq!(
        rows[0].title(),
        Some("https://github.com/octo/site.git:gh-pages")
    );
    // One-shot force flag was reset.
    assert!(!rows[0].restored.as_ref().unwrap().values.flag("force"));
    // Unsafe URL was stripped.
    assert_eq!(rows[0].validated_url(), None);

    // Row 1: invalid schema choice rejected.
    assert!(rows[1].restored.is_err());
    assert_eq!(rows[1].title(), None);

    // Removing a target updates state.json.
    let id = rows[1].id.clone();
    sidebar.remove(id);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        let _ = sidebar.poll();
        if sidebar.targets().is_some_and(|r| r.len() == 1) {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(sidebar.targets().unwrap().len(), 1);
}

#[test]
fn guided_github_pages_target_emits_handoff_action_from_step_one() {
    let temp = tempfile::tempdir().unwrap();
    let service = test_service(temp.path(), None);
    let mut wizard = PublishWizardState::new();
    wizard.open(service, WizardLaunch::default());
    assert!(matches!(wizard.step(), WizardStep::SelectTarget));

    wizard.choose_target(GITHUB_PAGES_KIND, None);
    assert!(!wizard.is_open());
    assert_eq!(
        wizard.take_actions(),
        vec![PublishHostAction::LaunchGitHubDocsSite]
    );
}

#[test]
fn schema_form_validates_all_field_kinds_and_runs_5_steps() {
    let temp = tempfile::tempdir().unwrap();
    let service = test_service(temp.path(), Some(Arc::new(CustomTestTarget::new())));
    let mut wizard = PublishWizardState::new();
    wizard.open(service, WizardLaunch::default());

    // Step 1 -> Step 2
    wizard.choose_target(CUSTOM_TARGET_KIND, None);
    assert!(matches!(wizard.step(), WizardStep::ConfigureForm));

    // Missing required field fails validation before preview.
    wizard.start_preview(None);
    assert!(matches!(
        wizard.error(),
        Some(PublishError::Config(ConfigError::Missing { key })) if key == "remote"
    ));

    // Invalid URL rejected by schema.
    wizard
        .form_mut()
        .unwrap()
        .set_text_value("remote", "https://github.com/octo/site.git");
    wizard
        .form_mut()
        .unwrap()
        .set_text_value("url", "ftp://bad.invalid");
    wizard.start_preview(None);
    assert!(matches!(
        wizard.error(),
        Some(PublishError::Config(ConfigError::InvalidUrl { .. }))
    ));

    // Fix URL, toggle choice & flag, advance Step 2 -> Step 3 (Preview).
    {
        let form = wizard.form_mut().unwrap();
        form.set_text_value("url", "https://docs.example.com");
        form.set_choice("theme", 1); // dark
        form.toggle_advanced();
        form.toggle_flag("replace"); // one-shot replace history
    }
    wizard.start_preview(None);
    wait_wizard(&mut wizard, |w| {
        matches!(w.step(), WizardStep::OfflinePreview(_))
    });

    // Step 3 -> Step 4 (Read-only Plan).
    wizard.start_plan();
    wait_wizard(&mut wizard, |w| {
        matches!(
            w.step(),
            WizardStep::ReviewPlan {
                confirm_replace: false,
                ..
            }
        )
    });

    // Two-step replace confirmation guard: first click flips confirm_replace without publishing.
    wizard.confirm_publish();
    assert!(matches!(
        wizard.step(),
        WizardStep::ReviewPlan {
            confirm_replace: true,
            ..
        }
    ));
    assert!(!wizard.is_busy());

    // Second click runs Step 5 (Confirmed Publish) & persists state.json without the one-shot flag.
    wizard.confirm_publish();
    wait_wizard(&mut wizard, |w| {
        matches!(w.step(), WizardStep::Completed(_))
    });
    assert!(wizard.take_actions().iter().any(|a| matches!(
        a,
        PublishHostAction::TargetPublished { kind, .. } if kind == CUSTOM_TARGET_KIND
    )));

    // Verify state.json contains NO one-shot flag!
    let state_file = temp.path().join(".pica-publish/state.json");
    let raw = std::fs::read_to_string(&state_file).unwrap();
    assert!(
        !raw.contains("\"replace\""),
        "one-shot flag leaked to state.json!"
    );
}

#[test]
fn busy_close_guard_blocks_dismissal_and_cancellation_stops_publish() {
    let temp = tempfile::tempdir().unwrap();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let target = CustomTestTarget {
        replaces_history: false,
        gate: Some(Arc::clone(&gate)),
    };
    let service = test_service(temp.path(), Some(Arc::new(target)));
    let mut wizard = PublishWizardState::new();
    wizard.open(service, WizardLaunch::default());
    wizard.choose_target(CUSTOM_TARGET_KIND, None);
    wizard
        .form_mut()
        .unwrap()
        .set_text_value("remote", "https://github.com/octo/site.git");
    wizard.start_plan();
    wait_wizard(&mut wizard, |w| {
        matches!(w.step(), WizardStep::ReviewPlan { .. })
    });

    wizard.confirm_publish();
    assert!(wizard.is_busy());
    assert!(!wizard.can_close());
    assert!(
        !wizard.request_close(),
        "busy close-guard must block Escape/X close"
    );
    assert!(wizard.is_open());

    // Explicit cancel stops work and closes.
    wizard.cancel_and_close();
    assert!(!wizard.is_open());
    assert!(!wizard.is_busy());
}

#[test]
fn headless_rune_runtime_renders_sidebar_and_wizard() {
    struct Harness {
        sidebar: PublishSidebarState,
        wizard: PublishWizardState,
    }
    let temp = tempfile::tempdir().unwrap();
    let service = test_service(temp.path(), Some(Arc::new(CustomTestTarget::new())));
    let mut sidebar = PublishSidebarState::new(
        temp.path().to_path_buf(),
        WorkspaceConfig::default(),
        Arc::new(Registry::builtin()),
    );
    sidebar.refresh_sync();
    let mut wizard = PublishWizardState::new();
    wizard.open(service, WizardLaunch::default());
    wizard.choose_target(CUSTOM_TARGET_KIND, None);

    let mut runtime = App::new(AppSpec::new(
        "publish-panel-smoke",
        (960.0, 640.0),
        || unreachable!(),
        |state: &Harness, _cx| {
            let theme = WorkbenchTheme::new(false);
            let mut overlays = Vec::new();
            let side = state
                .sidebar
                .view(theme, &mut overlays, |s: &mut Harness| &mut s.sidebar);
            state
                .wizard
                .overlay_view(theme, &mut overlays, |s: &mut Harness| &mut s.wizard);
            let mut root = col().w_full().h_full().child(side);
            for overlay in overlays {
                root = root.child(overlay);
            }
            root
        },
    ))
    .init(move || Harness { sidebar, wizard })
    .args(Vec::<String>::new())
    .headless_runtime((960.0, 640.0), Env::new(true, 1.0));
    runtime.frame(0.0);
    assert!(runtime.state.wizard.is_open());
}
