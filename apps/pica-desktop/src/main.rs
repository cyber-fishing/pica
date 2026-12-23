//! `pica-desktop [--serve | --background] [--keep-running] [--ipc-dir DIR] [FOLDER_OR_FILE] [RELATIVE_PATH] [-- TOOLING_ARGS]`:
//! opens a folder (or a file's folder, or the Welcome screen) in the
//! Pica desktop workbench, or runs the single-host service in `--serve`
//! (pure headless) or `--background` (windowless keep-alive) mode.
//! `PICA_THEME=light|dark` overrides the theme at startup, and
//! `PICA_PERF_MONITOR=1|log` enables Rune's live frame performance monitor.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::ExitCode;

fn invoked_as_pica_cli(arg0: Option<&OsStr>) -> bool {
    arg0.and_then(|a| Path::new(a).file_stem())
        .and_then(OsStr::to_str)
        .is_some_and(|stem| stem.eq_ignore_ascii_case("pica"))
}

#[cfg(target_os = "macos")]
const MALLOC_LARGE_CACHE_ENV: &str = "MallocLargeCache";
#[cfg(target_os = "macos")]
const MALLOC_REEXEC_GUARD_ENV: &str = "PICA_MALLOC_REEXEC";

/// Returns `true` when bare-binary macOS startup should re-exec once with
/// `MallocLargeCache=0` so `libmalloc` returns freed large heap buffers to the
/// OS instead of retaining 90–100+ MiB of idle RSS after closing heavy tabs.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn should_reexec_for_malloc_large_cache(
    is_help: bool,
    has_malloc_large_cache: bool,
    reexec_already_attempted: bool,
) -> bool {
    !is_help && !has_malloc_large_cache && !reexec_already_attempted
}

#[cfg(target_os = "macos")]
fn ensure_macos_malloc_large_cache_disabled(is_help: bool) {
    use std::os::unix::process::CommandExt as _;

    let has_malloc = std::env::var_os(MALLOC_LARGE_CACHE_ENV).is_some();
    let already_attempted = std::env::var_os(MALLOC_REEXEC_GUARD_ENV)
        .is_some_and(|value| value.as_os_str() == OsStr::new("1"));
    if !should_reexec_for_malloc_large_cache(is_help, has_malloc, already_attempted) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(std::env::args_os().skip(1))
        .env(MALLOC_LARGE_CACHE_ENV, "0")
        .env(MALLOC_REEXEC_GUARD_ENV, "1");
    if let Some(arg0) = std::env::args_os().next() {
        cmd.arg0(arg0);
    }
    // `CommandExt::exec` only returns on failure; fall through cleanly to normal startup.
    let _ = cmd.exec();
}

fn main() -> ExitCode {
    let raw_args: Vec<OsString> = std::env::args_os().collect();
    if invoked_as_pica_cli(raw_args.first().map(OsString::as_os_str)) {
        return pica_cli::run_cli_from_args(raw_args);
    }
    if raw_args.get(1).is_some_and(|a| a == "--cli") {
        let mut cli_args = Vec::with_capacity(raw_args.len().saturating_sub(1));
        cli_args.push(OsString::from("pica"));
        cli_args.extend(raw_args.into_iter().skip(2));
        return pica_cli::run_cli_from_args(cli_args);
    }
    if pica_cli::askpass::requested() {
        let prompt = raw_args.get(1).map_or(OsStr::new(""), OsString::as_os_str);
        return pica_cli::askpass::run(prompt);
    }
    let args: Vec<_> = raw_args.into_iter().skip(1).collect();
    if matches!(args.as_slice(), [arg] if arg == "--version" || arg == "-V") {
        println!("pica-desktop {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let is_help = args
        .iter()
        .take_while(|a| a.as_os_str() != OsStr::new("--"))
        .any(|a| a.as_os_str() == OsStr::new("--help") || a.as_os_str() == OsStr::new("-h"));
    #[cfg(target_os = "macos")]
    ensure_macos_malloc_large_cache_disabled(is_help);
    let _ = is_help;
    if pica_ui::should_prewarm_gpu(&args) {
        // Configure Rune's GPU suballocation policy and kick off asynchronous
        // GPU/shader prewarming before workspace discovery or AppKit startup.
        // Skipped for `--help`, pure headless `--serve`, and windowless `--background`.
        pica_ui::prepare_desktop_startup();
    }
    match pica_ui::run_from(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pica-desktop: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::should_reexec_for_malloc_large_cache;

    #[test]
    fn reexec_guard_skips_help_existing_env_and_second_attempt() {
        assert!(should_reexec_for_malloc_large_cache(false, false, false));
        assert!(!should_reexec_for_malloc_large_cache(true, false, false));
        assert!(!should_reexec_for_malloc_large_cache(false, true, false));
        assert!(!should_reexec_for_malloc_large_cache(false, false, true));
    }
}
