use super::*;

#[test]
fn one_primary_owns_the_endpoint_and_secondary_open_is_forwarded() {
    let dir = tempfile::tempdir().expect("temp dir");
    let endpoint = Endpoint::new(dir.path().join("ipc"));
    let primary = SingleInstance::acquire(endpoint.clone())
        .expect("acquire")
        .expect("primary");
    assert!(
        SingleInstance::acquire(endpoint.clone())
            .expect("second acquire")
            .is_none()
    );

    let worker = std::thread::spawn({
        let endpoint = endpoint.clone();
        move || IpcClient::open("笔记🙂.md", &endpoint)
    });
    let mut forwarded = None;
    for _ in 0..100 {
        if let Some(mut connection) = primary.try_accept().expect("accept") {
            assert_eq!(connection.kind(), ClientKind::Desktop);
            forwarded = connection.receive().expect("request");
            connection.respond(&Response::Opened).expect("response");
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    worker.join().expect("client").expect("forwarded");
    assert_eq!(
        forwarded,
        Some(Request::Open {
            path: PathBuf::from("笔记🙂.md")
        })
    );
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(endpoint.socket_path())
            .expect("socket metadata")
            .permissions(),
    );
    assert_eq!(mode & 0o777, 0o600);
    drop(primary);
    assert!(!endpoint.socket_path().exists());
    assert!(!endpoint.lock_path().exists());
}

#[test]
fn a_dead_owner_and_stale_socket_are_reclaimed_without_removing_other_files() {
    let dir = tempfile::tempdir().expect("temp dir");
    let endpoint = Endpoint::new(dir.path().join("ipc"));
    prepare_private_directory(endpoint.directory()).expect("directory");
    std::fs::write(endpoint.lock_path(), "99999999").expect("stale lock");
    let stale = std::os::unix::net::UnixListener::bind(endpoint.socket_path()).expect("socket");
    drop(stale);
    let primary = SingleInstance::acquire(endpoint.clone())
        .expect("reclaim")
        .expect("new primary");
    drop(primary);

    std::fs::write(endpoint.socket_path(), "not a socket").expect("regular file");
    assert!(SingleInstance::acquire(endpoint.clone()).is_err());
    assert!(endpoint.socket_path().exists());
}

/// Concurrent starters over a dead owner's leftover lock: exactly one
/// becomes primary and every other one is told so, never an error (#48).
#[test]
fn concurrent_starters_over_a_stale_lock_elect_exactly_one_primary() {
    for _ in 0..200 {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        prepare_private_directory(endpoint.directory()).expect("directory");
        std::fs::write(endpoint.lock_path(), "99999999").expect("stale lock");
        let start = std::sync::Arc::new(std::sync::Barrier::new(4));
        let starters: Vec<_> = (0..4)
            .map(|_| {
                let (endpoint, start) = (endpoint.clone(), std::sync::Arc::clone(&start));
                std::thread::spawn(move || {
                    start.wait();
                    SingleInstance::acquire(endpoint)
                })
            })
            .collect();
        let results: Vec<_> = starters
            .into_iter()
            .map(|starter| starter.join().expect("starter"))
            .collect();
        let primaries = results
            .iter()
            .filter(|result| matches!(result, Ok(Some(_))))
            .count();
        let secondaries = results
            .iter()
            .filter(|result| matches!(result, Ok(None)))
            .count();
        assert_eq!((primaries, secondaries), (1, 3));
    }
}

/// A starter that opened the lock file just before the owner closed must
/// not keep a lock on the unlinked file: it retries on the path's file.
#[test]
fn a_closing_owner_hands_over_to_the_next_starter() {
    let dir = tempfile::tempdir().expect("temp dir");
    let endpoint = Endpoint::new(dir.path().join("ipc"));
    let first = SingleInstance::acquire(endpoint.clone())
        .expect("acquire")
        .expect("primary");
    // Opened before the owner unlinks the file, like a racing starter.
    let early = File::open(endpoint.lock_path()).expect("early open");
    drop(first);
    assert!(!endpoint.lock_path().exists());
    rustix::fs::flock(&early, rustix::fs::FlockOperation::NonBlockingLockExclusive)
        .expect("the old file is free");
    let second = SingleInstance::acquire(endpoint.clone())
        .expect("acquire")
        .expect("the path's file is free too");
    assert!(endpoint.socket_path().exists());
    assert!(
        SingleInstance::acquire(endpoint.clone())
            .expect("third")
            .is_none()
    );
    drop(early);
    drop(second);
}

/// An instance whose lock file was replaced under it leaves the paths of
/// the instance that now owns them alone when it is dropped.
#[test]
fn dropping_an_ousted_instance_keeps_the_successors_endpoint() {
    let dir = tempfile::tempdir().expect("temp dir");
    let endpoint = Endpoint::new(dir.path().join("ipc"));
    let ousted = SingleInstance::acquire(endpoint.clone())
        .expect("acquire")
        .expect("primary");
    std::fs::remove_file(endpoint.lock_path()).expect("lock removed by someone");
    std::fs::remove_file(endpoint.socket_path()).expect("socket removed by someone");
    let successor = SingleInstance::acquire(endpoint.clone())
        .expect("acquire")
        .expect("successor");
    drop(ousted);
    assert!(endpoint.lock_path().exists(), "the successor's lock stays");
    assert!(
        endpoint.socket_path().exists(),
        "the successor's socket stays"
    );
    drop(successor);
    assert!(!endpoint.lock_path().exists());
    assert!(!endpoint.socket_path().exists());
}

#[test]
fn cli_commands_round_trip_with_workspace_and_json_payload() {
    let dir = tempfile::tempdir().expect("temp dir");
    let endpoint = Endpoint::new(dir.path().join("ipc"));
    let primary = SingleInstance::acquire(endpoint.clone())
        .expect("acquire")
        .expect("primary");
    let workspace = dir.path().canonicalize().expect("canonical");
    let worker = std::thread::spawn({
        let endpoint = endpoint.clone();
        let workspace = workspace.clone();
        move || {
            IpcClient::command(
                &endpoint,
                Some(workspace),
                "ui_status",
                serde_json::json!({ "verbose": true }),
                Some("test-cli".to_owned()),
                Some("auto-apply".to_owned()),
            )
        }
    });
    let mut connection = accepted(&primary);
    assert_eq!(connection.kind(), ClientKind::Cli);
    assert_eq!(connection.workspace(), Some(workspace.as_path()));
    let Some(Request::Command {
        command,
        args,
        client,
        mode,
        ..
    }) = connection.receive().expect("request")
    else {
        panic!("wrong request");
    };
    assert_eq!(command, "ui_status");
    assert_eq!(args["verbose"], serde_json::Value::Bool(true));
    assert_eq!(client.as_deref(), Some("test-cli"));
    assert_eq!(mode.as_deref(), Some("auto-apply"));
    connection
        .respond(&Response::CommandResult {
            data: serde_json::json!({ "live": true }),
        })
        .expect("response");
    assert_eq!(
        worker.join().expect("client").expect("command")["live"],
        serde_json::Value::Bool(true)
    );
}

#[allow(clippy::expect_used, reason = "a test helper; a failure is the point")]
fn accepted(primary: &SingleInstance) -> IpcConnection {
    loop {
        if let Some(connection) = primary.try_accept().expect("accept") {
            return connection;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A CLI control-plane connection may stay open across idle gaps longer
/// than the per-frame timeout (#49).
#[test]
fn an_idle_connection_stays_open_between_requests() {
    let dir = tempfile::tempdir().expect("temp dir");
    let endpoint = Endpoint::new(dir.path().join("ipc"));
    let primary = SingleInstance::acquire(endpoint.clone())
        .expect("acquire")
        .expect("primary");
    let workspace = dir.path().canonicalize().expect("canonical");
    let worker = std::thread::spawn({
        let endpoint = endpoint.clone();
        move || {
            let mut client = IpcClient::connect_cli(&endpoint, Some(workspace))?;
            let first = client.request(&Request::Command {
                workspace: None,
                command: "doc_read".to_owned(),
                args: serde_json::json!({ "path": "初始化🙂.md" }),
                client: None,
                mode: None,
            })?;
            std::thread::sleep(FRAME_TIMEOUT * 5);
            let second = client.request(&Request::Command {
                workspace: None,
                command: "ui_status".to_owned(),
                args: serde_json::json!({}),
                client: None,
                mode: None,
            })?;
            Ok::<_, IpcError>((first, second))
        }
    });
    let mut connection = accepted(&primary);
    let mut served = Vec::new();
    while let Ok(Some(Request::Command { command, .. })) = connection.receive() {
        served.push(command.clone());
        connection
            .respond(&Response::CommandResult {
                data: serde_json::json!({ "ok": command }),
            })
            .expect("response");
    }
    let (first, second) = worker
        .join()
        .expect("client")
        .expect("both requests answered");
    assert_eq!(served, ["doc_read", "ui_status"]);
    assert_eq!(
        first,
        Response::CommandResult {
            data: serde_json::json!({ "ok": "doc_read" })
        }
    );
    assert_eq!(
        second,
        Response::CommandResult {
            data: serde_json::json!({ "ok": "ui_status" })
        }
    );
}

/// A frame that stops half-way still times out, and is an error rather
/// than a clean end of the connection.
#[test]
fn a_stalled_frame_times_out_as_an_error() {
    let dir = tempfile::tempdir().expect("temp dir");
    let endpoint = Endpoint::new(dir.path().join("ipc"));
    let primary = SingleInstance::acquire(endpoint.clone())
        .expect("acquire")
        .expect("primary");
    let (stalled, release) = std::sync::mpsc::channel::<()>();
    let worker = std::thread::spawn({
        let endpoint = endpoint.clone();
        move || {
            let mut client = IpcClient::connect_cli(&endpoint, None).expect("connect");
            client
                .framed
                .get_mut()
                .write_all(&[0, 0])
                .expect("half a length prefix");
            let _ = release.recv();
        }
    });
    let mut connection = accepted(&primary);
    let started = std::time::Instant::now();
    let result = connection.receive();
    assert!(
        matches!(&result, Err(IpcError::Io(error)) if matches!(
            error.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        )),
        "{result:?}"
    );
    assert!(started.elapsed() < FRAME_TIMEOUT * 10);
    drop(stalled);
    worker.join().expect("client");
}

#[test]
fn a_client_that_hangs_up_while_idle_is_a_clean_end() {
    let dir = tempfile::tempdir().expect("temp dir");
    let endpoint = Endpoint::new(dir.path().join("ipc"));
    let primary = SingleInstance::acquire(endpoint.clone())
        .expect("acquire")
        .expect("primary");
    let worker = std::thread::spawn({
        let endpoint = endpoint.clone();
        move || {
            let client = IpcClient::connect_cli(&endpoint, None).expect("connect");
            std::thread::sleep(FRAME_TIMEOUT * 2);
            drop(client);
        }
    });
    let mut connection = accepted(&primary);
    assert!(matches!(connection.receive(), Ok(None)));
    worker.join().expect("client");
}
