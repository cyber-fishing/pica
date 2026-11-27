//! Shared helpers: a server over a temporary workspace and a JSON-RPC client.

#![allow(dead_code)] // Each test binary uses a different subset of the helpers.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Test helpers fail loudly.

use std::path::PathBuf;

use pica_mcp::{McpError, McpServer, ProposalId, ProposalOutcome, ServerConfig, WriteMode};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::{Value, json};
use tempfile::TempDir;

/// A server over `<temp>/a/b/root`, nested so that `../` escapes stay inside
/// the temporary directory.
pub struct Fixture {
    pub dir: TempDir,
    pub root: PathBuf,
    pub server: McpServer,
    next_id: u64,
}

/// The reply of a `tools/call`.
pub struct Reply {
    pub is_error: bool,
    pub content: Value,
}

impl Reply {
    /// The error code of a failed call.
    pub fn code(&self) -> &str {
        assert!(
            self.is_error,
            "expected a tool failure, got {}",
            self.content
        );
        self.content["code"].as_str().unwrap()
    }
}

pub fn fixture(mode: WriteMode, files: &[(&str, &[u8])]) -> Fixture {
    fixture_with(
        ServerConfig {
            mode,
            ..ServerConfig::default()
        },
        files,
    )
}

/// Like [`fixture`] with a full server configuration.
pub fn fixture_with(config: ServerConfig, files: &[(&str, &[u8])]) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("a").join("b").join("root");
    std::fs::create_dir_all(&root).unwrap();
    for (name, bytes) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    let workspace = WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap();
    let mut fixture = Fixture {
        dir,
        root,
        server: McpServer::new(workspace, config),
        next_id: 1,
    };
    let response = fixture.rpc(
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test-agent", "version": "1" } }),
    );
    assert!(response.get("result").is_some(), "{response}");
    fixture
}

impl Fixture {
    /// Sends a request and returns the parsed response line.
    pub fn rpc(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let response = self
            .server
            .handle_message(&line.to_string())
            .expect("a request gets a response");
        assert!(!response.contains('\n'), "response spans lines: {response}");
        let value: Value = serde_json::from_str(&response).unwrap();
        assert_eq!(value["id"], json!(id));
        value
    }

    /// Calls a tool; panics on a JSON-RPC error.
    pub fn tool(&mut self, name: &str, arguments: Value) -> Reply {
        let response = self.rpc(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        let result = response
            .get("result")
            .unwrap_or_else(|| panic!("JSON-RPC error: {response}"));
        let reply = Reply {
            is_error: result["isError"].as_bool().unwrap(),
            content: result["structuredContent"].clone(),
        };
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, reply.content, "text and structuredContent agree");
        reply
    }

    /// Calls a tool that must succeed and returns its result.
    pub fn ok(&mut self, name: &str, arguments: Value) -> Value {
        let reply = self.tool(name, arguments);
        assert!(!reply.is_error, "{name} failed: {}", reply.content);
        reply.content
    }

    /// Calls a tool that must fail and returns its error code and content.
    pub fn fail(&mut self, name: &str, arguments: Value) -> Reply {
        let reply = self.tool(name, arguments);
        assert!(
            reply.is_error,
            "{name} unexpectedly succeeded: {}",
            reply.content
        );
        reply
    }

    /// Accepts through the human-only API using the proposal's current manifest hash.
    pub fn accept(&mut self, id: ProposalId) -> Result<ProposalOutcome, McpError> {
        let hash = self
            .server
            .proposals()
            .find(|proposal| proposal.id == id)
            .map(|proposal| proposal.plan_hash().to_owned())
            .unwrap_or_default();
        self.server.accept_proposal(id, &hash)
    }

    pub fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.root.join(name)).unwrap()
    }

    /// The revision of an open document, via `doc_read`.
    pub fn revision(&mut self, path: &str) -> u64 {
        self.ok("doc_read", json!({ "path": path }))["revision"]
            .as_u64()
            .unwrap()
    }

    /// Undoes the last step of an open document once and returns its text;
    /// the history must hold nothing further.
    pub fn undo(&mut self, name: &str) -> String {
        let workspace = self.server.workspace_mut();
        let path = workspace.resolve(name).unwrap();
        let id = workspace.find_open(&path).unwrap();
        let document = workspace.document_mut(id).unwrap();
        assert!(document.undo(None).unwrap().is_some(), "nothing to undo");
        assert!(!document.can_undo(), "the edit was more than one undo step");
        document.text().to_string()
    }

    /// The text of an open document.
    pub fn text(&mut self, name: &str) -> String {
        self.ok("doc_read", serde_json::json!({ "path": name }))["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}
