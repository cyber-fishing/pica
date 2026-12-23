//! Minimal std-only CLI launcher shim (`pica.exe` on Windows packages).
//!
//! Resolves the sibling `pica-desktop` executable in the same directory and
//! delegates all arguments via `--cli`, avoiding duplicating the ~50 MiB Rust
//! binary in Windows portable `.zip` and `.msi` packages.

use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("pica: failed to locate executable: {err}");
            return ExitCode::FAILURE;
        }
    };
    let target_name = if cfg!(windows) {
        "pica-desktop.exe"
    } else {
        "pica-desktop"
    };
    let target = exe.with_file_name(target_name);
    match Command::new(&target)
        .arg("--cli")
        .args(std::env::args_os().skip(1))
        .status()
    {
        Ok(status) => match status.code() {
            Some(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
            None => ExitCode::FAILURE,
        },
        Err(err) => {
            eprintln!("pica: failed to launch {}: {err}", target.display());
            ExitCode::FAILURE
        }
    }
}
