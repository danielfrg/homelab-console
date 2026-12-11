//! The requests this app makes to the Kubernetes API, against a server that records them.
//! Go: `internal/cluster/reader_test.go`, `internal/apps/kubernetes_test.go`, and the client
//! calls of `restart.go` and `logs.go`.

mod common;

use std::sync::{Arc, Mutex};

use app::cluster::kube::Kube;
use app::cluster::{Cluster, DEFAULT_ROLE_LABEL, LogError, LogOptions, Reader, build};
use app::links::Source;
use common::{fixture, now};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    /// The path with its query.
    target: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Recorded {
    fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map_or("", |(_, value)| value.as_str())
    }
}

type Answer = Arc<dyn Fn(&Recorded) -> (u16, String) + Send + Sync>;

/// A Kubernetes API server that answers with `answer` and keeps every request.
async fn api_server(answer: Answer) -> (Kube, Arc<Mutex<Vec<Recorded>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let (answer, recorded) = (answer.clone(), recorded.clone());
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                let head_end = loop {
                    let mut chunk = [0; 4096];
                    let read = stream.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        return;
                    }
                    buffer.extend_from_slice(&chunk[..read]);
                    if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
                let mut lines = head.lines();
                let mut request_line = lines.next().unwrap_or_default().split(' ');
                let headers: Vec<(String, String)> = lines
                    .filter_map(|line| line.split_once(':'))
                    .map(|(name, value)| (name.to_lowercase(), value.trim().to_owned()))
                    .collect();
                let length: usize = headers
                    .iter()
                    .find(|(name, _)| name == "content-length")
                    .and_then(|(_, value)| value.parse().ok())
                    .unwrap_or(0);
                while buffer.len() < head_end + length {
                    let mut chunk = [0; 4096];
                    let read = stream.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    buffer.extend_from_slice(&chunk[..read]);
                }
                let request = Recorded {
                    method: request_line.next().unwrap_or_default().to_owned(),
                    target: request_line.next().unwrap_or_default().to_owned(),
                    headers,
                    body: String::from_utf8_lossy(&buffer[head_end..]).into_owned(),
                };
                let (status, body) = answer(&request);
                recorded.lock().unwrap().push(request);
                let response = format!(
                    "HTTP/1.1 {status} Status\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    let config = kube::Config::new(format!("http://{address}").parse().unwrap());

    (Kube::new(config).unwrap(), requests)
}

fn list(items: &Value) -> String {
    json!({ "kind": "List", "apiVersion": "v1", "metadata": {}, "items": items }).to_string()
}

fn status(code: u16, reason: &str) -> (u16, String) {
    let body = json!({
        "kind": "Status", "apiVersion": "v1", "status": "Failure", "reason": reason, "message": "secret detail", "code": code,
    });

    (code, body.to_string())
}

/// The recorded cluster as the API serves it.
fn cluster(request: &Recorded) -> (u16, String) {
    let raw = fixture("raw.json");
    let path = request.target.split('?').next().unwrap_or_default();
    let items = match path {
        "/apis/apps/v1/deployments" => raw["Deployments"].clone(),
        "/apis/apps/v1/statefulsets" => raw["StatefulSets"].clone(),
        "/api/v1/pods" => raw["Pods"].clone(),
        "/api/v1/nodes" => raw["Nodes"].clone(),
        "/api/v1/events" => raw["Events"].clone(),
        "/apis/argoproj.io/v1alpha1/namespaces/argocd/applications" => raw["Applications"].clone(),
        "/apis/metrics.k8s.io/v1beta1/nodes" => json!([
            { "metadata": { "name": "node-01" }, "usage": { "cpu": "500m", "memory": "4Gi" } },
            { "metadata": { "name": "node-03" }, "usage": { "cpu": "156340231n", "memory": "3123456Ki" } },
        ]),
        "/apis/gateway.networking.k8s.io/v1/httproutes" => fixture("routes.json")["items"].clone(),
        _ => return status(404, "NotFound"),
    };

    (200, list(&items))
}

fn targets(requests: &Mutex<Vec<Recorded>>) -> Vec<String> {
    requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| format!("{} {}", request.method, request.target))
        .collect()
}

