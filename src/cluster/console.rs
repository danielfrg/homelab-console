use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use laravel::time::{SignedDuration, Timestamp};
use serde::Serialize;
use tokio::sync::Mutex;

use super::inventory::{Clock, Inventory};
use super::resolve::Lookup;
use super::types::{Pod, Snapshot, Workload};

const DEFAULT_LOG_LINES: i64 = 100;
const MAX_LOG_LINES: i64 = 500;
const MAX_LOG_BYTES: usize = 64 << 10;
const MAX_RESTARTS_PER_HOUR: usize = 3;
const RESTART_MESSAGE: &str = "Rollout started; check get_app for progress.";

pub type Operation<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What the console does to the cluster besides reading its state: pod logs, the restart
/// annotation and the event that records a restart.
pub trait Cluster: Send + Sync {
    /// The end of a pod's logs: at most `options.limit` bytes.
    fn logs<'a>(
        &'a self,
        namespace: &'a str,
        pod: &'a str,
        options: LogOptions,
    ) -> Operation<'a, Result<Vec<u8>, LogError>>;

    /// Sets the restart annotation on a Deployment or StatefulSet's pod template.
    fn restart<'a>(&'a self, workload: &'a Workload, stamp: &'a str) -> Operation<'a, Result<(), String>>;

    /// Records a restart as an event on the workload. A missing event must not undo a restart
    /// that happened, so this cannot fail.
    fn record_restart<'a>(&'a self, workload: &'a Workload, message: &'a str, at: Timestamp) -> Operation<'a, ()>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogOptions {
    pub container: String,
    pub previous: bool,
    pub tail_lines: i64,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogError {
    /// The API server refused the request as invalid, as it does for the previous logs of a
    /// container that has none.
    BadRequest,
    Other(String),
}

/// Why the console did not do what was asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// A message that is safe to show to people and agents.
    #[error("{0}")]
    User(String),
    /// Anything else; its detail is logged, never shown.
    #[error("cluster data is unavailable")]
    Unavailable,
}

fn user(message: impl Into<String>) -> Error {
    Error::User(message.into())
}

fn unavailable(detail: &str) -> Error {
    tracing::warn!("console: {detail}");
    Error::Unavailable
}

#[derive(Debug, Clone, Default)]
pub struct LogsRequest {
    pub workload: String,
    pub pod: String,
    pub container: String,
    pub previous: bool,
    pub lines: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogsResult {
    pub pod: String,
    pub container: String,
    pub other_pods: Vec<String>,
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Default)]
pub struct RestartRequest {
    pub workload: String,
    pub app: String,
    pub reason: String,
    /// `mcp` or `ui`.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestartedWorkload {
    pub kind: String,
    pub namespace: String,
    pub name: String,
    pub restarted_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestartResult {
    pub restarted: Vec<RestartedWorkload>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    pub message: String,
}

/// The single entry point for the HTTP API and the MCP tools.
pub struct Console {
    inventory: Inventory,
    cluster: Arc<dyn Cluster>,
    restart_enabled: bool,
    now: Clock,
    /// `namespace/name` to its recent restart times.
    restarts: Mutex<HashMap<String, Vec<Timestamp>>>,
}

impl Console {
    pub fn new(inventory: Inventory, cluster: Arc<dyn Cluster>, restart_enabled: bool) -> Self {
        Self {
            inventory,
            cluster,
            restart_enabled,
            now: Arc::new(Timestamp::now),
            restarts: Mutex::new(HashMap::new()),
        }
    }

    #[must_use]
    pub fn with_clock(mut self, now: impl Fn() -> Timestamp + Send + Sync + 'static) -> Self {
        self.now = Arc::new(now);
        self
    }

    pub fn restart_enabled(&self) -> bool {
        self.restart_enabled
    }

    pub async fn snapshot(&self, refresh: bool) -> Result<Snapshot, Error> {
        self.inventory
            .snapshot(refresh)
            .await
            .map_err(|error| unavailable(&error))
    }

