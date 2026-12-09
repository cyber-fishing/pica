//! The real desktop socket host: roles, workspace pinning, persistent MCP and
//! shutdown when the last workbench window is removed.

#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "integration tests fail loudly on a timeout or an unexpected response"
)]

use std::sync::mpsc;
use std::time::Duration;

use gpui::{TestAppContext, VisualTestContext};
use pica_buffer::{TextEdit, Timestamp, Transaction};
use pica_ipc::{ClientKind, Endpoint, IpcClient, IpcError, Request, Response, SingleInstance};
use pica_ui::{
    Theme, WorkbenchView,
    shell::{WorkbenchWindow, serve_ipc},
};

fn drive_until(cx: &mut VisualTestContext, mut done: impl FnMut() -> bool, description: &str) {
    for _ in 0..500 {
        if done() {
            return;
        }
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
        std::thread::yield_now();
    }
    panic!("timed out waiting for {description}");
}

/// These tests are about the live buffer the test edits, which must stay out of the file, so nothing may save it by itself
/// (autosave has its own tests in `autosave.rs`).
fn manual_saving_only(cx: &mut gpui::App) {
    let manager = pica_ui::SettingsManager::ensure(cx);
    manager.update(cx, |manager, cx| {
        let mut settings = manager.settings().clone();
        settings.plugins.set_enabled("live_mcp", true);
        settings.files.auto_save = pica_settings::AutoSaveMode::Off;
        manager.save(settings, cx).expect("valid settings");
    });
}

fn remote_code(error: IpcError) -> String {
    match error {
        IpcError::Remote { code, .. } => code,
        other => panic!("expected a remote error, got {other}"),
    }
}

