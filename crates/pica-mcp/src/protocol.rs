//! JSON-RPC 2.0 envelopes as used by MCP over newline-delimited stdio.

use serde::Serialize;
use serde_json::{Map, Number, Value, json};

/// The input is not valid JSON.
pub(crate) const PARSE_ERROR: i32 = -32700;
/// The JSON is not a valid request object.
pub(crate) const INVALID_REQUEST: i32 = -32600;
/// The method does not exist.
pub(crate) const METHOD_NOT_FOUND: i32 = -32601;
/// The parameters are invalid.
pub(crate) const INVALID_PARAMS: i32 = -32602;
/// A request arrived before `initialize`, or a resource does not exist (MCP
/// uses the same code for both).
pub(crate) const SERVER_ERROR: i32 = -32002;

/// A request id: a number or a string.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub(crate) enum RequestId {
    /// A numeric id.
    Number(Number),
    /// A string id.
    Text(String),
}

/// The `error` member of a failed response.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RpcError {
    pub(crate) code: i32,
    pub(crate) message: String,
    pub(crate) data: Option<Value>,
}

impl RpcError {
    /// An error without `data`.
    pub(crate) fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Adds `data`.
    pub(crate) fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    fn to_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("code".to_owned(), json!(self.code));
        object.insert("message".to_owned(), json!(self.message));
        if let Some(data) = &self.data {
            object.insert("data".to_owned(), data.clone());
        }
        Value::Object(object)
    }
}

/// One classified incoming line.
#[derive(Debug)]
pub(crate) enum Incoming {
    /// A request that wants a response.
    Request {
        id: RequestId,
        method: String,
        params: Option<Value>,
    },
    /// A notification: handled silently.
    Notification,
    /// A response from the client to a request: this server sends none.
    Ignored,
    /// Not a valid JSON-RPC message; answered with `error`.
    Invalid {
        id: Option<RequestId>,
        error: RpcError,
    },
}

/// Classifies one message line.
pub(crate) fn parse(line: &str) -> Incoming {
    let value = match serde_json::from_str::<Value>(line) {
        Ok(value) => value,
        Err(error) => {
            return invalid(None, PARSE_ERROR, format!("parse error: {error}"));
        }
    };
    let Value::Object(mut object) = value else {
        return invalid(
            None,
            INVALID_REQUEST,
            "a message must be a single JSON object (batches are not supported)",
        );
    };
    let id = match object.remove("id") {
        None => None,
        Some(Value::Number(number)) => Some(RequestId::Number(number)),
        Some(Value::String(text)) => Some(RequestId::Text(text)),
        Some(_) => return invalid(None, INVALID_REQUEST, "id must be a number or a string"),
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return invalid(id, INVALID_REQUEST, "jsonrpc must be \"2.0\"");
    }
    let Some(Value::String(method)) = object.remove("method") else {
        if object.contains_key("result") || object.contains_key("error") {
            return Incoming::Ignored;
        }
        return invalid(id, INVALID_REQUEST, "method must be a string");
    };
    let params = object.remove("params");
    if params
        .as_ref()
        .is_some_and(|params| !params.is_object() && !params.is_array())
    {
        return invalid(id, INVALID_REQUEST, "params must be an object or an array");
    }
    match id {
        Some(id) => Incoming::Request { id, method, params },
        None => Incoming::Notification,
    }
}

fn invalid(id: Option<RequestId>, code: i32, message: impl Into<String>) -> Incoming {
    Incoming::Invalid {
        id,
        error: RpcError::new(code, message),
    }
}

/// A success response line.
pub(crate) fn success(id: &RequestId, result: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

/// An error response line; `id` is `null` when the request id is unknown.
pub(crate) fn failure(id: Option<&RequestId>, error: &RpcError) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": error.to_value() }).to_string()
}
