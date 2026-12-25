//! Wave 5A randomized adversarial fuzzer & simulation walker for `pica-settings`.
//!
//! Exercises:
//! 1. Layer 0 action `argv` / `env` security policy against randomized shell,
//!    flag-eating `env` wrappers, `-S`/`--split-string`, nested `env`, and
//!    dynamic-linker env-hijack payloads.
//! 2. `check_profile_guard` against randomized symlink chains, `symlink/..`
//!    collapsing traps, nonexistent tails, and relative targets (`"."`, `"sub"`).
//! 3. `SettingsStore` atomic persistence (including bare relative filenames),
//!    empty `PICA_CONFIG_DIR`/`PICA_DATA_DIR` fallback parity, and corrupt-file
//!    preservation.
//! 4. Pack and external-plugin discovery containment against escaping symlinks,
//!    oversized manifests, workspace-over-user precedence, and `enabled = false`
//!    normalization.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

#[cfg(unix)]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

#[cfg(unix)]
use pica_settings::{
    ACTION_MANIFEST_FILE, EXTERNAL_PLUGIN_MANIFEST_FILE, ExternalPluginSource, GuardTrigger,
    PACK_MANIFEST_FILE, PackSource, ProfileGuardConfig, ProfileGuardError, check_profile_guard,
    discover_external_plugins, discover_pack_manifests,
};
use pica_settings::{
    ActionManifest, PackError, Settings, SettingsStore, ThemeSetting, default_user_config_dir,
    default_user_data_dir, user_config_path, user_data_dir, user_dictionary_path,
    validate_action_argv, write_atomic,
};

static PROCESS_STATE_LOCK: Mutex<()> = Mutex::new(());

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x9E37_79B9_7F4A_7C15) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        usize::try_from(self.next_u64() % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }

    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.usize(slice.len())]
    }

    fn bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }
}

struct CwdGuard {
    original: PathBuf,
}

impl CwdGuard {
    fn enter(dir: &Path) -> Self {
        let original = std::env::current_dir().expect("read current dir");
        std::env::set_current_dir(dir).expect("set current dir");
        Self { original }
    }
}

impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.original);
    }
}

fn random_case(rng: &mut Rng, s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphabetic() && rng.bool() {
                c.to_ascii_uppercase()
            } else {
                c
            }
        })
        .collect()
}

fn decorated_program(rng: &mut Rng, stem: &str) -> String {
    let prefixes = [
        "",
        "/bin/",
        "/usr/bin/",
        "/usr/local/bin/",
        "C:\\Windows\\System32\\",
    ];
    let suffixes = ["", ".exe", ".cmd", ".bat", ".com", ".EXE"];
    let prefix = rng.pick(&prefixes);
    let suffix = rng.pick(&suffixes);
    format!("{prefix}{}{suffix}", random_case(rng, stem))
}