    /// A bounded tail of one pod's logs, read live from the Kubernetes API.
    pub async fn logs(&self, request: &LogsRequest) -> Result<LogsResult, Error> {
        let lines = if request.lines == 0 {
            DEFAULT_LOG_LINES
        } else {
            request.lines
        };
        if !(1..=MAX_LOG_LINES).contains(&lines) {
            return Err(user("lines must be 1 to 500"));
        }
        let snapshot = self.snapshot(false).await?;
        let (target, other_pods) = log_target(&snapshot, request)?;
        let mut container = request.container.trim().to_owned();
        if container.is_empty()
            && let Some(first) = target.containers.first()
        {
            first.clone_into(&mut container);
        }
        if !container.is_empty() && !target.containers.is_empty() && !target.containers.contains(&container) {
            return Err(user(format!(
                "pod {} has containers: {}",
                target.name,
                target.containers.join(", ")
            )));
        }
        let no_previous = || {
            user(format!(
                "no previous container logs for {}/{container}; it has not restarted",
                target.name
            ))
        };
        if request.previous && !target.terminated.contains(&container) {
            return Err(no_previous());
        }
        let options = LogOptions {
            container: container.clone(),
            previous: request.previous,
            tail_lines: lines,
            limit: MAX_LOG_BYTES + 1,
        };
        let mut body = match self.cluster.logs(&target.namespace, &target.name, options).await {
            Ok(body) => body,
            Err(LogError::BadRequest) if request.previous => return Err(no_previous()),
            Err(LogError::BadRequest) => return Err(unavailable("the log request was refused")),
            Err(LogError::Other(error)) => return Err(unavailable(&error)),
        };
        let truncated = body.len() > MAX_LOG_BYTES;
        body.truncate(MAX_LOG_BYTES);

        Ok(LogsResult {
            pod: target.name.clone(),
            container,
            other_pods,
            text: String::from_utf8_lossy(&body).into_owned(),
            truncated,
        })
    }

