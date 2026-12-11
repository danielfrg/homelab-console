//! What an agent can do: ask whether everything is OK, list and inspect apps and pods, read
//! logs, and restart a workload when restarts are enabled. The tools read the same snapshot as
//! the HTTP API; only logs and restart go to the cluster.

use std::sync::LazyLock;

use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};

use crate::cluster::{
    AppSummary, Console, Error, LogsRequest, Lookup, Pod, RestartRequest, app_detail, app_haystack, filter_pods,
};

/// The tools as the Go app described them: names, descriptions, annotations and schemas.
static DEFINITIONS: LazyLock<Vec<Value>> =
    LazyLock::new(|| serde_json::from_str(include_str!("tools.json")).expect("the tool definitions are JSON"));

const UNAVAILABLE: &str = "Cluster data unavailable; try again";

/// The tools on offer; `restart` only when restarts are enabled.
pub fn definitions(restart_enabled: bool) -> Value {
    DEFINITIONS
        .iter()
        .filter(|tool| restart_enabled || tool["name"] != "restart")
        .cloned()
        .collect()
}

pub fn input_schema(name: &str, restart_enabled: bool) -> Option<Value> {
    DEFINITIONS
        .iter()
        .find(|tool| tool["name"] == name && (restart_enabled || name != "restart"))
        .map(|tool| tool["inputSchema"].clone())
}

/// Safe messages go through; everything else is hidden.
fn sanitize(error: Error) -> String {
    match error {
        Error::User(message) => message,
        Error::Unavailable => UNAVAILABLE.to_owned(),
    }
}

fn text<'a>(arguments: &'a Value, name: &str) -> &'a str {
    arguments[name].as_str().unwrap_or_default()
}

fn flag(arguments: &Value, name: &str) -> bool {
    arguments[name].as_bool().unwrap_or_default()
}

// A whole number sent as `2.0` is still that number.
#[allow(clippy::cast_possible_truncation)]
fn integer(arguments: &Value, name: &str) -> Option<i64> {
    let value = &arguments[name];
    value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|number| number.fract() == 0.0)
            .map(|number| number as i64)
    })
}

/// The slice of `total` results a call asked for, and where the next one starts.
fn bounds(arguments: &Value, total: usize) -> Result<(usize, usize, Option<usize>), String> {
    let limit = integer(arguments, "limit").unwrap_or(20);
    let offset = integer(arguments, "offset").unwrap_or(0);
    let (Ok(limit @ 1..=100), Ok(offset)) = (usize::try_from(limit), usize::try_from(offset)) else {
        return Err("limit must be 1 to 100 and offset must be nonnegative".to_owned());
    };
    let start = offset.min(total);
    let end = start + limit.min(total - start);

    Ok((start, end, (end < total).then_some(end)))
}

#[derive(Serialize)]
struct Apps {
    updated_at: Timestamp,
    stale: bool,
    apps: Vec<AppSummary>,
    total: usize,
    next_offset: Option<usize>,
}

#[derive(Serialize)]
struct Pods {
    updated_at: Timestamp,
    stale: bool,
    pods: Vec<Pod>,
    total: usize,
    next_offset: Option<usize>,
}

fn output(value: &impl Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|_| UNAVAILABLE.to_owned())
}

/// Runs a tool whose arguments already passed its input schema.
pub async fn call(console: &Console, name: &str, arguments: &Value) -> Result<Value, String> {
    match name {
        "get_overview" => {
            let snapshot = console.snapshot(false).await.map_err(sanitize)?;
            output(&snapshot.overview(Timestamp::now()))
        }
        "list_apps" => {
            bounds(arguments, 0)?;
            let status = text(arguments, "status").trim().to_lowercase();
            if !matches!(status.as_str(), "" | "all" | "problems") {
                return Err("status must be all or problems".to_owned());
            }
            let snapshot = console.snapshot(false).await.map_err(sanitize)?;
            let query = text(arguments, "query").trim().to_lowercase();
            let apps: Vec<AppSummary> = snapshot
                .apps
                .iter()
                .zip(snapshot.summaries())
                .filter(|(_, summary)| status != "problems" || summary.needs_attention())
                .filter(|(app, _)| query.is_empty() || app_haystack(app).contains(&query))
                .map(|(_, summary)| summary)
                .collect();
            let (start, end, next_offset) = bounds(arguments, apps.len())?;
            output(&Apps {
                updated_at: snapshot.updated_at,
                stale: snapshot.stale,
                total: apps.len(),
                apps: apps[start..end].to_vec(),
                next_offset,
            })
        }
        "get_app" => {
            let snapshot = console.snapshot(false).await.map_err(sanitize)?;
            let name = text(arguments, "name");
            match snapshot.find_app(name) {
                Ok((app, matched)) => output(&app_detail(&snapshot, app, &matched)),
                Err(Lookup::NotFound) => Err(format!("no app or workload named {name}")),
                Err(ambiguous) => Err(ambiguous.to_string()),
            }
        }
        "list_pods" => {
            bounds(arguments, 0)?;
            let snapshot = console.snapshot(false).await.map_err(sanitize)?;
            let pods = filter_pods(
                &snapshot.pods,
                text(arguments, "app"),
                text(arguments, "namespace"),
                text(arguments, "node"),
                flag(arguments, "problems_only"),
            );
            let (start, end, next_offset) = bounds(arguments, pods.len())?;
            output(&Pods {
                updated_at: snapshot.updated_at,
                stale: snapshot.stale,
                total: pods.len(),
                pods: pods[start..end].to_vec(),
                next_offset,
            })
        }
        "get_logs" => {
            let request = LogsRequest {
                workload: text(arguments, "workload").to_owned(),
                pod: text(arguments, "pod").to_owned(),
                container: text(arguments, "container").to_owned(),
                previous: flag(arguments, "previous"),
                lines: integer(arguments, "lines").unwrap_or(0),
            };
            output(&console.logs(&request).await.map_err(sanitize)?)
        }
        "restart" => {
            let request = RestartRequest {
                workload: text(arguments, "workload").to_owned(),
                app: text(arguments, "app").to_owned(),
                reason: text(arguments, "reason").to_owned(),
                source: "mcp".to_owned(),
            };
            output(&console.restart(&request).await.map_err(sanitize)?)
        }
        _ => Err(json!(null).to_string()),
    }
}