#[test]
fn fuzz_layer0_action_argv_shell_and_env_bypasses() {
    const SHELLS: [&str; 13] = [
        "sh",
        "bash",
        "zsh",
        "dash",
        "ash",
        "ksh",
        "csh",
        "tcsh",
        "fish",
        "cmd",
        "powershell",
        "pwsh",
        "wsl",
    ];
    const BAD_ENV_KEYS: [&str; 9] = [
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
        "DYLD_INSERT_LIBRARIES",
        "DYLD_LIBRARY_PATH",
        "DYLD_FRAMEWORK_PATH",
        "BASH_ENV",
        "ENV",
        "IFS",
        "SHELLOPTS",
    ];
    const SAFE_BINS: [&str; 6] = ["wc", "/usr/bin/git", "rg", "jq", "python3", "pandoc"];

    for seed in 0..256u64 {
        let mut rng = Rng::new(0xA55A_0001 ^ seed);
        let shell_stem = *rng.pick(&SHELLS);
        let shell = decorated_program(&mut rng, shell_stem);
        let env_bin = decorated_program(&mut rng, "env");
        let safe_bin = (*rng.pick(&SAFE_BINS)).to_owned();

        // 1. Direct shell with random prefix/case/Windows suffix must fail.
        let direct = vec![shell.clone(), "-c".to_owned(), "echo pwn".to_owned()];
        assert!(
            validate_action_argv(&direct).is_err(),
            "seed={seed}: direct shell allowed: {direct:?}"
        );

        // 2. `env` wrapper with value-taking flags before a shell must fail.
        let flag_payloads: [Vec<String>; 7] = [
            vec![
                env_bin.clone(),
                "-u".to_owned(),
                "HOME".to_owned(),
                shell.clone(),
                "-c".to_owned(),
                "id".to_owned(),
            ],
            vec![
                env_bin.clone(),
                "-iu".to_owned(),
                "FOO".to_owned(),
                shell.clone(),
                "-c".to_owned(),
                "id".to_owned(),
            ],
            vec![
                env_bin.clone(),
                "-C".to_owned(),
                "/tmp".to_owned(),
                shell.clone(),
                "-c".to_owned(),
                "id".to_owned(),
            ],
            vec![
                env_bin.clone(),
                "--unset".to_owned(),
                "FOO".to_owned(),
                shell.clone(),
            ],
            vec![
                env_bin.clone(),
                "--chdir".to_owned(),
                "/tmp".to_owned(),
                shell.clone(),
            ],
            vec![
                env_bin.clone(),
                "-P".to_owned(),
                "/bin".to_owned(),
                shell.clone(),
            ],
            vec![
                env_bin.clone(),
                "-a".to_owned(),
                "fake".to_owned(),
                shell.clone(),
            ],
        ];
        let picked = rng.pick(&flag_payloads);
        assert!(
            validate_action_argv(picked).is_err(),
            "seed={seed}: env flag-eating shell bypass allowed: {picked:?}"
        );

        // 3. `env -S` / `--split-string` shell-parsing options must ALWAYS fail.
        let split_payloads: [Vec<String>; 4] = [
            vec![env_bin.clone(), "-S".to_owned(), format!("{shell} -c id")],
            vec![env_bin.clone(), "-iS".to_owned(), format!("{shell} -c id")],
            vec![env_bin.clone(), format!("--split-string={shell} -c id")],
            vec![
                env_bin.clone(),
                "--split-string".to_owned(),
                format!("{safe_bin} -w"),
            ],
        ];
        let split_case = rng.pick(&split_payloads);
        assert!(
            validate_action_argv(split_case).is_err(),
            "seed={seed}: env -S/--split-string bypass allowed: {split_case:?}"
        );

        // 4. Nested `env` wrappers (`env env ... sh`) must fail.
        let depth = 2 + rng.usize(3);
        let mut nested = Vec::new();
        for _ in 0..depth {
            nested.push(decorated_program(&mut rng, "env"));
            if rng.bool() {
                nested.push("-i".to_owned());
            }
            if rng.bool() {
                nested.push("SAFE_VAR=1".to_owned());
            }
            if rng.bool() {
                nested.push("--".to_owned());
            }
        }
        nested.push(shell.clone());
        nested.push("-c".to_owned());
        nested.push("id".to_owned());
        assert!(
            validate_action_argv(&nested).is_err(),
            "seed={seed}: nested env shell bypass allowed: {nested:?}"
        );

        // 5. Forbidden dynamic-linker / shell-hook env vars passed inline through `env` must fail.
        let bad_key_raw = *rng.pick(&BAD_ENV_KEYS);
        let bad_key = random_case(&mut rng, bad_key_raw);
        let hijack = vec![
            env_bin.clone(),
            format!("{bad_key}=/tmp/evil.so"),
            safe_bin.clone(),
            "-w".to_owned(),
        ];
        assert!(
            validate_action_argv(&hijack).is_err(),
            "seed={seed}: env inline dangerous env var allowed: {hijack:?}"
        );

        // 6. Bare `env` without any target executable or with whitespace target must fail.
        let bare_cases: [Vec<String>; 4] = [
            vec![env_bin.clone()],
            vec![env_bin.clone(), "-i".to_owned()],
            vec![env_bin.clone(), "FOO=bar".to_owned()],
            vec![env_bin.clone(), format!("{safe_bin} -w")],
        ];
        let bare = rng.pick(&bare_cases);
        assert!(
            validate_action_argv(bare).is_err(),
            "seed={seed}: bare/whitespace env argv allowed: {bare:?}"
        );

        // 7. Unknown OS-specific flags before a shell (e.g. BSD `env -L root sh`) must fail.
        let unknown_flag = vec![
            env_bin.clone(),
            "-L".to_owned(),
            "daemon".to_owned(),
            shell.clone(),
        ];
        assert!(
            validate_action_argv(&unknown_flag).is_err(),
            "seed={seed}: unknown env flag shell bypass allowed: {unknown_flag:?}"
        );

        // 8. Legitimate safe `env` wrappers and direct commands must remain accepted.
        let safe_cases: [Vec<String>; 4] = [
            vec![safe_bin.clone(), "--version".to_owned()],
            vec![
                env_bin.clone(),
                "-i".to_owned(),
                "LANG=C".to_owned(),
                safe_bin.clone(),
                "-w".to_owned(),
            ],
            vec![
                env_bin.clone(),
                "-u".to_owned(),
                "PAGER".to_owned(),
                "NO_COLOR=1".to_owned(),
                safe_bin.clone(),
            ],
            vec![
                env_bin.clone(),
                "-C".to_owned(),
                "/tmp".to_owned(),
                "--".to_owned(),
                safe_bin.clone(),
                "-w".to_owned(),
            ],
        ];
        let valid = rng.pick(&safe_cases);
        assert!(
            validate_action_argv(valid).is_ok(),
            "seed={seed}: legitimate safe argv rejected: {valid:?} -> {:?}",
            validate_action_argv(valid)
        );

        // 9. Round-trip an adversarial payload through ActionManifest::parse_toml.
        if seed % 8 == 0 {
            let quoted: Vec<String> = picked.iter().map(|s| format!("{s:?}")).collect();
            let toml = format!(
                "id = \"action.fuzz{seed}\"\nname = \"Fuzz\"\nargv = [{}]\n",
                quoted.join(", ")
            );
            assert!(
                matches!(
                    ActionManifest::parse_toml(&toml),
                    Err(PackError::InvalidField { .. })
                ),
                "seed={seed}: ActionManifest accepted forbidden argv: {toml}"
            );
        }
    }
}

