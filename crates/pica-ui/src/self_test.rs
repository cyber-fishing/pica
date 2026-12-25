//! Two-phase headless release self-test (`pica-desktop --self-test <EMPTY_DIR>`).
//!
//! Exercises the real desktop `WorkbenchState` + Rune headless runtime against a
//! freshly populated CJK + space workspace path (`<dir>/文档库 Library`), saves
//! both settings and Markdown edits durably to disk, tears down the runtime, and
//! re-opens from disk in a second fresh runtime to verify persistence and math
//! rendering before emitting a machine-readable JSON report to stdout.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use pica_buffer::{BufferOffset, TextEdit, Transaction, UndoPolicy};
use pica_editor::ProjectionPolicy;
use pica_workbench::plugins::ids as plugin_ids;
use rune::Env;

use crate::state::{MAIN_WINDOW_KEY, WindowHost as _, WorkbenchState};

const WORKSPACE_FOLDER_NAME: &str = "文档库 Library";
const NOTE_FILENAME: &str = "note.md";
const INITIAL_NOTE: &str = "\
# Self Test

Inline $v_\\pi(s)$ and display math:

$$
v_\\pi(s) = \\sum_a \\pi(a\\mid s) q_\\pi(s,a)
$$
";
const APPENDED_LINE: &str = "\nAppended durable paragraph 中文测试.\n";
const FRAME_DT: f64 = 1.0 / 60.0;

/// Runs the two-phase headless release self-test inside `target_dir`.
///
/// Refuses non-empty directories and any path inside default real user
/// config/data directories so release smoke tests never touch user state.
/// Executes on an explicit 8 MiB worker thread so callers with small main-thread
/// stacks (such as Windows' default 1 MiB PE stack in debug builds) never overflow.
pub(crate) fn run_self_test(target_dir: &Path) -> Result<(), String> {
    const SELF_TEST_STACK_BYTES: usize = 8 * 1024 * 1024;
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("pica-self-test".to_owned())
            .stack_size(SELF_TEST_STACK_BYTES)
            .spawn_scoped(scope, || run_self_test_inner(target_dir))
            .map_err(|err| format!("failed to spawn self-test thread: {err}"))?;
        handle
            .join()
            .map_err(|_| "self-test worker thread panicked".to_owned())?
    })
}

fn run_self_test_inner(target_dir: &Path) -> Result<(), String> {
    let started = Instant::now();
    let dir = prepare_empty_target_dir(target_dir)?;
    let guard_cfg = pica_settings::ProfileGuardConfig::from_env_for_target(&dir)
        .with_headless_or_visual_test(true);
    pica_settings::check_profile_guard(&guard_cfg).map_err(|err| err.to_string())?;

    let ws_dir = dir.join(WORKSPACE_FOLDER_NAME);
    let cfg_dir = dir.join("config");
    fs::create_dir_all(&ws_dir)
        .map_err(|err| format!("failed to create workspace dir {}: {err}", ws_dir.display()))?;
    fs::create_dir_all(&cfg_dir)
        .map_err(|err| format!("failed to create config dir {}: {err}", cfg_dir.display()))?;
    let note_path = ws_dir.join(NOTE_FILENAME);
    fs::write(&note_path, INITIAL_NOTE)
        .map_err(|err| format!("failed to seed {}: {err}", note_path.display()))?;

    let cfg_file = cfg_dir.join("self-test-cfg.toml");

    // Phase 1: open workspace, save settings + document edit, render math, verify clean disk write.
    let phase1_math_imgs = run_phase_one(&ws_dir, &cfg_file)?;

    // Phase 2: fresh WorkbenchState + headless runtime re-opening persisted settings & note from disk.
    let phase2_math_imgs = run_phase_two(&ws_dir, &cfg_file)?;

    let elapsed_ms = started.elapsed().as_millis();
    let report = serde_json::json!({
        "ok": true,
        "workspace": ws_dir.display().to_string(),
        "phases": ["author_and_persist", "reopen_and_verify"],
        "phase1_math_images": phase1_math_imgs,
        "phase2_math_images": phase2_math_imgs,
        "elapsed_ms": elapsed_ms,
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&report)
            .map_err(|err| format!("failed to serialize self-test JSON report: {err}"))?
    );
    Ok(())
}

fn prepare_empty_target_dir(target_dir: &Path) -> Result<PathBuf, String> {
    if target_dir.exists() {
        if !target_dir.is_dir() {
            return Err(format!(
                "--self-test target {} exists and is not a directory",
                target_dir.display()
            ));
        }
        let mut entries = fs::read_dir(target_dir)
            .map_err(|err| format!("could not read {}: {err}", target_dir.display()))?;
        if entries
            .next()
            .transpose()
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Err(format!(
                "--self-test refuses non-empty directory {}; pass an empty or new directory",
                target_dir.display()
            ));
        }
    } else {
        fs::create_dir_all(target_dir)
            .map_err(|err| format!("could not create {}: {err}", target_dir.display()))?;
    }
    Ok(fs::canonicalize(target_dir).unwrap_or_else(|_| target_dir.to_path_buf()))
}