#[tokio::test]
async fn the_reader_lists_what_the_console_shows_and_nothing_else() {
    let (kube, requests) = api_server(Arc::new(cluster)).await;

    let raw = kube.read().await.unwrap();

    assert_eq!(
        targets(&requests),
        [
            "GET /apis/apps/v1/deployments",
            "GET /apis/apps/v1/statefulsets",
            "GET /api/v1/pods",
            "GET /api/v1/nodes",
            "GET /api/v1/events?fieldSelector=type%3DWarning",
            "GET /apis/argoproj.io/v1alpha1/namespaces/argocd/applications",
            "GET /apis/metrics.k8s.io/v1beta1/nodes",
        ]
    );
    assert!(
        requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| request.header("user-agent") == "homelab-console")
    );
    let recorded = common::raw();
    assert_eq!(
        (
            raw.deployments.len(),
            raw.stateful_sets.len(),
            raw.pods.len(),
            raw.nodes.len()
        ),
        (
            recorded.deployments.len(),
            recorded.stateful_sets.len(),
            recorded.pods.len(),
            recorded.nodes.len()
        )
    );
    assert_eq!(raw.applications.len(), recorded.applications.len());
    assert!(!raw.argo_failed && !raw.metrics_failed);
    let usage = raw.node_usage.as_ref().unwrap();
    assert_eq!(
        (usage["node-01"].cpu_milli, usage["node-01"].memory_bytes),
        (500, 4 << 30)
    );
    assert_eq!(
        (usage["node-03"].cpu_milli, usage["node-03"].memory_bytes),
        (157, 3_198_418_944)
    );

    // What was read joins into the same apps, workloads and pods as the recorded state.
    let (read, expected) = (
        build(&raw, now(), DEFAULT_ROLE_LABEL),
        build(&recorded, now(), DEFAULT_ROLE_LABEL),
    );
    assert_eq!(
        serde_json::to_value(&read.workloads).unwrap(),
        serde_json::to_value(&expected.workloads).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&read.pods).unwrap(),
        serde_json::to_value(&expected.pods).unwrap()
    );
}

#[tokio::test]
async fn the_reader_tolerates_a_cluster_without_argo_metrics_or_events() {
    let (kube, _) = api_server(Arc::new(|request| {
        let extra = ["/api/v1/events", "/apis/argoproj.io", "/apis/metrics.k8s.io"];
        if extra.iter().any(|path| request.target.starts_with(path)) {
            return status(404, "NotFound");
        }
        cluster(request)
    }))
    .await;

    let raw = kube.read().await.unwrap();

    assert!(raw.argo_failed && raw.metrics_failed);
    assert!(raw.node_usage.is_none() && raw.applications.is_empty() && raw.events.is_empty());
    let snapshot = build(&raw, now(), DEFAULT_ROLE_LABEL);
    assert!(!snapshot.argo_available && !snapshot.metrics_available);
    assert_eq!(snapshot.nodes.len(), common::raw().nodes.len());
}

#[tokio::test]
async fn the_reader_fails_when_pods_cannot_be_listed() {
    let (kube, _) = api_server(Arc::new(|request| {
        if request.target == "/api/v1/pods" {
            return status(500, "InternalError");
        }
        cluster(request)
    }))
    .await;

    assert!(kube.read().await.is_err());
}

#[tokio::test]
async fn links_come_from_httproutes_alone() {
    let (kube, requests) = api_server(Arc::new(cluster)).await;

    let links = kube.list().await.unwrap();

    assert_eq!(
        targets(&requests),
        ["GET /apis/gateway.networking.k8s.io/v1/httproutes"]
    );
    common::assert_same(&links, &fixture("links.json"), "links");

    let (forbidden, _) = api_server(Arc::new(|_| status(403, "Forbidden"))).await;
    assert!(forbidden.list().await.is_err());
}

fn workload(kind: &str, namespace: &str, name: &str) -> app::cluster::Workload {
    let snapshot = build(&common::raw(), now(), DEFAULT_ROLE_LABEL);

    snapshot
        .workloads
        .into_iter()
        .find(|workload| workload.kind == kind && workload.namespace == namespace && workload.name == name)
        .unwrap()
}

