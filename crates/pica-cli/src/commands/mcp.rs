//! `pica mcp`: serve a workspace over MCP.

use std::io::{BufRead, Write};

#[cfg(unix)]
use pica_mcp::stdio::{self, Frame};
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
    let credential = std::env::var_os("PICA_MCP_CREDENTIAL");
    let authenticated = credential.is_some();
    #[cfg(unix)]
    if !args.headless {
        let endpoint = pica_ipc::Endpoint::user()?;
        if args.live || authenticated || endpoint.socket_path().exists() {
            let workspace = std::fs::canonicalize(&args.workspace)
                .map_err(|source| CliError::io("resolving the Live MCP workspace", source))?;
            let connection = match credential {
                Some(secret) => {
                    let secret = secret.into_string().map_err(|_| {
                        CliError::Usage("PICA_MCP_CREDENTIAL must be UTF-8".to_owned())
                    })?;
                    pica_ipc::IpcClient::connect_authenticated(&endpoint, workspace, secret)
                }
                None => pica_ipc::IpcClient::connect_workspace(&endpoint, workspace),
            };
            match connection {
                Ok(mut client) => {
                    client.use_long_request_timeout()?;
                    return serve_live(client, input, output);
                }
                // Auto-detection only: a socket left behind by a desktop app
                // that died without cleanup means no app is running, so serve
                // headless. An explicit `--live` still reports the failure.
                Err(error) if !args.live && !authenticated && is_stale_socket(&error) => {}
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

    if authenticated {
        return Err(CliError::Usage(
            "PICA_MCP_CREDENTIAL requires a Live desktop connection".to_owned(),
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
    let mut reader = stdio::Reader::new(stdio::DEFAULT_MAX_LINE_BYTES);
    loop {
        let response = match reader
            .read(input)
            .map_err(|source| CliError::io("reading Live MCP input", source))?
        {
            Frame::Eof => return Ok(Outcome::Success),
            Frame::Blank => None,
            Frame::ParseError(response) => Some(response),
            Frame::Message(message) => match client.request(&pica_ipc::Request::Mcp {
                message: message.to_owned(),
            })? {
                pica_ipc::Response::Mcp { message } => message,
                _ => {
                    return Err(pica_ipc::IpcError::Protocol(
                        "expected an MCP response".to_owned(),
                    )
                    .into());
                }
            },
        };
        if let Some(response) = response {
            stdio::write_response(output, &response)
                .map_err(|source| CliError::io("writing Live MCP output", source))?;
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

#[cfg(all(test, unix))]
mod tests {
    use std::io::Cursor;

    use super::*;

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
            b" \t\r\n\
              {\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\"}}\r\n\
              {\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
              \xff\n\
              {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}",
        );
        let mut output = Vec::new();
        serve_live(client, &mut input, &mut output).expect("serve");
        host.join().expect("host");
        let lines: Vec<serde_json::Value> = String::from_utf8(output)
            .expect("UTF-8")
            .lines()
            .map(|line| serde_json::from_str(line).expect("JSON"))
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["id"], 1);
        assert!(lines[0]["result"]["serverInfo"].is_object());
        assert_eq!(lines[1]["id"], serde_json::Value::Null);
        assert_eq!(lines[1]["error"]["code"], -32700);
        assert_eq!(
            lines[1]["error"]["message"],
            "parse error: input is not valid UTF-8"
        );
        assert_eq!(lines[2]["id"], 2);
        assert_eq!(lines[2]["result"], serde_json::json!({}));
    }
}
