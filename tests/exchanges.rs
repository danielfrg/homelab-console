//! Every request the Go app was recorded answering, sent to this app over the same cluster
//! state: the JSON API, the probes, the host and origin rules, and MCP. Go: `internal/httpapi`
//! and `internal/mcp`.

mod common;

use std::sync::Arc;

use common::{FakeCluster, catalog, console, first_difference, fixture, normal, raw};
use laravel::http::Method;
use laravel::testing::prelude::*;
use serde_json::Value;

/// Routes the Go app generated documentation at; this app has none.
const GONE: [&str; 2] = ["/api/docs", "/api/openapi.json"];

fn method(name: &str) -> Method {
    Method::from_bytes(name.as_bytes()).unwrap()
}

/// What two answers may differ in: when the answer was made, and how a body that is not JSON is
/// described (the parser's wording, and the echo of the body).
fn masked(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let value = match key.as_str() {
                        "updatedAt" => Value::Null,
                        "message" | "value" if map.get("location") == Some(&Value::String("body".to_owned())) => {
                            Value::Null
                        }
                        _ => masked(value),
                    };
                    (key.clone(), value)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(masked).collect()),
        other => other.clone(),
    }
}

/// An MCP tool result's text is JSON too: compared as JSON, not as text.
fn with_parsed_text(mut body: Value) -> Value {
    for answer in match &mut body {
        Value::Array(answers) => answers.iter_mut().collect::<Vec<_>>(),
        answer => vec![answer],
    } {
        if let Some(text) = answer.pointer_mut("/result/content/0/text")
            && let Some(parsed) = text.as_str().and_then(|text| serde_json::from_str::<Value>(text).ok())
            && parsed.is_object()
        {
            *text = parsed;
        }
    }
    body
}

async fn replay(app: &Application, file: &str) {
    let exchanges = fixture(file);
    for (index, exchange) in exchanges.as_array().unwrap().iter().enumerate() {
        let text = |name: &str| exchange[name].as_str().unwrap();
        let (verb, path) = (text("method"), text("path"));
        if GONE.contains(&path) {
            continue;
        }
        let what = format!("{file} #{index} {verb} {path} [{}] host {}", text("name"), text("host"));

        let mut request = app.request(method(verb), path).header("host", text("host"));
        for (name, value) in exchange["headers"].as_object().unwrap() {
            request = request.header(name, value.as_str().unwrap());
        }
        if !text("body").is_empty() {
            request = request.body(text("body").to_owned());
        }
        let response = request.await;

        assert_eq!(
            u64::from(response.status().as_u16()),
            exchange["status"].as_u64().unwrap(),
            "{what}: {}",
            response.text()
        );
        for (name, expected) in exchange["response_headers"].as_object().unwrap() {
            assert_eq!(response.header(name), expected.as_str(), "{what}: header {name}");
        }
        let expected = text("response_body");
        let actual = response.text();
        if verb == "HEAD" {
            continue;
        }
        match serde_json::from_str::<Value>(expected) {
            Ok(expected) => {
                let actual: Value =
                    serde_json::from_str(&actual).unwrap_or_else(|error| panic!("{what}: {error}: {actual}"));
                let difference = first_difference(
                    &normal(&masked(&with_parsed_text(actual))),
                    &normal(&masked(&with_parsed_text(expected))),
                    "",
                );
                assert_eq!(difference, None, "{what}");
            }
            // A JSON syntax error is worded by the parser.
            Err(_) if expected.starts_with("malformed payload: unmarshaling jsonrpc message: ") => {
                assert!(
                    actual.starts_with("malformed payload: unmarshaling jsonrpc message: "),
                    "{what}: {actual}"
                );
            }
            Err(_) => assert_eq!(actual, expected, "{what}"),
        }
    }
}

#[laravel::test]
async fn the_api_and_mcp_answer_as_the_go_app_did(app: Application) {
    let cluster = FakeCluster::with(raw());
    app.swap(catalog());
    app.swap(console(&cluster, true));

    replay(&app, "exchanges.json").await;

    // What the restarts did to the cluster: the annotation, and an event that says who and why.
    assert_eq!(
        *cluster.restarts.lock().unwrap(),
        [
            "Deployment default/frigate 2026-10-28T12:00:00Z",
            "Deployment default/frigate 2026-10-28T12:00:00Z",
            "Deployment default/home-assistant 2026-10-28T12:00:00Z",
            "Deployment default/frigate 2026-10-28T12:00:00Z",
            "Deployment default/sonarr 2026-10-28T12:00:00Z",
        ]
    );
    assert_eq!(
        *cluster.events.lock().unwrap(),
        [
            "default/frigate: Restarted by homelab-console via ui: frozen",
            "default/frigate: Restarted by homelab-console via ui",
            "default/home-assistant: Restarted by homelab-console via ui",
            "default/frigate: Restarted by homelab-console via ui",
            "default/sonarr: Restarted by homelab-console via mcp: stuck",
        ]
    );
}

#[laravel::test(app = restart_off)]
async fn with_restart_off_nothing_restarts(app: Application) {
    let cluster = FakeCluster::with(raw());
    app.swap(catalog());
    app.swap(console(&cluster, false));

    replay(&app, "exchanges-restart-off.json").await;

    assert!(cluster.restarts.lock().unwrap().is_empty());
}

fn restart_off() -> Application {
    app::testing::configure()
        .with_env("HOMELAB_CONSOLE_RESTART_ENABLED", "false")
        .create()
}

#[laravel::test(app = localhost_only)]
async fn a_cluster_that_does_not_answer_is_reported_as_unavailable(app: Application) {
    let cluster = FakeCluster::with(raw());
    *cluster.down.lock().unwrap() = true;
    app.swap(app::links::Catalog::new(Arc::new(NoLinks)));
    app.swap(console(&cluster, true));

    replay(&app, "exchanges-unavailable.json").await;
}

/// The recording was made with no hosts allowed besides localhost.
fn localhost_only() -> Application {
    app::testing::configure()
        .with_env("HOMELAB_CONSOLE_MCP_ALLOWED_HOSTS", "")
        .create()
}

struct NoLinks;

impl app::links::Source for NoLinks {
    fn list(&self) -> app::links::Loading<'_> {
        Box::pin(async { Err("routes are unavailable".to_owned()) })
    }
}