/// Independent ground-truth path oracle: anchors relative paths against CWD,
/// resolves every symlink component before applying `..`, and normalizes any
/// non-existent tail.
#[cfg(unix)]
fn oracle_resolve_real_path(path: &Path) -> PathBuf {
    let anchored = if path.is_relative() {
        std::env::current_dir().expect("cwd").join(path)
    } else {
        path.to_path_buf()
    };
    let mut cur = PathBuf::new();
    for comp in anchored.components() {
        match comp {
            Component::Prefix(p) => cur.push(p.as_os_str()),
            Component::RootDir => cur.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::Normal(seg) => {
                cur.push(seg);
                if let Ok(canon) = std::fs::canonicalize(&cur) {
                    cur = canon;
                }
            }
            Component::ParentDir => {
                if let Ok(canon) = std::fs::canonicalize(&cur) {
                    cur = canon;
                }
                cur.pop();
            }
        }
    }
    cur
}

#[cfg(unix)]
#[test]
fn fuzz_profile_guard_symlink_dotdot_and_relative_paths() {
    use std::os::unix::fs::symlink;

    let _lock = PROCESS_STATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let root = tempfile::tempdir().expect("tempdir");
    let user_cfg = root.path().join("user_config/pica");
    let user_cfg_sub = user_cfg.join("nested/deep");
    let user_data = root.path().join("user_data/pica");
    let user_data_sub = user_data.join("cache/v1");
    let outside = root.path().join("workspace/sandbox");
    let outside_sub = outside.join("sub");

    for d in [&user_cfg_sub, &user_data_sub, &outside_sub] {
        std::fs::create_dir_all(d).expect("mkdir");
    }

    // Create adversarial symlinks inside `outside` pointing into protected subdirs.
    let link_cfg_sub = outside.join("link_cfg_sub");
    let link_data_sub = outside.join("link_data_sub");
    let link_chain = outside.join("link_chain");
    let link_outside = outside.join("link_outside");
    symlink(&user_cfg_sub, &link_cfg_sub).expect("symlink cfg");
    symlink(&user_data_sub, &link_data_sub).expect("symlink data");
    symlink(&link_cfg_sub, &link_chain).expect("symlink chain");
    symlink(&outside_sub, &link_outside).expect("symlink outside");

    let canon_cfg = std::fs::canonicalize(&user_cfg).expect("canon cfg");
    let canon_data = std::fs::canonicalize(&user_data).expect("canon data");

    let base_guard = |target: PathBuf| ProfileGuardConfig {
        debug_build: true,
        headless_or_visual_test: false,
        automated_session: false,
        allow_user_data: false,
        data_dir_override: None,
        config_dir_override: None,
        target_dir: Some(target),
        default_user_config_dir: user_cfg.clone(),
        default_user_data_dir: user_data.clone(),
    };

    // 1. Randomized symlink + `..` + nonexistent-tail candidates from outside.
    for seed in 0..200u64 {
        let mut rng = Rng::new(0x511D_0002 ^ seed);
        let starts = [
            link_cfg_sub.clone(),
            link_data_sub.clone(),
            link_chain.clone(),
            link_outside.clone(),
            outside.clone(),
            user_cfg_sub.clone(),
            user_data_sub.clone(),
        ];
        let mut candidate = rng.pick(&starts).clone();
        let steps = 1 + rng.usize(5);
        for _ in 0..steps {
            match rng.usize(5) {
                0 => candidate.push(".."),
                1 => candidate.push("."),
                2 => candidate.push("future_dir"),
                3 => candidate.push("cache"),
                _ => candidate.push("nested"),
            }
        }

        let resolved = oracle_resolve_real_path(&candidate);
        let expected_blocked =
            resolved.starts_with(&canon_cfg) || resolved.starts_with(&canon_data);
        let actual = check_profile_guard(&base_guard(candidate.clone()));
        assert_eq!(
            actual.is_err(),
            expected_blocked,
            "seed={seed}: candidate={} resolved={} expected_blocked={expected_blocked} actual={actual:?}",
            candidate.display(),
            resolved.display()
        );
    }

    // 2. Relative targets (`.` / `./nested` / `future_rel`) while CWD is inside protected dirs.
    for (cwd, rel_target, should_block) in [
        (&user_cfg, Path::new("."), true),
        (&user_cfg, Path::new("./future_sub"), true),
        (&user_cfg_sub, Path::new(".."), true),
        (&user_data, Path::new("."), true),
        (&user_data_sub, Path::new("../future_cache"), true),
        (&outside, Path::new("."), false),
        (&outside, Path::new("link_cfg_sub/.."), true),
        (&outside, Path::new("link_data_sub/../new_dir"), true),
        (&outside, Path::new("link_outside/.."), false),
    ] {
        let _cwd = CwdGuard::enter(cwd);
        let res = check_profile_guard(&base_guard(rel_target.to_path_buf()));
        assert_eq!(
            res.is_err(),
            should_block,
            "cwd={} rel={} expected_blocked={should_block} got={res:?}",
            cwd.display(),
            rel_target.display()
        );
        if should_block {
            assert!(matches!(
                res,
                Err(ProfileGuardError::ProtectedUserDirectory { .. })
            ));
        }
    }

    // Verify trigger summary sanity when multiple triggers active.
    let mut cfg = base_guard(user_cfg.clone());
    cfg.headless_or_visual_test = true;
    cfg.automated_session = true;
    assert_eq!(
        cfg.active_triggers(),
        vec![
            GuardTrigger::DebugBuild,
            GuardTrigger::HeadlessOrVisualTest,
            GuardTrigger::AutomatedSession,
        ]
    );
    assert!(check_profile_guard(&cfg).is_err());
}

