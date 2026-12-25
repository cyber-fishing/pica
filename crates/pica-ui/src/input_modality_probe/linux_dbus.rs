//! Pure-safe-Rust Linux D-Bus persistent connection & signal watcher for
//! Fcitx5/Fcitx4 (L1) and IBus private bus (L2) (`#612` E1).
//!
//! Zero `unsafe` code, zero periodic polling timers, zero per-probe fork/exec.

use pica_input_source::{ConversionMode, InputSourceSnapshot, classify_engine_id};

/// Converts Fcitx5/Fcitx4 `CurrentInputMethod()` and `State()` (`2` = active IME)
/// into a canonical [`InputSourceSnapshot`].
#[must_use]
pub(crate) fn fcitx_state_to_snapshot(id: String, state: Option<i32>) -> InputSourceSnapshot {
    let kind = classify_engine_id(&id);
    let uses_ime = kind.is_cjk() || state == Some(2);
    let conversion_mode = match state {
        Some(2) => ConversionMode::Native,
        Some(_) if uses_ime => ConversionMode::Direct,
        Some(_) => ConversionMode::Direct,
        None if kind.is_cjk() => ConversionMode::Native,
        None => ConversionMode::Direct,
    };
    let ascii_capable = conversion_mode == ConversionMode::Direct || !kind.is_cjk();
    InputSourceSnapshot {
        source_id: id,
        language: None,
        ascii_capable,
        uses_ime,
        conversion_mode,
    }
}

/// Converts an IBus engine name into a canonical [`InputSourceSnapshot`].
#[must_use]
pub(crate) fn ibus_engine_to_snapshot(id: String) -> InputSourceSnapshot {
    let is_cjk = classify_engine_id(&id).is_cjk();
    InputSourceSnapshot {
        source_id: id,
        language: None,
        ascii_capable: !is_cjk,
        uses_ime: is_cjk,
        conversion_mode: if is_cjk {
            ConversionMode::Native
        } else {
            ConversionMode::Direct
        },
    }
}

/// Extracts `IBUS_ADDRESS=...` from `~/.config/ibus/bus/<machine-id>-<display>`.
#[must_use]
pub(crate) fn parse_ibus_address_file(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("IBUS_ADDRESS=") else {
            continue;
        };
        let addr = rest.trim().trim_matches('"').trim_matches('\'');
        if !addr.is_empty() {
            return Some(addr.to_owned());
        }
    }
    None
}

#[cfg(target_os = "linux")]
mod imp {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use rune_dbus::{
        Connection, MatchRule, PollSource, SubscriptionId, TryRecv, Value, WakeReceiver,
        WakeSender, poll_until, wake_channel,
    };

    use super::{fcitx_state_to_snapshot, ibus_engine_to_snapshot, parse_ibus_address_file};
    use pica_input_source::InputSourceSnapshot;

    const CONNECT_TIMEOUT: Duration = Duration::from_millis(800);
    const RPC_TIMEOUT: Duration = Duration::from_millis(400);

    enum DbusCmd {
        Refresh,
        Shutdown,
    }

    /// Persistent background D-Bus watcher handle; dropping wakes `poll_until`
    /// immediately and tears down the thread without leaking descriptors.
    pub(crate) struct LinuxDbusWatcher {
        tx: WakeSender<DbusCmd>,
        _thread: Option<std::thread::JoinHandle<()>>,
    }

    impl LinuxDbusWatcher {
        pub(crate) fn start(
            on_change: Arc<dyn Fn(InputSourceSnapshot) + Send + Sync>,
        ) -> Option<Self> {
            let (tx, rx) = match wake_channel::<DbusCmd>() {
                Ok(pair) => pair,
                Err(_) => return None,
            };
            let handle = match std::thread::Builder::new()
                .name("pica-ime-dbus".to_owned())
                .spawn(move || run_watcher_thread(rx, on_change))
            {
                Ok(h) => h,
                Err(_) => return None,
            };
            Some(Self {
                tx,
                _thread: Some(handle),
            })
        }

        pub(crate) fn request_refresh(&self) {
            let _ = self.tx.try_send(DbusCmd::Refresh);
        }
    }

    impl Drop for LinuxDbusWatcher {
        fn drop(&mut self) {
            let _ = self.tx.try_send(DbusCmd::Shutdown);
        }
    }

