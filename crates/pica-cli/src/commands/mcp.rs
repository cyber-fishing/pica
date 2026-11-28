//! `pica mcp`: serve a workspace over MCP.

use std::io::{BufRead, Write};

use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

use super::Outcome;
use crate::cli::{McpArgs, ModeArg};
use crate::error::CliError;

impl From<ModeArg> for WriteMode {
    fn from(mode: ModeArg) -> Self {
        match mode {
            ModeArg::ReadOnly => Self::ReadOnly,
            ModeArg::ReviewRequired => Self::ReviewRequired,
            ModeArg::AutoApply => Self::AutoApply,
        }
    }
}

/// Runs the server until `input` reaches EOF. `output` carries protocol lines
/// only.
///
/// # Errors
///
/// Returns the workspace-open failure or the first I/O error of the streams.
pub fn run(
    args: &McpArgs,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    #[cfg(unix)]
    if !args.headless {
        let endpoint = pica_ipc::Endpoint::user()?;
        if args.live || endpoint.socket_path().exists() {
            let workspace = std::fs::canonicalize(&args.workspace)
                .map_err(|source| CliError::io("resolving the Live MCP workspace", source))?;
            match pica_ipc::IpcClient::connect_workspace(&endpoint, workspace) {
                Ok(mut client) => {
                    client.use_long_request_timeout()?;
                    return serve_live(client, input, output);
                }
                // Auto-detection only: a socket left behind by a desktop app
                // that died without cleanup means no app is running, so serve
                // headless. An explicit `--live` still reports the failure.
                Err(error) if !args.live && is_stale_socket(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    #[cfg(not(unix))]
    if args.live {
        return Err(CliError::Usage(
            "--live currently requires the Unix current-user socket transport".to_owned(),
        ));
    }

    let workspace = WorkspaceSession::open(&args.workspace, WorkspaceConfig::default())?;
    let config = ServerConfig {
        mode: args.mode.into(),
        ..ServerConfig::default()
    };
    let mut server = McpServer::new(workspace, config);
    server
        .serve(input, output)
        .map_err(|source| CliError::io("serving MCP", source))?;
    Ok(Outcome::Success)
}

#[cfg(unix)]
fn serve_live(
    mut client: pica_ipc::IpcClient,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    const MAX_LINE_BYTES: usize = 32 << 20;
    let mut buffer = Vec::new();
    loop {
        match read_line(input, &mut buffer, MAX_LINE_BYTES)
            .map_err(|source| CliError::io("reading Live MCP input", source))?
        {
            Line::Eof => return Ok(Outcome::Success),
            Line::TooLong => write_protocol_error(
                output,
                "parse error: the line is longer than 33554432 bytes",
            )?,
            Line::Complete => match std::str::from_utf8(&buffer) {
                Ok(line) if line.trim().is_empty() => {}
                Ok(line) => {
                    match client.request(&pica_ipc::Request::Mcp {
                        message: line.trim().to_owned(),
                    })? {
                        pica_ipc::Response::Mcp {
                            message: Some(message),
                        } => write_output(output, message.as_bytes())?,
                        pica_ipc::Response::Mcp { message: None } => {}
                        _ => {
                            return Err(pica_ipc::IpcError::Protocol(
                                "expected an MCP response".to_owned(),
                            )
                            .into());
                        }
                    }
                }
                Err(_) => write_protocol_error(output, "parse error: input is not valid UTF-8")?,
            },
        }
    }
}

/// Whether connecting failed because nobody listens on the socket file.
#[cfg(unix)]
fn is_stale_socket(error: &pica_ipc::IpcError) -> bool {
    use std::io::ErrorKind;
    matches!(
        error,
        pica_ipc::IpcError::Io(io)
            if matches!(io.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound)
    )
}

#[cfg(unix)]
fn write_output(output: &mut dyn Write, bytes: &[u8]) -> Result<(), CliError> {
    output
        .write_all(bytes)
        .and_then(|()| output.write_all(b"\n"))
        .and_then(|()| output.flush())
        .map_err(|source| CliError::io("writing Live MCP output", source))
}

#[cfg(unix)]
fn write_protocol_error(output: &mut dyn Write, message: &str) -> Result<(), CliError> {
    let response = serde_json::json!({
        "jsonrpc": "2.0", "id": null,
        "error": {"code": -32700, "message": message},
    });
    write_output(output, response.to_string().as_bytes())
}

#[cfg(unix)]
enum Line {
    Eof,
    Complete,
    TooLong,
}

/// Reads one line without ever allocating beyond `max` bytes.
#[cfg(unix)]
fn read_line(input: &mut dyn BufRead, buffer: &mut Vec<u8>, max: usize) -> std::io::Result<Line> {
    buffer.clear();
    let mut too_long = false;
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return Ok(if too_long {
                Line::TooLong
            } else if buffer.is_empty() {
                Line::Eof
            } else {
                Line::Complete
            });
        }
        let newline = available.iter().position(|&byte| byte == b'\n');
        let content = newline.unwrap_or(available.len());
        if !too_long {
            if buffer.len().saturating_add(content) > max {
                too_long = true;
                buffer.clear();
            } else if let Some(chunk) = available.get(..content) {
                buffer.extend_from_slice(chunk);
            }
        }
        input.consume(newline.map_or(content, |at| at + 1));
        if newline.is_some() {
            return Ok(if too_long {
                Line::TooLong
            } else {
                Line::Complete
            });
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn live_input_is_bounded_and_overlong_lines_do_not_poison_the_next_line() {
        let mut input = Cursor::new(b"abcdef\nx\n");
        let mut buffer = Vec::new();
        assert!(matches!(
            read_line(&mut input, &mut buffer, 4).expect("first"),
            Line::TooLong
        ));
        assert!(buffer.is_empty());
        assert!(matches!(
            read_line(&mut input, &mut buffer, 4).expect("second"),
            Line::Complete
        ));
        assert_eq!(buffer, b"x");
    }

    #[test]
    fn live_stdio_keeps_one_connection_and_emits_no_notification_response() {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&workspace).expect("workspace");
        std::fs::write(workspace.join("doc.md"), "# Live\n").expect("document");
        let endpoint = pica_ipc::Endpoint::new(dir.path().join("ipc"));
        let primary = pica_ipc::SingleInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("primary");
        let host = std::thread::spawn(move || {
            let session = WorkspaceSession::open(&workspace, WorkspaceConfig::default())
                .expect("host workspace");
            let mut server = McpServer::new(session, ServerConfig::default());
            let mut connection = loop {
                if let Some(connection) = primary.try_accept().expect("accept") {
                    break connection;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            };
            while let Some(pica_ipc::Request::Mcp { message }) =
                connection.receive().expect("request")
            {
                let message = server.handle_live_message(1, &message);
                connection
                    .respond(&pica_ipc::Response::Mcp { message })
                    .expect("response");
            }
        });
        let mut client = pica_ipc::IpcClient::connect_workspace(
            &endpoint,
            dir.path()
                .join("workspace")
                .canonicalize()
                .expect("canonical"),
        )
        .expect("connect");
        client.use_long_request_timeout().expect("timeout");
        let mut input = Cursor::new(
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\"}}\n\
              {\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
              {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
        );
        let mut output = Vec::new();
        serve_live(client, &mut input, &mut output).expect("serve");
        host.join().expect("host");
        let lines: Vec<serde_json::Value> = String::from_utf8(output)
            .expect("UTF-8")
            .lines()
            .map(|line| serde_json::from_str(line).expect("JSON"))
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["id"], 1);
        assert!(lines[0]["result"]["serverInfo"].is_object());
        assert_eq!(lines[1]["id"], 2);
        assert_eq!(lines[1]["result"], serde_json::json!({}));
    }
}