#[gpui::test]
fn desktop_socket_enforces_roles_supports_persistent_mcp_and_stops_on_close(
    cx: &mut TestAppContext,
) {
    let directory = tempfile::tempdir().expect("temp dir");
    let workspace = directory.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace");
    std::fs::write(workspace.join("笔记🙂.md"), "# Live 中文🙂\n").expect("note");
    let workspace = workspace.canonicalize().expect("canonical workspace");
    let other = directory.path().join("other");
    std::fs::create_dir(&other).expect("other workspace");
    let other = other.canonicalize().expect("canonical other");
    let endpoint = Endpoint::new(directory.path().join("ipc"));
    let instance = SingleInstance::acquire(endpoint.clone())
        .expect("acquire")
        .expect("primary");

    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        manual_saving_only(cx);
    });
    let (window, cx) = cx.add_window_view(WorkbenchView::new);
    window.update_in(cx, |view, window, cx| {
        view.open_folder(&workspace, window, cx).expect("folder");
        let doc = view.open_file_named("笔记🙂.md", window, cx).expect("note");
        let model = view.model().cloned().expect("model");
        model.update(cx, |model, cx| {
            model
                .update_document(doc, cx, |document| {
                    document.commit(
                        None,
                        &Transaction::new(vec![TextEdit::insert(
                            document.text().end(),
                            "未保存🙂\n```rust\nlet x = 1;\n",
                        )]),
                        None,
                        Timestamp::from_millis(1),
                    )
                })
                .expect("document")
                .expect("unsaved edit");
        });
    });
    // Connection threads are real OS threads: closing a socket drops a channel
    // sender there and wakes a foreground task from outside the test thread.
    // gpui's test scheduler rejects that unless the test declares that it mixes
    // real I/O into a deterministic run, which this one does by design.
    cx.executor().allow_parking();
    let workbench = window.clone();
    cx.update(|raw_window, cx| {
        let handle = WorkbenchWindow::new(raw_window.window_handle(), workbench);
        serve_ipc(instance, handle, cx);
    });

    let client_endpoint = endpoint.clone();
    let client_workspace = workspace.clone();
    let note = workspace.join("笔记🙂.md");
    let (done_tx, done_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let result = (|| -> Result<(), String> {
            let mut desktop = IpcClient::connect(&client_endpoint, ClientKind::Desktop)
                .map_err(|error| error.to_string())?;
            assert_eq!(
                desktop.request(&Request::Activate).expect("activate"),
                Response::Opened
            );
            assert_eq!(
                desktop
                    .request(&Request::Open { path: note })
                    .expect("open"),
                Response::Opened
            );
            assert_eq!(
                remote_code(
                    desktop
                        .request(&Request::Mcp {
                            message: "{}".to_owned(),
                        })
                        .expect_err("MCP request on a desktop connection")
                ),
                "wrong_client_kind"
            );

            let mut wrong_workspace =
                IpcClient::connect_workspace(&client_endpoint, other).expect("other handshake");
            assert_eq!(
                remote_code(
                    wrong_workspace
                        .request(&Request::Mcp {
                            message: "{\"jsonrpc\":\"2.0\",\"id\":90,\"method\":\"ping\"}"
                                .to_owned(),
                        })
                        .expect_err("workspace mismatch")
                ),
                "workspace_mismatch"
            );

            let mut mcp = IpcClient::connect_workspace(&client_endpoint, client_workspace)
                .expect("Live handshake");
            let Response::Mcp {
                message: Some(initialized),
            } = mcp
                .request(&Request::Mcp {
                    message: "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"clientInfo\":{\"name\":\"socket-test\",\"version\":\"1\"}}}".to_owned(),
                })
                .expect("initialize")
            else {
                panic!("initialize response");
            };
            let initialized: serde_json::Value =
                serde_json::from_str(&initialized).expect("initialize JSON");
            assert_eq!(initialized["id"], 1);
            assert!(initialized["result"]["serverInfo"].is_object());

            assert_eq!(
                mcp.request(&Request::Mcp {
                    message: "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}"
                        .to_owned(),
                })
                .expect("notification"),
                Response::Mcp { message: None }
            );
            let Response::Mcp {
                message: Some(pong),
            } = mcp
                .request(&Request::Mcp {
                    message: "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}".to_owned(),
                })
                .expect("persistent ping")
            else {
                panic!("ping response");
            };
            let pong: serde_json::Value = serde_json::from_str(&pong).expect("ping JSON");
            assert_eq!(pong["id"], 2);
            assert!(pong.get("error").is_none());
            let Response::Mcp {
                message: Some(search),
            } = mcp
                .request(&Request::Mcp {
                    message: "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"workspace_search\",\"arguments\":{\"query\":\"未保存🙂\"}}}".to_owned(),
                })
                .expect("deferred workspace search")
            else {
                panic!("search response");
            };
            let search: serde_json::Value = serde_json::from_str(&search).expect("search JSON");
            assert_eq!(search["id"], 3);
            assert_eq!(search["result"]["isError"], false);
            assert_eq!(
                search["result"]["structuredContent"]["hits"][0]["path"],
                "笔记🙂.md"
            );
            let Response::Mcp {
                message: Some(diagnostics),
            } = mcp
                .request(&Request::Mcp {
                    message: "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"workspace_diagnostics\",\"arguments\":{}}}".to_owned(),
                })
                .expect("deferred workspace diagnostics")
            else {
                panic!("diagnostics response");
            };
            let diagnostics: serde_json::Value =
                serde_json::from_str(&diagnostics).expect("diagnostics JSON");
            assert_eq!(diagnostics["id"], 4);
            assert_eq!(diagnostics["result"]["isError"], false);
            let report = &diagnostics["result"]["structuredContent"];
            assert_eq!(report["files"][0]["path"], "笔记🙂.md");
            assert!(report["files"][0]["revision"].is_u64());
            assert_eq!(report["files"][0]["diagnostics"][0]["code"], "VMD001");
            assert_eq!(report["stale"].as_array().expect("stale list").len(), 0);
            assert_eq!(
                std::fs::read_to_string(workspace.join("笔记🙂.md")).expect("disk note"),
                "# Live 中文🙂\n"
            );
            Ok(())
        })();
        done_tx.send(()).expect("done signal");
        result
    });
    drive_until(cx, || done_rx.try_recv().is_ok(), "socket client");
    worker
        .join()
        .expect("client thread")
        .expect("client checks");
    assert_eq!(
        window.read_with(cx, |view, cx| {
            view.active_document().and_then(|doc| {
                view.model().and_then(|model| {
                    model
                        .read(cx)
                        .session()
                        .document_path(doc)
                        .map(|path| path.as_str().to_owned())
                })
            })
        }),
        Some("笔记🙂.md".to_owned())
    );

    cx.update(|window, _| window.remove_window());
    drive_until(
        cx,
        || !endpoint.socket_path().exists(),
        "IPC shutdown after window close",
    );
    assert!(cx.windows().is_empty());
    assert!(IpcClient::connect(&endpoint, ClientKind::Desktop).is_err());
}

