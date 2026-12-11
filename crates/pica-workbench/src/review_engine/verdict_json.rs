//! Deterministic RFC 8259 JSON serialization for [`super::verdicts::VerdictStore`].

use std::collections::BTreeMap;

use crate::plugin_json::{JsonValue, PayloadBudget, parse_json_with_budget, to_json_pretty};

use super::verdicts::{
    ReviewVerdict, VERDICT_STORE_SCHEMA_VERSION, VerdictPin, VerdictRecord, VerdictStoreError,
};

/// Maximum persisted verdict store payload size (1 MiB).
const VERDICT_STORE_MAX_BYTES: usize = 1024 * 1024;
/// Maximum integer represented losslessly in IEEE-754 `f64` (`2^53 - 1`).
const MAX_JSON_SAFE_INT: u64 = (1_u64 << 53) - 1;

pub(crate) fn encode_verdicts(records: &BTreeMap<String, VerdictRecord>) -> String {
    let mut entries = BTreeMap::new();
    for (key, record) in records {
        entries.insert(key.clone(), record_to_json(record));
    }
    let mut root = BTreeMap::new();
    root.insert(
        "schema_version".to_owned(),
        JsonValue::Number(f64::from(VERDICT_STORE_SCHEMA_VERSION)),
    );
    root.insert("verdicts".to_owned(), JsonValue::Object(entries));
    to_json_pretty(&JsonValue::Object(root))
}

pub(crate) fn decode_verdicts(
    raw: &str,
) -> Result<BTreeMap<String, VerdictRecord>, VerdictStoreError> {
    let budget = PayloadBudget {
        max_depth: 12,
        max_nodes: 32_768,
        max_bytes: VERDICT_STORE_MAX_BYTES,
    };
    let (root, _) = parse_json_with_budget(raw, budget)
        .map_err(|err| VerdictStoreError::InvalidJson(err.to_string()))?;
    let Some(root_obj) = root.as_object() else {
        return Err(VerdictStoreError::InvalidJson(
            "root value must be a JSON object".to_owned(),
        ));
    };
    let schema_version = root_obj
        .get("schema_version")
        .and_then(json_to_u64)
        .unwrap_or(0);
    if schema_version != u64::from(VERDICT_STORE_SCHEMA_VERSION) {
        return Err(VerdictStoreError::UnsupportedSchema(schema_version));
    }
    let mut records = BTreeMap::new();
    if let Some(verdicts_val) = root_obj.get("verdicts") {
        let Some(verdicts_obj) = verdicts_val.as_object() else {
            return Err(VerdictStoreError::InvalidJson(
                "'verdicts' field must be a JSON object".to_owned(),
            ));
        };
        for (path_key, entry_val) in verdicts_obj {
            let record = record_from_json(path_key, entry_val)?;
            records.insert(record.pin.doc_path.clone(), record);
        }
    }
    Ok(records)
}

fn u64_to_json(val: u64) -> JsonValue {
    if val <= MAX_JSON_SAFE_INT {
        JsonValue::Number(val as f64)
    } else {
        JsonValue::String(val.to_string())
    }
}

fn json_to_u64(val: &JsonValue) -> Option<u64> {
    val.as_u64()
        .or_else(|| val.as_str().and_then(|s| s.parse::<u64>().ok()))
}

fn record_to_json(record: &VerdictRecord) -> JsonValue {
    let mut obj = BTreeMap::new();
    obj.insert(
        "doc_path".to_owned(),
        JsonValue::String(record.pin.doc_path.clone()),
    );
    obj.insert(
        "content_fingerprint".to_owned(),
        JsonValue::String(record.pin.content_fingerprint.clone()),
    );
    obj.insert(
        "revision".to_owned(),
        record.pin.revision.map_or(JsonValue::Null, u64_to_json),
    );
    obj.insert(
        "hunk_fingerprint".to_owned(),
        record
            .pin
            .hunk_fingerprint
            .as_ref()
            .map_or(JsonValue::Null, |h| JsonValue::String(h.clone())),
    );
    obj.insert(
        "verdict".to_owned(),
        JsonValue::String(record.verdict.as_str().to_owned()),
    );
    obj.insert(
        "recorded_at_ms".to_owned(),
        u64_to_json(record.recorded_at_ms),
    );
    if let Some(actor) = &record.actor {
        obj.insert("actor".to_owned(), JsonValue::String(actor.clone()));
    }
    if let Some(note) = &record.note {
        obj.insert("note".to_owned(), JsonValue::String(note.clone()));
    }
    JsonValue::Object(obj)
}

fn record_from_json(path_key: &str, value: &JsonValue) -> Result<VerdictRecord, VerdictStoreError> {
    let Some(obj) = value.as_object() else {
        return Err(VerdictStoreError::InvalidJson(format!(
            "verdict entry for '{path_key}' must be a JSON object"
        )));
    };
    let doc_path = obj
        .get("doc_path")
        .and_then(JsonValue::as_str)
        .unwrap_or(path_key);
    let content_fingerprint = obj
        .get("content_fingerprint")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| {
            VerdictStoreError::InvalidJson(format!(
                "missing 'content_fingerprint' for '{path_key}'"
            ))
        })?
        .to_owned();
    let verdict_raw = obj
        .get("verdict")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| {
            VerdictStoreError::InvalidJson(format!("missing 'verdict' for '{path_key}'"))
        })?;
    let verdict = ReviewVerdict::parse(verdict_raw).ok_or_else(|| {
        VerdictStoreError::InvalidJson(format!("unknown verdict '{verdict_raw}' for '{path_key}'"))
    })?;
    let revision = match obj.get("revision") {
        None | Some(JsonValue::Null) => None,
        Some(other) => Some(json_to_u64(other).ok_or_else(|| {
            VerdictStoreError::InvalidJson(format!("invalid 'revision' for '{path_key}'"))
        })?),
    };
    let hunk_fingerprint = match obj.get("hunk_fingerprint") {
        None | Some(JsonValue::Null) => None,
        Some(other) => Some(
            other
                .as_str()
                .ok_or_else(|| {
                    VerdictStoreError::InvalidJson(format!(
                        "invalid 'hunk_fingerprint' for '{path_key}'"
                    ))
                })?
                .to_owned(),
        ),
    };
    let recorded_at_ms = match obj.get("recorded_at_ms") {
        None | Some(JsonValue::Null) => 0,
        Some(other) => json_to_u64(other).ok_or_else(|| {
            VerdictStoreError::InvalidJson(format!("invalid 'recorded_at_ms' for '{path_key}'"))
        })?,
    };
    let actor = obj
        .get("actor")
        .and_then(JsonValue::as_str)
        .map(str::to_owned);
    let note = obj
        .get("note")
        .and_then(JsonValue::as_str)
        .map(str::to_owned);

    Ok(VerdictRecord {
        pin: VerdictPin::new(doc_path, content_fingerprint, revision, hunk_fingerprint),
        verdict,
        recorded_at_ms,
        actor,
        note,
    })
}
