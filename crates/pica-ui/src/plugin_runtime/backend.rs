//! Background-thread [`PluginBackend`] implementation powered by pure-Rust
//! `rune-psychoscript` (`psychoscript::Runtime` + `Clock::ThreadCpu` + hard
//! heap/output/step/depth limits), preserving `PluginHost`'s zero-UI-thread
//! worker isolation and coexisting with the reserved `PluginBackendKind::Wasmi`
//! mount point.

use std::sync::{Arc, Mutex};

use pica_buffer::{BufferOffset, TextEdit};
use pica_workbench::plugin_contract::{
    MAX_HEAP_BYTES, MAX_OUTPUT_BYTES, PAYLOAD_MAX_DEPTH, SLICE_MS, THREAD_CPU_TIMEOUT_MS,
};
use pica_workbench::plugin_host::{
    PluginBackend, PluginBackendKind, PluginEditProposal, PluginRequest, PluginResponse,
    PluginUiNode, SandboxAbort, SandboxContext, SandboxPluginManifest,
    TransactionalExecutionOptions, UiTone, validate_default_payload_budget,
};
use rune_psychoscript::psychoscript::{Clock, CompiledModule, Limits, Runtime};
use rune_psychoscript::{Data, Session, Sources, Val};
use serde_json::{Value, json};

/// Pure-Rust `psychoscript` [`PluginBackend`] running on a `PluginHost`
/// background worker thread (`Send + Sync`, zero `unsafe`).
///
/// Starts strictly dormant (`is_warm() == false`, zero compiled bytecode until
/// [`Self::wake`] is called on first invocation) and releases its compiled
/// module on [`Self::reclaim`].
#[allow(dead_code)]
pub(crate) struct PsychoscriptPluginBackend {
    manifest: SandboxPluginManifest,
    entry_name: String,
    source_code: String,
    compiled: Mutex<Option<Arc<CompiledModule>>>,
}

#[allow(dead_code)]
impl PsychoscriptPluginBackend {
    /// Registers a dormant PsychoScript background backend without compiling or
    /// booting any VM.
    #[must_use]
    pub(crate) fn new(
        manifest: SandboxPluginManifest,
        entry_name: impl Into<String>,
        source_code: impl Into<String>,
    ) -> Self {
        Self {
            manifest,
            entry_name: entry_name.into(),
            source_code: source_code.into(),
            compiled: Mutex::new(None),
        }
    }

    fn effective_limits(&self) -> Limits {
        let heap_cap = self
            .manifest
            .limits
            .memory_limit_bytes
            .clamp(64 * 1024, MAX_HEAP_BYTES) as u64;
        let timeout_ms = self
            .manifest
            .limits
            .timeout_ms
            .clamp(10, THREAD_CPU_TIMEOUT_MS);
        let slice_ms = SLICE_MS.min(timeout_ms).max(10);
        Limits {
            clock: Clock::ThreadCpu,
            slice_ms: Some(slice_ms),
            timeout_ms: Some(timeout_ms),
            max_heap_bytes: Some(heap_cap),
            max_output_bytes: Some(MAX_OUTPUT_BYTES),
            max_steps: Some(self.manifest.limits.max_fuel),
            max_value_depth: Some(PAYLOAD_MAX_DEPTH),
            ..Default::default()
        }
    }

    fn compile_cached(&self) -> Result<Arc<CompiledModule>, SandboxAbort> {
        {
            let guard = self.compiled.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(module) = guard.as_ref() {
                return Ok(Arc::clone(module));
            }
        }
        let wrapped = format!(
            "return (function(module, exports) {{\n{}\nreturn module.exports;\n}});",
            self.source_code
        );
        let rt = Runtime::make().limits(self.effective_limits());
        let compiled = rt
            .compile_module(&wrapped, &self.entry_name)
            .map_err(|diag| SandboxAbort::RuntimeError(diag.message_lossy()))?;
        let arc = Arc::new(compiled);
        let mut guard = self.compiled.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(Arc::clone(&arc));
        Ok(arc)
    }
}

impl PluginBackend for PsychoscriptPluginBackend {
    fn kind(&self) -> PluginBackendKind {
        PluginBackendKind::Psychoscript
    }