#[gpui::test]
fn disabling_live_mcp_rejects_an_existing_connection_and_reenabling_restores_it(
    cx: &mut TestAppContext,
) {
    let directory = tempfile::tempdir().expect("temp dir");
    let workspace = directory.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace");
    let workspace = workspace.canonicalize().expect("canonical workspace");
    let endpoint = Endpoint::new(directory.path().join("ipc"));
    let instance = SingleInstance::acquire(endpoint.clone())
        .expect("acquire")
        .expect("primary");

    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        manual_saving_only(cx);
    });
    let (window, cx) = cx.add_window_view(WorkbenchView::new);
    window.update_in(cx, |view, window, cx| {
        view.open_folder(&workspace, window, cx).expect("folder");
    });
    cx.executor().allow_parking();
    let workbench = window.clone();
    cx.update(|raw_window, cx| {
        let handle = WorkbenchWindow::new(raw_window.window_handle(), workbench);
        serve_ipc(instance, handle, cx);
    });

    let (ready_tx, ready_rx) = mpsc::channel();
    let (disable_tx, disable_rx) = mpsc::channel();
    let (disabled_tx, disabled_rx) = mpsc::channel();
    let (enable_tx, enable_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let client_workspace = workspace.clone();
    let worker = std::thread::spawn(move || -> Result<(), String> {
        let mut client = IpcClient::connect_workspace(&endpoint, client_workspace)
            .map_err(|error| error.to_string())?;
        let Response::Mcp {
            message: Some(initialized),
        } = client
            .request(&Request::Mcp {
                message: "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"clientInfo\":{\"name\":\"switch-test\",\"version\":\"1\"}}}".to_owned(),
            })
            .map_err(|error| error.to_string())?
        else {
            return Err("initialize did not return MCP JSON".to_owned());
        };
        let initialized: serde_json::Value =
            serde_json::from_str(&initialized).map_err(|error| error.to_string())?;
        assert_eq!(initialized["id"], 1);
        ready_tx.send(()).map_err(|error| error.to_string())?;

        disable_rx.recv().map_err(|error| error.to_string())?;
        let error = client
            .request(&Request::Mcp {
                message: "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}".to_owned(),
            })
            .expect_err("the existing connection must be refused while disabled");
        disabled_tx
            .send(remote_code(error))
            .map_err(|error| error.to_string())?;

        enable_rx.recv().map_err(|error| error.to_string())?;
        let Response::Mcp {
            message: Some(pong),
        } = client
            .request(&Request::Mcp {
                message: "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}".to_owned(),
            })
            .map_err(|error| error.to_string())?
        else {
            return Err("the re-enabled persistent connection did not answer".to_owned());
        };
        let pong: serde_json::Value =
            serde_json::from_str(&pong).map_err(|error| error.to_string())?;
        assert_eq!(pong["id"], 3);
        assert!(pong.get("error").is_none());
        done_tx.send(()).map_err(|error| error.to_string())?;
        Ok(())
    });

    let set_enabled = |cx: &mut VisualTestContext, enabled: bool| {
        cx.update(|_, cx| {
            let manager = pica_ui::SettingsManager::global(cx).expect("settings manager");
            manager.update(cx, |manager, cx| {
                let mut settings = manager.settings().clone();
                settings.plugins.set_enabled("live_mcp", enabled);
                manager.save(settings, cx).expect("save MCP switch");
            });
        });
    };
    drive_until(cx, || ready_rx.try_recv().is_ok(), "Live initialization");
    set_enabled(cx, false);
    disable_tx.send(()).expect("disable signal");
    let disabled_code = std::cell::RefCell::new(None);
    drive_until(
        cx,
        || {
            if let Ok(code) = disabled_rx.try_recv() {
                *disabled_code.borrow_mut() = Some(code);
            }
            disabled_code.borrow().is_some()
        },
        "disabled Live request",
    );
    assert_eq!(disabled_code.borrow().as_deref(), Some("mcp_disabled"));
    set_enabled(cx, true);
    enable_tx.send(()).expect("enable signal");
    drive_until(cx, || done_rx.try_recv().is_ok(), "re-enabled Live ping");
    worker
        .join()
        .expect("client thread")
        .expect("client checks");

    cx.update(|window, _| window.remove_window());
}

