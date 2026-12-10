//! The MCP methods beyond the base protocol: lifecycle, tools and resources.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ErrorCode, ToolFailure};
use crate::gate::DocGate;
use crate::identity::{LiveAgent, ProposalOwner};
use crate::protocol::{INVALID_PARAMS, INVALID_REQUEST, RequestId, RpcError, SERVER_ERROR};
use crate::resources::{ResourceContext, ResourceError};
use crate::server::{McpServer, parse_params};
use crate::tools::{self, Tool, ToolContext, ToolKind};

/// Protocol versions this server speaks, oldest first.
const SUPPORTED_VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];
/// The version offered when the client's is not supported.
const LATEST_VERSION: &str = "2025-06-18";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeParams {
    protocol_version: String,
    client_info: Option<ClientInfo>,
}

#[derive(Deserialize)]
struct ClientInfo {
    name: String,
}

#[derive(Deserialize)]
struct CallParams {
    name: String,
    arguments: Option<Value>,
}

#[derive(Deserialize)]
struct ReadParams {
    uri: String,
}

impl McpServer {
    pub(crate) fn initialize(&mut self, params: Option<Value>) -> Result<Value, RpcError> {
        if self.initialized {
            return Err(RpcError::new(
                INVALID_REQUEST,
                "already initialized; the client identity is fixed by the first initialize",
            ));
        }
        let params: InitializeParams = parse_params(params)?;
        if let Some(info) = params.client_info.filter(|info| !info.name.is_empty()) {
            self.client = info.name;
        }
        self.initialized = true;
        let version = if SUPPORTED_VERSIONS.contains(&params.protocol_version.as_str()) {
            params.protocol_version.as_str()
        } else {
            LATEST_VERSION
        };
        let mut capabilities = json!({ "tools": {}, "resources": {} });
        if self.live && self.live_agent != LiveAgent::Revoked {
            capabilities["experimental"] = json!({
                "picaReview": {
                    "version": 1,
                    "feedback": "poll",
                    "role": if self.live_agent.is_reviewer() { "reviewer" } else { "author" },
                },
            });
        }
        Ok(json!({
            "protocolVersion": version,
            "capabilities": capabilities,
            "serverInfo": { "name": "pica", "version": env!("CARGO_PKG_VERSION") },
        }))
    }

    fn tool_denial(&self, tool: &dyn Tool) -> Option<ErrorCode> {
        if self.live_agent == LiveAgent::Revoked
            || (tool.reviewer_only() && !self.live_agent.is_reviewer())
        {
            return Some(ErrorCode::ReviewerRequired);
        }
        if tool.kind() == ToolKind::Approval {
            return (!self.agent_review_enabled()).then_some(ErrorCode::AgentReviewDisabled);
        }
        if self.live_agent.is_reviewer()
            && (tool.kind() != ToolKind::Read || tool.name() == "editor_reveal")
        {
            return Some(ErrorCode::WriteForbidden);
        }
        None
    }

    pub(crate) fn tools_list(&self) -> Value {
        let tools: Vec<Value> = self
            .tools
            .iter()
            .filter(|tool| (self.live || !tool.live_only()) && self.tool_denial(&***tool).is_none())
            .map(|tool| tools::describe(&**tool))
            .collect();
        json!({ "tools": tools })
    }

    pub(crate) fn prepare_live_search(
        &mut self,
        id: RequestId,
        params: Option<Value>,
    ) -> crate::live::LiveMessage {
        if !self.initialized {
            return crate::live::LiveMessage::Response(Some(crate::protocol::failure(
                Some(&id),
                &RpcError::new(SERVER_ERROR, "server not initialized"),
            )));
        }
        let params: CallParams = match parse_params(params) {
            Ok(params) => params,
            Err(error) => {
                return crate::live::LiveMessage::Response(Some(crate::protocol::failure(
                    Some(&id),
                    &error,
                )));
            }
        };
        let arguments = params.arguments.unwrap_or_else(|| json!({}));
        let prepared = tools::validate_payload(&arguments, self.config.max_payload_bytes)
            .and_then(|()| tools::prepare_workspace_search(arguments));
        match prepared {
            Ok(query) => crate::live::LiveMessage::Search(crate::live::LiveSearch::new(
                id,
                self.workspace.snapshot(),
                query,
            )),
            Err(error) => {
                crate::live::LiveMessage::Response(Some(crate::live::complete_tool(id, Err(error))))
            }
        }
    }