    /// A rolling restart exactly like `kubectl rollout restart`. Writes are strict: names are
    /// never reinterpreted between apps and workloads.
    pub async fn restart(&self, request: &RestartRequest) -> Result<RestartResult, Error> {
        if !self.restart_enabled {
            return Err(user("restart is disabled"));
        }
        let (workload, app) = (request.workload.trim(), request.app.trim());
        if workload.is_empty() == app.is_empty() {
            return Err(user("pass exactly one of workload or app"));
        }
        let snapshot = self.snapshot(true).await?;
        if snapshot.stale {
            return Err(user(
                "cluster data is stale because the Kubernetes API did not answer; not restarting anything",
            ));
        }
        let (targets, skipped) = restart_targets(&snapshot, workload, app)?;
        let now = (self.now)();

        let mut restarts = self.restarts.lock().await;
        let recent = |restarts: &HashMap<String, Vec<Timestamp>>, key: &str| -> Vec<Timestamp> {
            restarts
                .get(key)
                .into_iter()
                .flatten()
                .copied()
                .filter(|at| now.duration_since(*at) < SignedDuration::from_hours(1))
                .collect()
        };
        for target in &targets {
            let key = format!("{}/{}", target.namespace, target.name);
            if target.in_progress {
                return Err(user(format!("rollout in progress for {key}; check get_app")));
            }
            if recent(&restarts, &key).len() >= MAX_RESTARTS_PER_HOUR {
                return Err(user(format!(
                    "{key} was restarted {MAX_RESTARTS_PER_HOUR} times in the last hour; check get_app and get_logs instead"
                )));
            }
        }

        let mut result = RestartResult {
            restarted: Vec::new(),
            skipped,
            message: RESTART_MESSAGE.to_owned(),
        };
        let stamp = now.strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
        for target in &targets {
            let key = format!("{}/{}", target.namespace, target.name);
            if let Err(error) = self.cluster.restart(target, &stamp).await {
                tracing::warn!("console: restart of {key}: {error}");
                self.inventory.invalidate().await;
                return Err(user(partial_message(&result.restarted, &key)));
            }
            let mut times = recent(&restarts, &key);
            times.push(now);
            restarts.insert(key, times);

            let source = if request.source.is_empty() {
                "api"
            } else {
                &request.source
            };
            let mut message = format!("Restarted by homelab-console via {source}");
            let reason = request.reason.trim();
            if !reason.is_empty() {
                message.push_str(": ");
                message.push_str(reason);
            }
            self.cluster.record_restart(target, &message, now).await;
            result.restarted.push(RestartedWorkload {
                kind: target.kind.clone(),
                namespace: target.namespace.clone(),
                name: target.name.clone(),
                restarted_at: now,
            });
        }
        self.inventory.invalidate().await;

        Ok(result)
    }
}

/// Says exactly what happened, so a retry does not roll workloads that already restarted. The
/// API's own error stays out of it.
fn partial_message(done: &[RestartedWorkload], failed: &str) -> String {
    let message = format!("could not restart {failed}: the Kubernetes API refused the change");
    if done.is_empty() {
        return message;
    }
    let names: Vec<String> = done
        .iter()
        .map(|done| format!("{}/{}", done.namespace, done.name))
        .collect();

    format!(
        "restarted {}; {message}; check get_app before retrying",
        names.join(", ")
    )
}

fn restart_targets(snapshot: &Snapshot, workload: &str, app: &str) -> Result<(Vec<Workload>, Vec<String>), Error> {
    if !workload.is_empty() {
        let found = match snapshot.find_workload(workload) {
            Ok(found) => found,
            Err(Lookup::NotFound) => return Err(user(format!("no workload named {workload}"))),
            Err(ambiguous) => return Err(user(format!("{ambiguous}; pass namespace/name"))),
        };
        if !found.restartable {
            return Err(user(format!(
                "{}/{} cannot be restarted: {}",
                found.namespace, found.name, found.not_restartable_reason
            )));
        }
        return Ok((vec![found.clone()], Vec::new()));
    }

    let Some(found) = snapshot
        .apps
        .iter()
        .rev()
        .find(|candidate| candidate.name.to_lowercase() == app.to_lowercase())
    else {
        if let Ok(workload) = snapshot.find_workload(app)
            && !workload.app.is_empty()
        {
            return Err(user(format!(
                "{} is a workload in app {}; pass workload",
                workload.name, workload.app
            )));
        }
        return Err(user(format!("no app named {app}")));
    };
    let mut targets = Vec::new();
    let mut skipped = Vec::new();
    for key in &found.workloads {
        let Ok(workload) = snapshot.find_workload(key) else {
            continue;
        };
        if workload.restartable {
            targets.push(workload.clone());
        } else {
            skipped.push(format!("{key}: {}", workload.not_restartable_reason));
        }
    }
    if targets.is_empty() {
        if !skipped.is_empty() {
            return Err(user(format!(
                "nothing in {} can be restarted: {}",
                found.name,
                skipped.join("; ")
            )));
        }
        return Err(user(format!("{} has no workloads to restart", found.name)));
    }

    Ok((targets, skipped))
}

/// The pod whose logs are asked for, and the workload's other pods.
fn log_target<'a>(snapshot: &'a Snapshot, request: &LogsRequest) -> Result<(&'a Pod, Vec<String>), Error> {
    if !request.pod.trim().is_empty() {
        return lookup_pod(snapshot, &request.pod).map(|pod| (pod, Vec::new()));
    }
    if request.workload.trim().is_empty() {
        return Err(user("pass workload or pod"));
    }
    let workload = match snapshot.find_workload(&request.workload) {
        Ok(workload) => workload,
        Err(Lookup::NotFound) => return Err(user(format!("no workload named {}", request.workload))),
        Err(ambiguous) => return Err(user(ambiguous.to_string())),
    };
    let mut pods: Vec<&Pod> = snapshot
        .pods
        .iter()
        .filter(|pod| pod.namespace == workload.namespace && pod.workload == workload.name)
        .collect();
    // Newest first; pods that never started come last.
    pods.sort_by_key(|pod| std::cmp::Reverse(pod.started_at.map_or(0, |at| at.as_nanosecond())));
    let Some((newest, others)) = pods.split_first() else {
        return Err(user(format!("{}/{} has no pods", workload.namespace, workload.name)));
    };

    Ok((newest, others.iter().map(|pod| pod.name.clone()).collect()))
}

fn lookup_pod<'a>(snapshot: &'a Snapshot, reference: &str) -> Result<&'a Pod, Error> {
    let reference = reference.trim();
    let (namespace, name) = reference.split_once('/').unwrap_or(("", reference));
    let matches: Vec<&Pod> = snapshot
        .pods
        .iter()
        .filter(|pod| pod.name == name && (namespace.is_empty() || pod.namespace == namespace))
        .collect();
    match matches.as_slice() {
        [] => Err(user(format!("no pod named {reference}"))),
        [pod] => Ok(pod),
        _ => Err(user(format!("several pods are named {name}; pass namespace/name"))),
    }
}