    fn run_watcher_thread(
        rx: WakeReceiver<DbusCmd>,
        on_change: Arc<dyn Fn(InputSourceSnapshot) + Send + Sync>,
    ) {
        if let Ok(conn) = Connection::session_timeout(CONNECT_TIMEOUT) {
            for service in ["org.fcitx.Fcitx5", "org.fcitx.Fcitx"] {
                if conn.name_has_owner(service, RPC_TIMEOUT).unwrap_or(false) {
                    run_fcitx_loop(&conn, service, &rx, &on_change);
                    return;
                }
            }
        }
        if let Some(addr) = find_ibus_bus_address()
            && let Ok(conn) = Connection::connect_address(&addr, CONNECT_TIMEOUT)
        {
            run_ibus_loop(&conn, &rx, &on_change);
        }
    }

    fn emit_if_changed(
        last: &mut Option<InputSourceSnapshot>,
        next: InputSourceSnapshot,
        on_change: &Arc<dyn Fn(InputSourceSnapshot) + Send + Sync>,
    ) {
        if last.as_ref() != Some(&next) {
            *last = Some(next.clone());
            on_change(next);
        }
    }

    fn query_fcitx_snapshot(conn: &Connection, service: &str) -> Option<InputSourceSnapshot> {
        let id: String = conn
            .call(
                Some(service),
                "/controller",
                Some("org.fcitx.Fcitx.Controller1"),
                "CurrentInputMethod",
                &(),
                RPC_TIMEOUT,
            )
            .ok()?;
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let state: Option<i32> = conn
            .call(
                Some(service),
                "/controller",
                Some("org.fcitx.Fcitx.Controller1"),
                "State",
                &(),
                RPC_TIMEOUT,
            )
            .ok();
        Some(fcitx_state_to_snapshot(trimmed.to_owned(), state))
    }

    fn drain_cmds(rx: &WakeReceiver<DbusCmd>) -> (bool, bool) {
        let mut shutdown = false;
        let mut refresh = false;
        loop {
            match rx.try_recv() {
                TryRecv::Item(DbusCmd::Shutdown) | TryRecv::Closed => {
                    shutdown = true;
                    break;
                }
                TryRecv::Item(DbusCmd::Refresh) => refresh = true,
                TryRecv::Empty => break,
            }
        }
        (shutdown, refresh)
    }

    fn drain_subscriptions(conn: &Connection, subs: &[SubscriptionId]) -> bool {
        let mut saw_any = false;
        for &sub in subs {
            while conn.try_next_signal(sub).is_some() {
                saw_any = true;
            }
        }
        saw_any
    }

    fn run_fcitx_loop(
        conn: &Connection,
        service: &str,
        rx: &WakeReceiver<DbusCmd>,
        on_change: &Arc<dyn Fn(InputSourceSnapshot) + Send + Sync>,
    ) {
        let mut subs = Vec::new();
        for member in ["NewIcon", "NewToolTip", "NewStatus"] {
            if let Ok(id) = conn.subscribe(
                MatchRule::signal()
                    .interface("org.kde.StatusNotifierItem")
                    .member(member),
                RPC_TIMEOUT,
            ) {
                subs.push(id);
            }
        }
        if let Ok(id) = conn.subscribe(
            MatchRule::signal().interface("org.fcitx.Fcitx.Controller1"),
            RPC_TIMEOUT,
        ) {
            subs.push(id);
        }
        if let Ok(id) = conn.subscribe(
            MatchRule::signal()
                .interface("org.freedesktop.DBus")
                .member("NameOwnerChanged")
                .arg(0, service),
            RPC_TIMEOUT,
        ) {
            subs.push(id);
        }

        let mut last = None;
        if let Some(snap) = query_fcitx_snapshot(conn, service) {
            emit_if_changed(&mut last, snap, on_change);
        }

        loop {
            let mut sources = [PollSource::read(conn.as_fd()), PollSource::read(rx.as_fd())];
            if poll_until(&mut sources, None).is_err() {
                return;
            }
            if sources[1].is_readable() {
                rx.clear_wakeup();
                let (shutdown, refresh) = drain_cmds(rx);
                if shutdown {
                    return;
                }
                if refresh && let Some(snap) = query_fcitx_snapshot(conn, service) {
                    emit_if_changed(&mut last, snap, on_change);
                }
            }
            if sources[0].is_readable() {
                if sources[0].is_hup_or_err() || conn.pump_incoming().is_err() {
                    return;
                }
                if drain_subscriptions(conn, &subs)
                    && let Some(snap) = query_fcitx_snapshot(conn, service)
                {
                    emit_if_changed(&mut last, snap, on_change);
                }
            }
        }
    }