    pub(crate) fn prepare_live_diagnostics(
        &mut self,
        id: RequestId,
        params: Option<Value>,
    ) -> crate::live::LiveMessage {
        if !self.initialized {
            return crate::live::LiveMessage::Response(Some(crate::protocol::failure(
                Some(&id),
                &RpcError::new(SERVER_ERROR, "server not initialized"),
            )));
        }
        let params: CallParams = match parse_params(params) {
            Ok(params) => params,
            Err(error) => {
                return crate::live::LiveMessage::Response(Some(crate::protocol::failure(
                    Some(&id),
                    &error,
                )));
            }
        };
        let arguments = params.arguments.unwrap_or_else(|| json!({}));
        match tools::validate_payload(&arguments, self.config.max_payload_bytes)
            .and_then(|()| tools::prepare_workspace_diagnostics(arguments))
        {
            Ok(()) => crate::live::LiveMessage::Diagnostics(crate::live::LiveDiagnostics::new(
                id,
                self.workspace.diagnostics_snapshot(),
            )),
            Err(error) => {
                crate::live::LiveMessage::Response(Some(crate::live::complete_tool(id, Err(error))))
            }
        }
    }

    pub(crate) fn prepare_live_export(
        &mut self,
        id: RequestId,
        params: Option<Value>,
    ) -> crate::live::LiveMessage {
        use crate::live::{LiveExport, LiveMessage, complete_tool};
        use tools::doc_export::{ExportIntent, ExportJob};
        let call: CallParams = match parse_params(params.clone()) {
            Ok(call) => call,
            Err(error) => {
                return LiveMessage::Response(Some(crate::protocol::failure(Some(&id), &error)));
            }
        };
        let args = call.arguments.unwrap_or_else(|| json!({}));
        let intent = tools::validate_payload(&args, self.config.max_payload_bytes).and_then(|()| {
            let mut gate = DocGate {
                workspace: &mut self.workspace,
                ledger: &mut self.ledger,
                cache: &mut self.cache,
                export: &*self.export,
            };
            match tools::doc_export::export_intent(&mut gate, self.config.mode, args)? {
                ExportIntent::Review(_) => Ok(None),
                ExportIntent::Run(action) => {
                    let title = action.output_path.as_str().to_owned();
                    Ok(Some((title, ExportJob::capture(&mut gate, action)?)))
                }
            }
        });
        let message = match intent {
            Ok(Some((title, job))) => LiveMessage::Export(LiveExport::new(
                id,
                self.workspace.root().to_owned(),
                title,
                self.export.clone(),
                job,
            )),
            Ok(None) => {
                let result = self.tools_call(params);
                LiveMessage::Response(Some(match result {
                    Ok(result) => crate::protocol::success(&id, result),
                    Err(error) => crate::protocol::failure(Some(&id), &error),
                }))
            }
            Err(error) => LiveMessage::Response(Some(complete_tool(id, Err(error)))),
        };
        self.tidy();
        message
    }

    pub(crate) fn prepare_live_export_accept(
        &mut self,
        id: RequestId,
        params: Option<Value>,
    ) -> crate::live::LiveMessage {
        use crate::live::{LiveExport, LiveMessage, complete_tool};
        use crate::tools::proposal_decide::{AcceptArgs, authorize_accept};
        let args: CallParams = match parse_params(params) {
            Ok(args) => args,
            Err(error) => {
                return LiveMessage::Response(Some(crate::protocol::failure(Some(&id), &error)));
            }
        };
        let args = args.arguments.unwrap_or_else(|| json!({}));
        let root = self.workspace.root().to_owned();
        let environment = self.export.clone();
        let result = self.with_current_tool_context(|ctx| {
            tools::validate_payload(&args, ctx.max_payload_bytes)?;
            let args: AcceptArgs = tools::parse_args(args)?;
            let (proposal_id, _) = authorize_accept(ctx, &args)?;
            let proposal = ctx.proposals.get(proposal_id).ok_or_else(|| {
                ToolFailure::new(ErrorCode::NotFound, "proposal no longer exists")
            })?;
            let crate::ProposalAction::Export(action) = &proposal.action else {
                return Err(ToolFailure::new(
                    ErrorCode::ReviewUnavailable,
                    "proposal no longer contains an export",
                )
                .into());
            };
            let title = action.output_path.as_str().to_owned();
            let job = tools::doc_export::ExportJob::capture(&mut ctx.gate, action.clone())?;
            Ok(LiveExport::new(id.clone(), root, title, environment, job).reviewed(args))
        });
        self.tidy();
        match result {
            Ok(job) => LiveMessage::Export(job),
            Err(error) => LiveMessage::Response(Some(complete_tool(id, Err(error)))),
        }
    }

