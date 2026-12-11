//! The MCP endpoint: JSON-RPC messages over HTTP POST, one answer per request, no sessions. It
//! answers the way the Go app's MCP SDK did, so agents see the same protocol, tools and errors.

mod go;
mod schema;
pub mod tools;

use serde_json::{Value, json};

use crate::cluster::Console;

/// Newest first; a client that asks for one of these gets it, and any other gets the newest.
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INVALID_PARAMS: i64 = -32602;

/// What one POST is answered with.
pub enum Answer {
    /// A JSON-RPC answer, or a list of them for a batch.
    Json(Value),
    /// Only notifications: nothing to answer.
    Accepted,
    /// A message the endpoint does not handle, with Go's plain-text reason.
    BadRequest(String),
}

/// Answers a POST body: one JSON-RPC message, or a batch of them.
pub async fn handle(console: &Console, body: &[u8]) -> Answer {
    let message: Value = match serde_json::from_slice(body) {
        Ok(message) => message,
        Err(error) => return Answer::BadRequest(format!("malformed payload: unmarshaling jsonrpc message: {error}")),
    };
    let messages = match message {
        Value::Array(messages) => messages,
        message => {
            return match answer(console, message).await {
                Ok(Some(answer)) => Answer::Json(answer),
                Ok(None) => Answer::Accepted,
                Err(reason) => Answer::BadRequest(reason),
            };
        }
    };
    let mut answers = Vec::new();
    for message in messages {
        match answer(console, message).await {
            Ok(Some(answer)) => answers.push(answer),
            Ok(None) => {}
            Err(reason) => return Answer::BadRequest(reason),
        }
    }
    if answers.is_empty() {
        Answer::Accepted
    } else {
        Answer::Json(Value::Array(answers))
    }
}

/// The answer to one message, `None` for a notification, or why it cannot be handled.
async fn answer(console: &Console, message: Value) -> Result<Option<Value>, String> {
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let Some(id) = message.get("id").filter(|id| !id.is_null()).cloned() else {
        return Ok(None);
    };
    let params = message.get("params").cloned().unwrap_or(Value::Null);

    Ok(Some(match method.as_str() {
        "initialize" => result(id, initialize(&params)),
        "ping" | "logging/setLevel" => result(id, json!({})),
        "tools/list" if has_cursor(&params) => error(id, INVALID_PARAMS, "invalid params"),
        "tools/list" => result(id, list("tools", tools::definitions(console.restart_enabled()))),
        "resources/list" => result(id, list("resources", json!([]))),
        "prompts/list" => result(id, list("prompts", json!([]))),
        "tools/call" => call(console, id, &params).await,
        _ => return Err(format!("JSON RPC not handled: {method:?} unsupported")),
    }))
}

fn has_cursor(params: &Value) -> bool {
    params.get("cursor").is_some_and(|cursor| !cursor.is_null())
}

fn list(name: &str, items: Value) -> Value {
    json!({ name: items, "cacheScope": "public", "ttlMs": 0 })
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = PROTOCOL_VERSIONS
        .into_iter()
        .find(|version| Some(*version) == asked)
        .unwrap_or(PROTOCOL_VERSIONS[0]);

    json!({
        "protocolVersion": version,
        "capabilities": { "logging": {}, "tools": { "listChanged": true } },
        "serverInfo": { "name": "homelab-console", "version": "0.2.0" },
    })
}

async fn call(console: &Console, id: Value, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(arguments) => arguments.clone(),
    };
    let Some(schema) = tools::input_schema(name, console.restart_enabled()) else {
        return error(id, INVALID_PARAMS, &format!("unknown tool {name:?}"));
    };
    if let Err(problem) = schema::validate(&schema, &arguments) {
        return result(id, failed(&format!("validating \"arguments\": {problem}")));
    }

    match tools::call(console, name, &arguments).await {
        Ok(output) => result(
            id,
            json!({
                "content": [{ "type": "text", "text": go::json(&output) }],
                "structuredContent": output,
            }),
        ),
        Err(message) => result(id, failed(&message)),
    }
}

/// A tool error the agent reads and can act on.
fn failed(message: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

fn result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}