    pub(super) fn extract_ibus_engine_name(val: &Value) -> Option<String> {
        match val {
            Value::Str(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
            Value::Variant(inner) => extract_ibus_engine_name(inner),
            Value::Struct(fields) => fields.iter().find_map(|f| match f {
                Value::Str(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
                _ => None,
            }),
            _ => None,
        }
    }

    fn query_ibus_engine(conn: &Connection) -> Option<String> {
        let val: Value = conn
            .get_property(
                "org.freedesktop.IBus",
                "/org/freedesktop/IBus",
                "org.freedesktop.IBus",
                "GlobalEngine",
                RPC_TIMEOUT,
            )
            .ok()?;
        extract_ibus_engine_name(&val)
    }

    fn run_ibus_loop(
        conn: &Connection,
        rx: &WakeReceiver<DbusCmd>,
        on_change: &Arc<dyn Fn(InputSourceSnapshot) + Send + Sync>,
    ) {
        let engine_sub = conn
            .subscribe(
                MatchRule::signal()
                    .interface("org.freedesktop.IBus")
                    .member("GlobalEngineChanged"),
                RPC_TIMEOUT,
            )
            .ok();
        let panel_sub = conn
            .subscribe(
                MatchRule::signal()
                    .interface("org.freedesktop.IBus.Panel")
                    .member("UpdateProperty"),
                RPC_TIMEOUT,
            )
            .ok();
        let mut subs = Vec::new();
        if let Some(id) = engine_sub {
            subs.push(id);
        }
        if let Some(id) = panel_sub {
            subs.push(id);
        }

        let mut last = None;
        if let Some(engine) = query_ibus_engine(conn) {
            emit_if_changed(&mut last, ibus_engine_to_snapshot(engine), on_change);
        }

        loop {
            let mut sources = [PollSource::read(conn.as_fd()), PollSource::read(rx.as_fd())];
            if poll_until(&mut sources, None).is_err() {
                return;
            }
            if sources[1].is_readable() {
                rx.clear_wakeup();
                let (shutdown, refresh) = drain_cmds(rx);
                if shutdown {
                    return;
                }
                if refresh && let Some(engine) = query_ibus_engine(conn) {
                    emit_if_changed(&mut last, ibus_engine_to_snapshot(engine), on_change);
                }
            }
            if sources[0].is_readable() {
                if sources[0].is_hup_or_err() || conn.pump_incoming().is_err() {
                    return;
                }
                let mut direct_engine = None;
                if let Some(id) = engine_sub {
                    while let Some(msg) = conn.try_next_signal(id) {
                        if let Ok(name) = msg.decode_body::<String>()
                            && !name.trim().is_empty()
                        {
                            direct_engine = Some(name.trim().to_owned());
                        }
                    }
                }
                let panel_changed = panel_sub.is_some_and(|id| {
                    let mut saw = false;
                    while conn.try_next_signal(id).is_some() {
                        saw = true;
                    }
                    saw
                });
                let _ = subs.len();
                if let Some(engine) = direct_engine {
                    emit_if_changed(&mut last, ibus_engine_to_snapshot(engine), on_change);
                } else if panel_changed && let Some(engine) = query_ibus_engine(conn) {
                    emit_if_changed(&mut last, ibus_engine_to_snapshot(engine), on_change);
                }
            }
        }
    }

    fn find_ibus_bus_address() -> Option<String> {
        let home = std::env::var_os("HOME")?;
        let bus_dir = PathBuf::from(home).join(".config/ibus/bus");
        let entries = std::fs::read_dir(&bus_dir).ok()?;
        let machine_id = std::fs::read_to_string("/etc/machine-id")
            .or_else(|_| std::fs::read_to_string("/var/lib/dbus/machine-id"))
            .ok()
            .map(|s| s.trim().to_owned());
        let display = std::env::var("DISPLAY").ok().and_then(|d| {
            let trimmed = d.trim();
            let after_colon = trimmed.rsplit_once(':')?.1;
            let num = after_colon.split('.').next()?;
            (!num.is_empty()).then(|| num.to_owned())
        });

        let mut fallback: Option<PathBuf> = None;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if let (Some(mid), Some(disp)) = (&machine_id, &display)
                && name.starts_with(mid)
                && name.ends_with(&format!("-{disp}"))
                && let Ok(raw) = std::fs::read_to_string(&path)
                && let Some(addr) = parse_ibus_address_file(&raw)
            {
                return Some(addr);
            }
            fallback = Some(path);
        }
        let path = fallback?;
        let raw = std::fs::read_to_string(path).ok()?;
        parse_ibus_address_file(&raw)
    }
}

#[cfg(target_os = "linux")]
pub(crate) use imp::LinuxDbusWatcher;