    pub(crate) fn with_current_tool_context<T>(
        &mut self,
        run: impl FnOnce(&mut ToolContext<'_>) -> T,
    ) -> T {
        let mut changes = Vec::new();
        let result = run(&mut ToolContext {
            gate: DocGate {
                workspace: &mut self.workspace,
                ledger: &mut self.ledger,
                cache: &mut self.cache,
                export: &*self.export,
            },
            mode: self.config.mode,
            client: &self.client,
            owner: ProposalOwner {
                session: self.live_session,
                principal: self.live_agent.principal().map(str::to_owned),
            },
            reviewer: self.live_agent.is_reviewer(),
            review_reads: &mut self.review_reads,
            proposals: &mut self.proposals,
            agent_changes: &mut changes,
            max_payload_bytes: self.config.max_payload_bytes,
            editor_context: &self.editor_context,
            pending_reveal: &mut self.pending_reveal,
            dry_run: false,
        });
        self.record_agent_changes(changes);
        result
    }

    pub(crate) fn prepare_live_rename(
        &mut self,
        id: RequestId,
        params: Option<Value>,
    ) -> crate::live::LiveMessage {
        use crate::live::{LiveMessage, LiveRename, complete_tool};
        let params: CallParams = match parse_params(params) {
            Ok(params) => params,
            Err(error) => {
                return LiveMessage::Response(Some(crate::protocol::failure(Some(&id), &error)));
            }
        };
        let arguments = params.arguments.unwrap_or_else(|| json!({}));
        let result = (|| {
            tools::validate_payload(&arguments, self.config.max_payload_bytes)?;
            let args: tools::doc_rename::Args = tools::parse_args(arguments)?;
            let mut gate = DocGate {
                workspace: &mut self.workspace,
                ledger: &mut self.ledger,
                cache: &mut self.cache,
                export: &*self.export,
            };
            let (opened, target) = tools::doc_rename::prepare_source(&mut gate, &args)?;
            gate.workspace.check_rename(&opened.path, &target)?;
            Ok(LiveRename::new(
                id.clone(),
                gate.workspace,
                opened,
                target,
                args.allow_incomplete,
            ))
        })();
        self.tidy();
        match result {
            Ok(work) => LiveMessage::Rename(work),
            Err(error) => LiveMessage::Response(Some(complete_tool(id, Err(error)))),
        }
    }

    pub(crate) fn prepare_live_safe_fixes(
        &self,
        id: RequestId,
        params: Option<Value>,
    ) -> crate::live::LiveMessage {
        use crate::live::{LiveFixBatch, LiveMessage, complete_tool};
        let params: CallParams = match parse_params(params) {
            Ok(params) => params,
            Err(error) => {
                return LiveMessage::Response(Some(crate::protocol::failure(Some(&id), &error)));
            }
        };
        let args = params.arguments.unwrap_or_else(|| json!({}));
        match tools::validate_payload(&args, self.config.max_payload_bytes)
            .and_then(|()| tools::workspace_apply_safe_fixes::parse_files(args))
        {
            Ok(files) => LiveMessage::Fixes(LiveFixBatch::new(id, files)),
            Err(error) => LiveMessage::Response(Some(complete_tool(id, Err(error)))),
        }
    }

    pub(crate) fn prepare_live_backlinks(
        &mut self,
        id: RequestId,
        params: Option<Value>,
    ) -> crate::live::LiveMessage {
        use crate::live::{LiveIndex, LiveMessage, complete_tool};
        let params: CallParams = match parse_params(params) {
            Ok(params) => params,
            Err(error) => {
                return LiveMessage::Response(Some(crate::protocol::failure(Some(&id), &error)));
            }
        };
        let args = params.arguments.unwrap_or_else(|| json!({}));
        let result = tools::validate_payload(&args, self.config.max_payload_bytes)
            .and_then(|()| tools::doc_backlinks::parse_path(args))
            .and_then(|path| Ok(self.open_for_index(&path)?));
        match result {
            Ok(opened) => {
                let snapshot = self.workspace.snapshot();
                self.tidy();
                LiveMessage::Index(LiveIndex {
                    id,
                    snapshot,
                    opened,
                    resource: None,
                })
            }
            Err(error) => LiveMessage::Response(Some(complete_tool(id, Err(error)))),
        }
    }

    pub(crate) fn prepare_live_backlinks_resource(
        &mut self,
        id: RequestId,
        uri: String,
    ) -> crate::live::LiveMessage {
        use crate::live::{LiveIndex, LiveMessage};
        let result = crate::resources::doc_metadata::backlinks_path(&self.workspace, &uri)
            .ok_or(ResourceError::NotFound)
            .and_then(|path| self.open_for_index(&path).map_err(ResourceError::from));
        match result {
            Ok(opened) => {
                let snapshot = self.workspace.snapshot();
                self.tidy();
                LiveMessage::Index(LiveIndex {
                    id,
                    snapshot,
                    opened,
                    resource: Some(uri),
                })
            }
            Err(error) => LiveMessage::Response(Some(crate::protocol::failure(
                Some(&id),
                &resource_error(error, &uri),
            ))),
        }
    }

    fn open_for_index(&mut self, path: &str) -> Result<crate::gate::Opened, ToolFailure> {
        DocGate {
            workspace: &mut self.workspace,
            ledger: &mut self.ledger,
            cache: &mut self.cache,
            export: &*self.export,
        }
        .open(path)
    }

    pub(crate) fn tools_call(&mut self, params: Option<Value>) -> Result<Value, RpcError> {
        let params: CallParams = parse_params(params)?;
        let tool = self
            .tools
            .iter()
            .find(|tool| tool.name() == params.name && (self.live || !tool.live_only()))
            .ok_or_else(|| {
                RpcError::new(INVALID_PARAMS, format!("unknown tool: {}", params.name))
            })?;
        if let Some(code) = self.tool_denial(&**tool) {
            let message = match code {
                ErrorCode::ReviewerRequired => "this tool requires a registered Live Reviewer",
                ErrorCode::AgentReviewDisabled => "Live Reviewer decisions are disabled by policy",
                _ => {
                    "the Reviewer role can read documents but cannot change the workspace or editor"
                }
            };
            let failure = ToolFailure::new(code, message);
            return tools::call_result(Err(failure.into()))
                .map_err(|message| RpcError::new(INVALID_PARAMS, message));
        }
        let mut agent_changes = Vec::new();
        let mut context = ToolContext {
            gate: DocGate {
                workspace: &mut self.workspace,
                ledger: &mut self.ledger,
                cache: &mut self.cache,
                export: &*self.export,
            },
            mode: self.config.mode,
            client: &self.client,
            owner: ProposalOwner {
                session: self.live_session,
                principal: self.live_agent.principal().map(str::to_owned),
            },
            reviewer: self.live_agent.is_reviewer(),
            review_reads: &mut self.review_reads,
            proposals: &mut self.proposals,
            agent_changes: &mut agent_changes,
            max_payload_bytes: self.config.max_payload_bytes,
            editor_context: &self.editor_context,
            pending_reveal: &mut self.pending_reveal,
            dry_run: false,
        };
        let arguments = params.arguments.unwrap_or_else(|| json!({}));
        let result = tools::call_result(tools::run(&**tool, &mut context, arguments));
        self.record_agent_changes(agent_changes);
        result.map_err(|message| {
            RpcError::new(INVALID_PARAMS, format!("invalid arguments: {message}"))
        })
    }

    /// Executes a registered control-plane command directly (protocol-free, without
    /// JSON-RPC/MCP framing or `initialize` handshake) for the `pica` CLI and Live
    /// desktop control plane.
    ///
    /// Preserves all Pica invariants: single canonical `WorkspaceSession` / `Rope`,
    /// `DocGate` optimistic revision validation, `WriteMode` policy enforcement,
    /// `ProposalStore` review ledger, `AgentChange` recording, and `RevealRequest`.
    ///
    /// # Errors
    ///
    /// Returns a structured [`ToolFailure`] when the command name is unknown,
    /// arguments fail schema/type deserialization, or a domain/revision/policy gate
    /// rejects the operation.
    pub fn execute_command(
        &mut self,
        client: &str,
        name: &str,
        arguments: Value,
        mode_override: Option<crate::server::WriteMode>,
    ) -> Result<Value, ToolFailure> {
        let tool = self
            .tools
            .iter()
            .find(|tool| tool.name() == name && (self.live || !tool.live_only()))
            .ok_or_else(|| {
                ToolFailure::new(
                    ErrorCode::InvalidArgument,
                    format!("unknown or unavailable command: {name}"),
                )
            })?;
        let effective_mode = mode_override.unwrap_or(self.config.mode);
        let effective_client = if client.trim().is_empty() {
            "pica-cli"
        } else {
            client.trim()
        };
        let mut agent_changes = Vec::new();
        let mut context = ToolContext {
            gate: DocGate {
                workspace: &mut self.workspace,
                ledger: &mut self.ledger,
                cache: &mut self.cache,
                export: &*self.export,
            },
            mode: effective_mode,
            client: effective_client,
            owner: ProposalOwner {
                session: None,
                principal: Some(effective_client.to_owned()),
            },
            reviewer: false,
            review_reads: &mut self.review_reads,
            proposals: &mut self.proposals,
            agent_changes: &mut agent_changes,
            max_payload_bytes: self.config.max_payload_bytes,
            editor_context: &self.editor_context,
            pending_reveal: &mut self.pending_reveal,
            dry_run: false,
        };
        let res = tools::run(&**tool, &mut context, arguments);
        self.record_agent_changes(agent_changes);
        self.tidy();
        match res {
            Ok(value) => Ok(value),
            Err(crate::error::ToolError::Failed(failure)) => Err(failure),
            Err(crate::error::ToolError::InvalidParams(message)) => {
                Err(ToolFailure::new(ErrorCode::InvalidArgument, message))
            }
        }
    }

    /// Returns the list of registered command names available in this server's mode.
    #[must_use]
    pub fn available_commands(&self) -> Vec<&'static str> {
        self.tools
            .iter()
            .filter(|tool| self.live || !tool.live_only())
            .map(|tool| tool.name())
            .collect()
    }