#[tokio::test]
async fn a_restart_patches_the_pod_template_annotation() {
    let (kube, requests) = api_server(Arc::new(|_| (200, "{}".to_owned()))).await;

    kube.restart(&workload("Deployment", "default", "frigate"), "2026-10-28T12:00:00Z")
        .await
        .unwrap();
    kube.restart(&workload("StatefulSet", "vault", "vault"), "2026-10-28T12:00:00Z")
        .await
        .unwrap();

    assert_eq!(
        targets(&requests),
        [
            "PATCH /apis/apps/v1/namespaces/default/deployments/frigate?fieldManager=homelab-console",
            "PATCH /apis/apps/v1/namespaces/vault/statefulsets/vault?fieldManager=homelab-console",
        ]
    );
    let patch = requests.lock().unwrap()[0].clone();
    assert_eq!(patch.header("content-type"), "application/strategic-merge-patch+json");
    assert_eq!(
        serde_json::from_str::<Value>(&patch.body).unwrap(),
        json!({ "spec": { "template": { "metadata": { "annotations": {
            "kubectl.kubernetes.io/restartedAt": "2026-10-28T12:00:00Z",
        } } } } })
    );

    let (forbidden, _) = api_server(Arc::new(|_| status(403, "Forbidden"))).await;
    assert!(
        forbidden
            .restart(&workload("Deployment", "default", "frigate"), "2026-10-28T12:00:00Z")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_restart_is_recorded_as_an_event_on_the_workload() {
    let (kube, requests) = api_server(Arc::new(|_| (201, "{}".to_owned()))).await;

    kube.record_restart(
        &workload("Deployment", "default", "frigate"),
        "Restarted by homelab-console via mcp: frozen",
        now(),
    )
    .await;

    assert_eq!(targets(&requests), ["POST /api/v1/namespaces/default/events"]);
    assert_eq!(
        serde_json::from_str::<Value>(&requests.lock().unwrap()[0].body).unwrap(),
        json!({
            "apiVersion": "v1", "kind": "Event",
            "metadata": { "generateName": "frigate.", "namespace": "default" },
            "involvedObject": { "apiVersion": "apps/v1", "kind": "Deployment", "namespace": "default", "name": "frigate" },
            "reason": "Restarted", "message": "Restarted by homelab-console via mcp: frozen",
            "type": "Normal", "count": 1, "source": { "component": "homelab-console" },
            "firstTimestamp": "2026-10-28T12:00:00Z", "lastTimestamp": "2026-10-28T12:00:00Z",
        })
    );

    // An event that cannot be written does not fail the restart.
    let (forbidden, _) = api_server(Arc::new(|_| status(403, "Forbidden"))).await;
    forbidden
        .record_restart(&workload("Deployment", "default", "frigate"), "message", now())
        .await;
}

fn options(container: &str, previous: bool, tail_lines: i64, limit: usize) -> LogOptions {
    LogOptions {
        container: container.to_owned(),
        previous,
        tail_lines,
        limit,
    }
}

#[tokio::test]
async fn logs_are_the_bounded_tail_of_one_container() {
    let (kube, requests) = api_server(Arc::new(|_| (200, "x".repeat(70_000)))).await;

    let body = kube
        .logs("default", "frigate-abc", options("frigate", false, 100, 65_537))
        .await
        .unwrap();
    assert_eq!(body.len(), 65_537);
    kube.logs("default", "frigate-abc", options("side car", true, 5, 10))
        .await
        .unwrap();
    kube.logs("default", "bare-pod", options("", false, 1, 10))
        .await
        .unwrap();

    assert_eq!(
        targets(&requests),
        [
            "GET /api/v1/namespaces/default/pods/frigate-abc/log?container=frigate&tailLines=100",
            "GET /api/v1/namespaces/default/pods/frigate-abc/log?container=side+car&previous=true&tailLines=5",
            "GET /api/v1/namespaces/default/pods/bare-pod/log?tailLines=1",
        ]
    );
}

#[tokio::test]
async fn a_refused_log_request_is_told_apart_from_a_failure() {
    let (refusing, _) = api_server(Arc::new(|_| status(400, "BadRequest"))).await;
    assert_eq!(
        refusing
            .logs("default", "frigate-abc", options("frigate", true, 1, 10))
            .await,
        Err(LogError::BadRequest)
    );

    let (failing, _) = api_server(Arc::new(|_| status(500, "InternalError"))).await;
    assert!(matches!(
        failing
            .logs("default", "frigate-abc", options("frigate", false, 1, 10))
            .await,
        Err(LogError::Other(_))
    ));
}
