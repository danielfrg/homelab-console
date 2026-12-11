//! Error responses keep the Go app's shapes: plain text for unknown paths and methods, problem
//! JSON for the API's input, and the MCP SDK's text for `/mcp`.

use laravel::http::Method;
use laravel::prelude::*;
use serde_json::json;

use crate::http::handlers::api::{Invalid, invalid};
use crate::http::handlers::mcp::MAX_BODY;
use crate::http::text;

pub fn respond(response: Response, error: &laravel::Error, request: &Request) -> Response {
    let path = request.path();
    let status = response.status();
    let message = error.to_string();
    let reason = message.strip_prefix("Invalid JSON body: ");

    if path == "/mcp" {
        let answer = match (status, reason) {
            (StatusCode::BAD_REQUEST, Some(reason)) => text(
                status,
                &format!("malformed payload: unmarshaling jsonrpc message: {reason}"),
            ),
            (StatusCode::PAYLOAD_TOO_LARGE, _) => text(status, &format!("request body exceeds {MAX_BODY} bytes")),
            _ => return response,
        };
        return answer.with_header("cache-control", "no-store");
    }
    match (status, reason) {
        (StatusCode::BAD_REQUEST, Some(reason)) if path == "/api/restart" => {
            let body = request.content().map(|bytes| bytes.as_ref()).unwrap_or_default();
            invalid(
                status,
                &[Invalid {
                    message: reason.to_owned(),
                    location: "body".to_owned(),
                    value: json!(String::from_utf8_lossy(body)),
                }],
            )
        }
        // Restart only answers POST; to anything else the path does not exist.
        (StatusCode::METHOD_NOT_ALLOWED, _) if path == "/api/restart" => not_found(),
        (StatusCode::METHOD_NOT_ALLOWED, _) if path != "/" => text(status, "Method Not Allowed"),
        (StatusCode::NOT_FOUND, _) if *request.method() == Method::GET || *request.method() == Method::HEAD => {
            not_found()
        }
        (StatusCode::NOT_FOUND, _) => {
            text(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed").with_header("allow", "GET, HEAD")
        }
        _ => response,
    }
}

fn not_found() -> Response {
    text(StatusCode::NOT_FOUND, "404 page not found")
}