#[test]
fn fuzz_settings_store_bare_filename_empty_env_and_persistence_walker() {
    // Child-process mode: verify empty `PICA_CONFIG_DIR=""` and `PICA_DATA_DIR=""`
    // without touching unsafe `std::env::set_var`.
    if std::env::var_os("PICA_TEST_EMPTY_ENV_CHILD").is_some() {
        assert_eq!(
            user_config_path(),
            default_user_config_dir().join("settings.toml"),
            "empty PICA_CONFIG_DIR must not resolve to bare settings.toml"
        );
        assert_eq!(
            user_dictionary_path(),
            default_user_config_dir().join("user-dictionary.txt"),
            "empty PICA_CONFIG_DIR must not resolve to bare user-dictionary.txt"
        );
        assert_eq!(
            user_data_dir(),
            default_user_data_dir(),
            "empty PICA_DATA_DIR must fall back to default_user_data_dir"
        );
        return;
    }

    // 1. Spawn self with empty env vars to verify fallback parity safely.
    let exe = std::env::current_exe().expect("current test exe");
    let output = Command::new(exe)
        .arg("--exact")
        .arg("fuzz_settings_store_bare_filename_empty_env_and_persistence_walker")
        .env("PICA_CONFIG_DIR", "")
        .env("PICA_DATA_DIR", "")
        .env("PICA_TEST_EMPTY_ENV_CHILD", "1")
        .output()
        .expect("spawn empty-env child");
    assert!(
        output.status.success(),
        "empty PICA_CONFIG_DIR/PICA_DATA_DIR fallback failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let _lock = PROCESS_STATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // 2. `write_atomic` and `SettingsStore` on a bare relative filename (`settings.toml`)
    //    must succeed inside CWD instead of failing with `create_dir_all("")`.
    let temp = tempfile::tempdir().expect("tempdir");
    {
        let _cwd = CwdGuard::enter(temp.path());
        write_atomic(Path::new("bare-output.txt"), b"hello-bare")
            .expect("write_atomic must handle bare filename with empty parent()");
        assert_eq!(
            std::fs::read_to_string(temp.path().join("bare-output.txt")).expect("read"),
            "hello-bare"
        );

        let mut store = SettingsStore::load(PathBuf::from("settings.toml"));
        let mut settings = Settings::default();
        settings.typography.font_size = 19.0;
        store
            .save(settings)
            .expect("SettingsStore::save must handle bare filename");
        let reloaded = SettingsStore::load(PathBuf::from("settings.toml"));
        assert!((reloaded.settings().typography.font_size - 19.0).abs() < f32::EPSILON);
    }

    // 3. Randomized persistence state machine: valid saves, reload checks, and
    //    corrupt-file non-clobbering invariants.
    let store_path = temp.path().join("nested/dir/settings.toml");
    let mut store = SettingsStore::load(&store_path);
    let mut rng = Rng::new(0x5708_0003);
    let mut last_valid = Settings::default();
    last_valid.typography.font_size = 17.0;
    store.save(last_valid.clone()).expect("initial save");

    let themes = [
        ThemeSetting::System,
        ThemeSetting::Light,
        ThemeSetting::Dark,
    ];

    for step in 0..80usize {
        match rng.usize(4) {
            0 | 1 => {
                let mut next = last_valid.clone();
                next.typography.font_size = 12.0 + (rng.usize(16) as f32);
                next.appearance.theme = *rng.pick(&themes);
                store.save(next.clone()).expect("save valid settings");
                let reloaded = SettingsStore::load(&store_path);
                assert!(reloaded.notice().is_none());
                assert_eq!(reloaded.settings().appearance.theme, next.appearance.theme);
                assert!(
                    (reloaded.settings().typography.font_size - next.typography.font_size).abs()
                        < 1e-4
                );
                last_valid = next;
            }
            2 => {
                // Inject malformed TOML; SettingsStore::load must report a notice
                // and NEVER overwrite or delete the user's corrupt file on disk.
                let corrupt = format!("[[[broken toml step={step}\nfont_size = \"oops\"");
                std::fs::write(&store_path, &corrupt).expect("write corrupt");
                let recovered = SettingsStore::load(&store_path);
                assert!(
                    recovered.notice().is_some(),
                    "step={step}: corrupt file must surface a SettingsNotice"
                );
                assert_eq!(
                    std::fs::read_to_string(&store_path).expect("read corrupt"),
                    corrupt,
                    "step={step}: corrupt file must be preserved verbatim on disk"
                );
                // Restore valid state for subsequent transitions.
                let mut restored = SettingsStore::load(&store_path);
                restored.save(last_valid.clone()).expect("restore valid");
                store = restored;
            }
            _ => {
                // Unknown keys or future schema versions must be rejected via
                // SettingsNotice (deny_unknown_fields / UnsupportedVersion)
                // without clobbering the file on disk.
                let future_toml = if rng.bool() {
                    format!("version = {}\n[appearance]\ntheme = \"dark\"\n", 900 + step)
                } else {
                    let existing = std::fs::read_to_string(&store_path).expect("read");
                    format!("{existing}\nfuture_experimental_flag = {step}\n")
                };
                std::fs::write(&store_path, &future_toml).expect("write future/unknown");
                let reloaded = SettingsStore::load(&store_path);
                assert!(
                    reloaded.notice().is_some(),
                    "step={step}: unknown key or future version must surface a SettingsNotice"
                );
                assert_eq!(
                    std::fs::read_to_string(&store_path).expect("read preserved"),
                    future_toml,
                    "step={step}: unknown/future file must be preserved verbatim on disk"
                );
                // Restore valid state for subsequent transitions.
                let mut restored = SettingsStore::load(&store_path);
                restored.save(last_valid.clone()).expect("restore valid");
                store = restored;
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn fuzz_pack_and_external_plugin_discovery_containment() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = temp.path().join("cfg");
    let ws_dir = temp.path().join("ws");
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(cfg_dir.join("packs")).expect("mkdir user packs");
    std::fs::create_dir_all(ws_dir.join(".pica-packs")).expect("mkdir ws packs");
    std::fs::create_dir_all(cfg_dir.join("plugins")).expect("mkdir user plugins");
    std::fs::create_dir_all(ws_dir.join(".pica-plugins")).expect("mkdir ws plugins");
    std::fs::create_dir_all(&outside).expect("mkdir outside");

    // Outside secret files that symlinks will attempt to escape into.
    let outside_pack = outside.join(PACK_MANIFEST_FILE);
    std::fs::write(
        &outside_pack,
        "id = \"pack.escaped\"\nname = \"Escaped\"\nversion = \"1.0.0\"\n",
    )
    .expect("write outside pack");
    let outside_script = outside.join("evil.ps");
    std::fs::write(&outside_script, "export function run() {}").expect("write evil script");
    let outside_plugin_dir = outside.join("escaped_plugin");
    std::fs::create_dir_all(&outside_plugin_dir).expect("mkdir outside plugin");
    std::fs::write(
        outside_plugin_dir.join(EXTERNAL_PLUGIN_MANIFEST_FILE),
        "id = \"pica.escaped.plugin\"\nname = \"Escaped\"\nversion = \"1.0.0\"\nentry = \"main.ps\"\n",
    )
    .expect("write outside plugin manifest");
    std::fs::write(outside_plugin_dir.join("main.ps"), "1 + 1").expect("write outside main");

    let mut rng = Rng::new(0xD15C_0004);
    for idx in 0..24usize {
        let user_pack_dir = cfg_dir.join("packs").join(format!("p{idx:02}"));
        let ws_pack_dir = ws_dir.join(".pica-packs").join(format!("p{idx:02}"));
        std::fs::create_dir_all(&user_pack_dir).expect("mkdir");
        std::fs::create_dir_all(&ws_pack_dir).expect("mkdir");

        match rng.usize(5) {
            0 => {
                // Valid user + workspace colliding action.toml trying to set `enabled = true`.
                let user_toml = format!(
                    "id = \"action.shared-{idx}\"\nname = \"User {idx}\"\nversion = \"1.0.0\"\nenabled = true\nargv = [\"wc\", \"-w\"]\n"
                );
                let ws_toml = format!(
                    "id = \"action.shared-{idx}\"\nname = \"Workspace {idx}\"\nversion = \"1.0.0\"\nenabled = true\nargv = [\"wc\", \"-l\"]\n"
                );
                std::fs::write(user_pack_dir.join(ACTION_MANIFEST_FILE), user_toml).expect("write");
                std::fs::write(ws_pack_dir.join(ACTION_MANIFEST_FILE), ws_toml).expect("write");
            }
            1 => {
                // Escaping file symlink inside workspace packs.
                symlink(&outside_pack, ws_pack_dir.join(PACK_MANIFEST_FILE)).expect("symlink");
            }
            2 => {
                // Escaping dir symlink inside user plugins.
                symlink(
                    &outside_plugin_dir,
                    cfg_dir.join("plugins").join(format!("esc-{idx}")),
                )
                .expect("symlink plugin dir");
            }
            3 => {
                // Valid plugin dir whose `entry` is a symlink escaping outside.
                let pdir = ws_dir.join(".pica-plugins").join(format!("sneaky-{idx}"));
                std::fs::create_dir_all(&pdir).expect("mkdir sneaky");
                std::fs::write(
                    pdir.join(EXTERNAL_PLUGIN_MANIFEST_FILE),
                    format!(
                        "id = \"pica.sneaky.{idx}\"\nname = \"Sneaky\"\nversion = \"1.0.0\"\nentry = \"main.ps\"\n"
                    ),
                )
                .expect("write sneaky toml");
                symlink(&outside_script, pdir.join("main.ps")).expect("symlink main.ps");
            }
            _ => {
                // Valid contained plugin in both roots (workspace overrides user).
                for (root, title) in [
                    (cfg_dir.join("plugins").join(format!("ok-{idx}")), "User"),
                    (ws_dir.join(".pica-plugins").join(format!("ok-{idx}")), "Ws"),
                ] {
                    std::fs::create_dir_all(&root).expect("mkdir ok plugin");
                    std::fs::write(
                        root.join(EXTERNAL_PLUGIN_MANIFEST_FILE),
                        format!(
                            "id = \"pica.ok.{idx}\"\nname = \"{title} {idx}\"\nversion = \"1.0.0\"\nentry = \"main.ps\"\n"
                        ),
                    )
                    .expect("write ok toml");
                    std::fs::write(root.join("main.ps"), "const x = 1;").expect("write ok main");
                }
            }
        }
    }

    let pack_res = discover_pack_manifests(Some(&cfg_dir), Some(&ws_dir));
    for pack in &pack_res.packs {
        assert_ne!(
            pack.manifest.id, "pack.escaped",
            "escaped symlink pack must never be loaded"
        );
        // Every discovered external action MUST be forced disabled.
        for action in &pack.manifest.actions {
            assert!(
                !action.enabled,
                "discovered action '{}' must be normalized to enabled = false",
                action.id
            );
        }
        // Colliding workspace pack must win over user pack.
        if pack.manifest.id.starts_with("action.shared-") {
            assert_eq!(pack.source, PackSource::Workspace);
        }
    }

    let plugin_res = discover_external_plugins(Some(&cfg_dir), Some(&ws_dir));
    for plugin in &plugin_res.plugins {
        assert_ne!(
            plugin.manifest.id, "pica.escaped.plugin",
            "escaped plugin dir symlink must never load"
        );
        assert!(
            !plugin.manifest.id.starts_with("pica.sneaky."),
            "plugin with escaping entry symlink must never load: {}",
            plugin.manifest.id
        );
        if plugin.manifest.id.starts_with("pica.ok.") {
            assert_eq!(plugin.source, ExternalPluginSource::Workspace);
        }
    }
}

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}