fn step_until_math_rendered(
    rt: &mut rune::Runtime<WorkbenchState>,
    phase: &str,
) -> Result<usize, String> {
    rt.frame(0.0);
    let mut img_count = 0usize;
    for _ in 0..120 {
        let _ = rt.state.app.islands.math.poll();
        rt.frame(FRAME_DT);
        if let Some(panic) = rt.panic_report() {
            return Err(format!("[{phase}] headless runtime panicked: {panic:?}"));
        }
        let dups = rt.duplicate_keys();
        if !dups.is_empty() {
            return Err(format!("[{phase}] duplicate element keys: {dups:?}"));
        }
        img_count = rt
            .elements()
            .into_iter()
            .filter(|e| e.role == "img")
            .count();
        if img_count > 0 && rt.state.app.islands.math.is_settled() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    if img_count == 0 {
        return Err(format!(
            "[{phase}] expected rendered math image element (`role == \"img\"`) within timeout"
        ));
    }
    Ok(img_count)
}

fn run_phase_one(ws_dir: &Path, cfg_file: &Path) -> Result<usize, String> {
    let settings_session = crate::settings::session_at(cfg_file);
    let mut state = WorkbenchState::open_with_settings_for_tests(ws_dir, settings_session)
        .map_err(|err| format!("[phase1] open workspace failed: {err}"))?;

    // Persist an explicit settings toggle via SettingsSession::save (single-writer path).
    let mut next_settings = state.settings_session().borrow().settings().clone();
    next_settings
        .plugins
        .set_enabled(plugin_ids::SITE_PUBLISHING, true);
    next_settings.typography.font_size = 17.0;
    state
        .settings_session()
        .borrow_mut()
        .save(next_settings)
        .map_err(|err| format!("[phase1] save settings failed: {err}"))?;
    for w in state.windows.values_mut() {
        w.settings_panel.sync_from_session();
        w.sub.theme_epoch = w.sub.theme_epoch.wrapping_add(1);
    }

    let doc_id = state
        .open_markdown(NOTE_FILENAME)
        .map_err(|err| format!("[phase1] open {NOTE_FILENAME} failed: {err}"))?;
    let _ = state.route(MAIN_WINDOW_KEY, |w| {
        w.set_projection(ProjectionPolicy::LiveWysiwyg);
    });

    let mut rt = crate::window::app(state).headless_runtime((1280.0, 820.0), Env::new(true, 1.0));
    let img_count = step_until_math_rendered(&mut rt, "phase1")?;

    // Append text through canonical DocumentSession transaction and save durably.
    let ts = crate::state::monotonic_now_timestamp();
    let pane_id = rt
        .state
        .windows
        .get(MAIN_WINDOW_KEY)
        .and_then(|w| w.active_pane_id(doc_id))
        .ok_or_else(|| "[phase1] missing active pane".to_owned())?;
    {
        let doc = rt
            .state
            .workspace
            .document_mut(doc_id)
            .ok_or_else(|| "[phase1] missing open document".to_owned())?;
        let end = doc.text().end();
        let edit_tx = Transaction::new(vec![TextEdit::replace(end..end, APPENDED_LINE)])
            .with_undo_policy(UndoPolicy::Boundary);
        doc.commit(Some(pane_id), &edit_tx, None, ts)
            .map_err(|err| format!("[phase1] commit edit failed: {err}"))?;
    }
    rt.state
        .workspace
        .save_document(doc_id)
        .map_err(|err| format!("[phase1] save document failed: {err}"))?;
    rt.frame(FRAME_DT);

    let still_dirty = rt
        .state
        .workspace
        .document(doc_id)
        .is_none_or(pica_editor::DocumentSession::is_dirty);
    if still_dirty {
        return Err("[phase1] document still dirty after save".to_owned());
    }
    let _ = BufferOffset::ZERO;
    Ok(img_count)
}

fn run_phase_two(ws_dir: &Path, cfg_file: &Path) -> Result<usize, String> {
    let settings_session = crate::settings::session_at(cfg_file);
    let loaded_settings = settings_session.borrow().settings().clone();
    if (loaded_settings.typography.font_size - 17.0).abs() > 0.01 {
        return Err(format!(
            "[phase2] persisted typography.font_size mismatch: expected 17.0, got {}",
            loaded_settings.typography.font_size
        ));
    }
    if !loaded_settings.plugins.enabled(plugin_ids::SITE_PUBLISHING) {
        return Err("[phase2] persisted site_publishing plugin setting was lost".to_owned());
    }

    let mut state = WorkbenchState::open_with_settings_for_tests(ws_dir, settings_session)
        .map_err(|err| format!("[phase2] reopen workspace failed: {err}"))?;
    let doc_id = state
        .open_markdown(NOTE_FILENAME)
        .map_err(|err| format!("[phase2] reopen {NOTE_FILENAME} failed: {err}"))?;
    let _ = state.route(MAIN_WINDOW_KEY, |w| {
        w.set_projection(ProjectionPolicy::LiveWysiwyg);
    });
    let text = state
        .workspace
        .document(doc_id)
        .map(|d| d.text().to_string())
        .ok_or_else(|| "[phase2] reopened document missing".to_owned())?;
    if !text.contains("Appended durable paragraph 中文测试.") {
        return Err(format!(
            "[phase2] persisted edit missing after reopen: {text:?}"
        ));
    }

    let mut rt = crate::window::app(state).headless_runtime((1280.0, 820.0), Env::new(true, 1.0));
    let img_count = step_until_math_rendered(&mut rt, "phase2")?;
    if rt
        .state
        .workspace
        .document(doc_id)
        .is_none_or(pica_editor::DocumentSession::is_dirty)
    {
        return Err("[phase2] reopened document unexpectedly dirty".to_owned());
    }
    Ok(img_count)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    #[test]
    fn self_test_succeeds_from_1mib_windows_sized_caller_stack() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("self-test-root");
        let handle = std::thread::Builder::new()
            .name("win-1mib-caller".to_owned())
            .stack_size(1024 * 1024)
            .spawn(move || super::run_self_test(&target))
            .expect("spawn 1 MiB caller thread");
        let outcome = handle
            .join()
            .expect("1 MiB caller thread must not overflow stack");
        assert_eq!(outcome, Ok(()));
    }
}