    pub(crate) fn resources_list(&self) -> Value {
        if self.live_agent == LiveAgent::Revoked {
            return json!({ "resources": [] });
        }
        let resources: Vec<Value> = self
            .resources
            .iter()
            .filter(|resource| !resource.is_template() && (self.live || !resource.live_only()))
            .map(|resource| resource.descriptor())
            .collect();
        json!({ "resources": resources })
    }

    pub(crate) fn resource_templates_list(&self) -> Value {
        if self.live_agent == LiveAgent::Revoked {
            return json!({ "resourceTemplates": [] });
        }
        let templates: Vec<Value> = self
            .resources
            .iter()
            .filter(|resource| resource.is_template() && (self.live || !resource.live_only()))
            .map(|resource| resource.descriptor())
            .collect();
        json!({ "resourceTemplates": templates })
    }

    pub(crate) fn resources_read(&mut self, params: Option<Value>) -> Result<Value, RpcError> {
        let ReadParams { uri } = parse_params(params)?;
        let not_found =
            || RpcError::new(SERVER_ERROR, "resource not found").with_data(json!({ "uri": uri }));
        if self.live_agent == LiveAgent::Revoked {
            return Err(not_found());
        }
        let resource = self
            .resources
            .iter()
            .find(|resource| {
                (self.live || !resource.live_only()) && resource.matches(&self.workspace, &uri)
            })
            .ok_or_else(not_found)?;
        let mut context = ResourceContext {
            gate: DocGate {
                workspace: &mut self.workspace,
                ledger: &mut self.ledger,
                cache: &mut self.cache,
                export: &*self.export,
            },
            mode: self.config.mode,
            editor_context: &self.editor_context,
        };
        match resource.read(&mut context, &uri) {
            Ok(text) => Ok(json!({
                "contents": [{ "uri": uri, "mimeType": resource.mime_type(), "text": text }],
            })),
            Err(error) => Err(resource_error(error, &uri)),
        }
    }
}

fn resource_error(error: ResourceError, uri: &str) -> RpcError {
    match error {
        ResourceError::NotFound => {
            RpcError::new(SERVER_ERROR, "resource not found").with_data(json!({ "uri": uri }))
        }
        ResourceError::InvalidParams(message) => RpcError::new(INVALID_PARAMS, message),
        ResourceError::DiskConflict(message) => RpcError::new(SERVER_ERROR, message)
            .with_data(json!({ "uri": uri, "code": ErrorCode::DiskConflict.as_str() })),
    }
}
