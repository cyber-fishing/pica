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
    let workspace = WorkspaceSession::open(&args.workspace, WorkspaceConfig::default())?;
    // `ServerConfig` is gaining fields in a parallel change; the struct update keeps this
    // call site compiling and on the defaults until then.
    #[allow(clippy::needless_update)]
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