#[gpui::test]
fn desktop_open_creates_and_reuses_an_independent_workspace_window(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("temp dir");
    let first = directory.path().join("first");
    let second = directory.path().join("second");
    std::fs::create_dir(&first).expect("first workspace");
    std::fs::create_dir(&second).expect("second workspace");
    std::fs::write(first.join("first.md"), "# First\n").expect("first note");
    std::fs::write(second.join("second.md"), "# Second\n").expect("second note");
    let first = first.canonicalize().expect("canonical first");
    let second = second.canonicalize().expect("canonical second");
    let endpoint = Endpoint::new(directory.path().join("ipc"));
    let instance = SingleInstance::acquire(endpoint.clone())
        .expect("acquire")
        .expect("primary");

    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        manual_saving_only(cx);
    });
    let (primary, cx) = cx.add_window_view(WorkbenchView::new);
    primary.update_in(cx, |view, window, cx| {
        view.open_folder(&first, window, cx).expect("folder");
    });
    cx.executor().allow_parking();
    let workbench = primary.clone();
    cx.update(|raw_window, cx| {
        let handle = WorkbenchWindow::new(raw_window.window_handle(), workbench);
        serve_ipc(instance, handle, cx);
    });

    let client_endpoint = endpoint.clone();
    let desktop_second = second.clone();
    let live_second = second.clone();
    let first_note = first.join("first.md");
    let (done_tx, done_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let result = (|| -> Result<(), String> {
            let mut desktop = IpcClient::connect(&client_endpoint, ClientKind::Desktop)
                .map_err(|error| error.to_string())?;
            for path in [
                desktop_second.clone(),
                desktop_second.clone(),
                first_note.clone(),
            ] {
                assert_eq!(
                    desktop
                        .request(&Request::Open { path })
                        .map_err(|error| error.to_string())?,
                    Response::Opened
                );
            }

            let mut mcp = IpcClient::connect_workspace(&client_endpoint, live_second)
                .map_err(|error| error.to_string())?;
            let Response::Mcp {
                message: Some(initialized),
            } = mcp
                .request(&Request::Mcp {
                    message: "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"clientInfo\":{\"name\":\"second-window-test\",\"version\":\"1\"}}}".to_owned(),
                })
                .map_err(|error| error.to_string())?
            else {
                return Err("the second workspace did not answer MCP".to_owned());
            };
            let initialized: serde_json::Value =
                serde_json::from_str(&initialized).map_err(|error| error.to_string())?;
            assert_eq!(initialized["id"], 7);
            assert!(initialized["result"]["serverInfo"].is_object());
            Ok(())
        })();
        done_tx.send(()).expect("done signal");
        result
    });
    drive_until(cx, || done_rx.try_recv().is_ok(), "second workspace open");
    let client_result = worker.join().expect("client thread");
    let window_count = cx.windows().len();
    assert_eq!(window_count, 2, "repeated opens reuse the window");
    client_result.expect("client checks");

    assert_eq!(
        primary.read_with(cx, |view, cx| {
            view.active_document().and_then(|doc| {
                view.model().and_then(|model| {
                    model
                        .read(cx)
                        .session()
                        .document_path(doc)
                        .map(|path| path.as_str().to_owned())
                })
            })
        }),
        Some("first.md".to_owned()),
        "opening the first workspace routes back to its original window"
    );

    for window in cx.windows() {
        window
            .update(cx, |_, window, _| window.remove_window())
            .expect("close workbench");
    }
    drive_until(
        cx,
        || !endpoint.socket_path().exists(),
        "IPC shutdown after all windows close",
    );
    assert!(cx.windows().is_empty());
}
