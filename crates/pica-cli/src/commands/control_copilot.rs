//! CLI payload builders for Agent Visual Co-Pilot subcommands (`pica ui targets|spotlight|act`).

use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::cli::UiAction;

/// Builds `(ipc_command, payload, workspace_hint)` for Co-Pilot `UiAction` variants.
#[must_use]
pub(crate) fn build_copilot_ui_request(
    action: &UiAction,
    ws: PathBuf,
) -> Option<(&'static str, Value, Option<PathBuf>)> {
    match action {
        UiAction::Targets { region } => {
            let mut obj = Map::new();
            if let Some(r) = region {
                obj.insert("region".to_owned(), Value::String(r.clone()));
            }
            Some(("ui_targets", Value::Object(obj), None))
        }
        UiAction::Spotlight {
            target,
            message,
            mode,
            duration_ms,
            clear,
        } => {
            let mut obj = Map::new();
            if let Some(t) = target {
                obj.insert("target".to_owned(), Value::String(t.clone()));
            }
            if let Some(msg) = message {
                obj.insert("message".to_owned(), Value::String(msg.clone()));
            }
            obj.insert("mode".to_owned(), Value::String(mode.as_str().to_owned()));
            if let Some(ms) = duration_ms {
                obj.insert("duration_ms".to_owned(), json!(ms));
            }
            if *clear {
                obj.insert("clear".to_owned(), Value::Bool(true));
            }
            Some(("ui_spotlight", Value::Object(obj), Some(ws)))
        }
        UiAction::Act {
            target,
            visual,
            mode,
            message,
        } => {
            let mut obj = Map::new();
            obj.insert("target".to_owned(), Value::String(target.clone()));
            if *visual {
                obj.insert("visual".to_owned(), Value::Bool(true));
            }
            obj.insert("mode".to_owned(), Value::String(mode.as_str().to_owned()));
            if let Some(msg) = message {
                obj.insert("message".to_owned(), Value::String(msg.clone()));
            }
            Some(("ui_act", Value::Object(obj), Some(ws)))
        }
        _ => None,
    }
}