    fn manifest(&self) -> SandboxPluginManifest {
        self.manifest.clone()
    }

    fn is_warm(&self) -> bool {
        self.compiled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    fn wake(&self) -> Result<(), SandboxAbort> {
        let _ = self.compile_cached()?;
        Ok(())
    }

    fn reclaim(&self) {
        let mut guard = self.compiled.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }

    fn invoke_backend(
        &self,
        request: &PluginRequest,
        options: &TransactionalExecutionOptions,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort> {
        ctx.consume_fuel(1)?;
        let module = self.compile_cached()?;
        let limits = self.effective_limits();
        let mut session = Session::start(limits).map_err(|diag| {
            map_psychoscript_diag(&diag, self.manifest.limits.memory_limit_bytes)
        })?;

        let req_json = encode_request_json(request, options);
        let raw_result = session
            .with_ctx(|hctx| -> Result<Value, SandboxAbort> {
                let guide_json = pica_workbench::plugin_contract::render_guide_json();
                let guide_fn = hctx.new_local_fn("__guide", move |c, _| Ok(c.new_str(&guide_json)));
                hctx.set_global("__guide", guide_fn);

                let factory = hctx
                    .eval_compiled(&module)
                    .map_err(|e| SandboxAbort::RuntimeError(hctx.format_val(e)))?;
                let mod_obj = hctx.new_object(1);
                let exp_obj = hctx.new_object(4);
                hctx.obj_set_str(mod_obj, "exports", exp_obj);
                let exports = hctx
                    .call_fn_val(factory, Val::UNDEFINED, &[mod_obj, exp_obj])
                    .map_err(|e| SandboxAbort::RuntimeError(hctx.format_val(e)))?;
                let handle_fn = hctx
                    .obj_get_str(exports, "handle")
                    .filter(|&v| hctx.is_fn(v))
                    .ok_or_else(|| {
                        SandboxAbort::RuntimeError(
                            "PsychoScript backend entry must export handle(request)".to_owned(),
                        )
                    })?;
                let arg_val = Data::from_json(&req_json).to_val(hctx);
                let out_val = hctx
                    .call_fn_val(handle_fn, exports, &[arg_val])
                    .map_err(|e| SandboxAbort::RuntimeError(hctx.format_val(e)))?;
                let out_data = Data::from_val(hctx, out_val);
                Ok(out_data.to_json())
            })
            .map_err(|diag| {
                map_psychoscript_diag(&diag, self.manifest.limits.memory_limit_bytes)
            })??;

        let serialized = raw_result.to_string();
        if serialized.len() > MAX_OUTPUT_BYTES {
            return Err(SandboxAbort::RuntimeError(format!(
                "plugin output exceeded MAX_OUTPUT_BYTES ({} > {MAX_OUTPUT_BYTES})",
                serialized.len()
            )));
        }
        validate_default_payload_budget(&serialized)
            .map_err(|err| SandboxAbort::RuntimeError(err.to_string()))?;

        let memory_bytes = session.measure_memory();
        ctx.track_allocation(memory_bytes)?;
        decode_response_json(&self.manifest.id, request, &raw_result, memory_bytes)
    }
}

/// Validates and loads `Sources` from a plugin directory, attaching optional
/// `.psbc` bytecode if present on disk.
pub(crate) fn load_plugin_sources(
    root_dir: &std::path::Path,
    entry_rel: &str,
    bytecode_path: Option<&std::path::Path>,
) -> Result<Sources, String> {
    let mut sources = Sources::from_dir(root_dir)
        .map_err(|err| {
            format!(
                "failed reading plugin sources {}: {err}",
                root_dir.display()
            )
        })?
        .entry(entry_rel);
    if let Some(psbc) = bytecode_path
        && let Ok(bytes) = std::fs::read(psbc)
    {
        sources.insert_psbc(entry_rel, bytes);
    }
    Ok(sources)
}

#[cfg_attr(not(test), allow(dead_code))]
fn map_psychoscript_diag(
    diag: &rune_psychoscript::psychoscript::Diagnostic,
    mem_limit: usize,
) -> SandboxAbort {
    let msg = diag.message_lossy();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("timeout") || lower.contains("time slice") || lower.contains("step") {
        SandboxAbort::Cancelled
    } else if lower.contains("heap") || lower.contains("memory") {
        SandboxAbort::MemoryLimitExceeded {
            used: mem_limit.saturating_add(1),
            limit: mem_limit,
        }
    } else {
        SandboxAbort::RuntimeError(msg)
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn encode_request_json(request: &PluginRequest, options: &TransactionalExecutionOptions) -> Value {
    match request {
        PluginRequest::RenderFencedBlock { language, body } => json!({
            "kind": "render_fenced_block",
            "language": language,
            "body": body,
            "dry_run": options.dry_run,
        }),
        PluginRequest::RenderPanel { snapshot } => json!({
            "kind": "render_panel",
            "path": snapshot.path,
            "revision": snapshot.revision.get(),
            "text": snapshot.text.as_ref(),
            "dry_run": options.dry_run,
        }),
        PluginRequest::Action { action, snapshot } => json!({
            "kind": "action",
            "action": action,
            "path": snapshot.path,
            "revision": snapshot.revision.get(),
            "text": snapshot.text.as_ref(),
            "dry_run": options.dry_run,
        }),
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn decode_response_json(
    plugin_id: &str,
    request: &PluginRequest,
    value: &Value,
    memory_bytes: usize,
) -> Result<PluginResponse, SandboxAbort> {
    let ui = value.get("ui").and_then(parse_ui_node);
    let mut proposals = Vec::new();
    if let Some(arr) = value.get("proposals").and_then(Value::as_array) {
        let base_rev = match request {
            PluginRequest::RenderPanel { snapshot } | PluginRequest::Action { snapshot, .. } => {
                snapshot.revision
            }
            PluginRequest::RenderFencedBlock { .. } => pica_buffer::Revision::new(0),
        };
        for item in arr {
            let summary = item
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("Plugin edit")
                .to_owned();
            let mut edits = Vec::new();
            if let Some(raw_edits) = item.get("edits").and_then(Value::as_array) {
                for e in raw_edits {
                    let start = e.get("start").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let end = e.get("end").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let rep = e
                        .get("replacement")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    edits.push(TextEdit::replace(
                        BufferOffset::new(start)..BufferOffset::new(end),
                        rep,
                    ));
                }
            }
            proposals.push(PluginEditProposal {
                plugin_id: plugin_id.to_owned(),
                base_revision: base_rev,
                summary,
                edits,
            });
        }
    }
    Ok(PluginResponse {
        ui,
        proposals,
        memory_bytes,
    })
}

#[cfg_attr(not(test), allow(dead_code))]
fn parse_ui_node(value: &Value) -> Option<PluginUiNode> {
    let kind = value.get("type").and_then(Value::as_str)?;
    let tone = match value.get("tone").and_then(Value::as_str) {
        Some("muted") => UiTone::Muted,
        Some("accent") => UiTone::Accent,
        Some("success") => UiTone::Success,
        Some("warning") => UiTone::Warning,
        Some("danger") => UiTone::Danger,
        _ => UiTone::Default,
    };
    match kind {
        "card" => Some(PluginUiNode::Card {
            title: value.get("title").and_then(Value::as_str)?.to_owned(),
            subtitle: value
                .get("subtitle")
                .and_then(Value::as_str)
                .map(str::to_owned),
            badge: value
                .get("badge")
                .and_then(Value::as_str)
                .map(str::to_owned),
            tone,
            children: value
                .get("children")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(parse_ui_node).collect())
                .unwrap_or_default(),
        }),
        "text" => Some(PluginUiNode::Text {
            content: value.get("content").and_then(Value::as_str)?.to_owned(),
            tone,
            bold: value.get("bold").and_then(Value::as_bool).unwrap_or(false),
        }),
        "badge" => Some(PluginUiNode::Badge {
            label: value.get("label").and_then(Value::as_str)?.to_owned(),
            tone,
        }),
        "key_value" => Some(PluginUiNode::KeyValue {
            key: value.get("key").and_then(Value::as_str)?.to_owned(),
            value: value.get("value").and_then(Value::as_str)?.to_owned(),
            tone,
        }),
        _ => None,
    }
}
