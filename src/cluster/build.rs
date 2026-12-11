//! Joins what was read from the cluster into a snapshot. It is pure, so the join and the
//! problem rules can be tested without a cluster.

use std::collections::{BTreeMap, HashMap};

use k8s_openapi::api::apps::v1::{Deployment, StatefulSet};
use k8s_openapi::api::core::v1::{Event as KubeEvent, Node as KubeNode, Pod as KubePod};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Time;
use laravel::time::{SignedDuration, Timestamp};
use serde_json::Value;

use super::selector::Selector;
use super::types::{
    App, Event, Link, Node, NodeUsage, OPT_OUT_ANNOTATION, Pod, RESTART_ANNOTATION, Raw, Snapshot, Termination,
    Workload,
};
use super::{quantity, zero_time};
use crate::links::string_map;

const PENDING_GRACE: SignedDuration = SignedDuration::from_mins(5);
const NOT_READY_GRACE: SignedDuration = SignedDuration::from_mins(2);
pub(super) const RECENT_WINDOW: SignedDuration = SignedDuration::from_hours(24);

/// Waiting reasons that mean a pod is not going to start on its own.
const BLOCKING_WAITS: [&str; 4] = [
    "CrashLoopBackOff",
    "ImagePullBackOff",
    "ErrImagePull",
    "CreateContainerConfigError",
];

/// The node label read for a node's role unless `HOMELAB_CONSOLE_NODE_ROLE_LABEL` names another.
pub const DEFAULT_ROLE_LABEL: &str = "homelab.example.net/role";

pub fn build(raw: &Raw, now: Timestamp, role_label: &str) -> Snapshot {
    let metrics_available = !raw.metrics_failed && raw.node_usage.is_some();
    let mut snapshot = Snapshot {
        updated_at: now,
        stale: false,
        argo_available: !raw.argo_failed,
        metrics_available,
        ..Snapshot::default()
    };

    let links: HashMap<&str, Link> = raw
        .links
        .iter()
        .map(|link| {
            let shown = Link {
                name: link.name.clone(),
                url: link.url.clone(),
                aliases: link.aliases.clone(),
                description: link.description.clone(),
                group: link.group.clone(),
                icon: link.icon.clone(),
            };
            (link.id.as_str(), shown)
        })
        .collect();
    snapshot.apps = raw
        .applications
        .iter()
        .map(|application| build_app(application, &links))
        .collect();
    snapshot.apps.sort_by(|a, b| a.name.cmp(&b.name));
    // "Kind/namespace/name" of a resource to the app that owns it.
    let mut owners: HashMap<String, usize> = HashMap::new();
    for (index, app) in snapshot.apps.iter().enumerate() {
        for key in app_resource_keys(&raw.applications, &app.name) {
            owners.insert(key, index);
        }
    }

    for deployment in &raw.deployments {
        snapshot
            .workloads
            .push(deployment_workload(deployment, &owners, &snapshot.apps));
    }
    for stateful_set in &raw.stateful_sets {
        snapshot
            .workloads
            .push(stateful_set_workload(stateful_set, &owners, &snapshot.apps));
    }
    snapshot
        .workloads
        .sort_by_key(|workload| format!("{}/{}/{}", workload.namespace, workload.name, workload.kind));

    for kube_pod in &raw.pods {
        let mut pod = build_pod(kube_pod, now);
        if let Some(workload) = owner_workload(&mut snapshot.workloads, kube_pod) {
            pod.workload.clone_from(&workload.name);
            pod.app.clone_from(&workload.app);
            workload.pods.push(pod.name.clone());
        }
        snapshot.pods.push(pod);
    }
    snapshot
        .pods
        .sort_by_key(|pod| format!("{}/{}", pod.namespace, pod.name));
    for workload in &mut snapshot.workloads {
        workload.pods.sort();
    }

    for node in &raw.nodes {
        snapshot
            .nodes
            .push(build_node(node, raw.node_usage.as_ref(), metrics_available, role_label));
    }
    snapshot.nodes.sort_by(|a, b| a.name.cmp(&b.name));

    for event in &raw.events {
        if event.type_.as_deref() != Some("Warning") {
            continue;
        }
        let object = &event.involved_object;
        snapshot.events.push(Event {
            namespace: event.metadata.namespace.clone().unwrap_or_default(),
            object: format!(
                "{}/{}",
                object.kind.as_deref().unwrap_or_default(),
                object.name.as_deref().unwrap_or_default()
            ),
            reason: event.reason.clone().unwrap_or_default(),
            message: event.message.clone().unwrap_or_default(),
            count: event.count.unwrap_or_default(),
            last_seen: event_time(event),
        });
    }
    // Newest first; events of the same moment keep the order they were read in.
    snapshot.events.sort_by_key(|event| std::cmp::Reverse(event.last_seen));

    snapshot
}

/// The workload that owns a pod through its owner reference: a StatefulSet directly, or a
/// Deployment through its `<name>-<pod-template-hash>` ReplicaSet. Selectors are only a
/// fallback for pods without such an owner, because a broad selector can match a sibling
/// workload's pods.
fn owner_workload<'a>(workloads: &'a mut [Workload], pod: &KubePod) -> Option<&'a mut Workload> {
    let namespace = pod.metadata.namespace.as_deref().unwrap_or_default();
    let empty = BTreeMap::new();
    let labels = pod.metadata.labels.as_ref().unwrap_or(&empty);
    let hash = labels.get("pod-template-hash").map_or("", String::as_str);

    let mut found = None;
    'owners: for reference in pod.metadata.owner_references.iter().flatten() {
        for (index, workload) in workloads.iter().enumerate() {
            if workload.namespace != namespace {
                continue;
            }
            let owns = match (reference.kind.as_str(), workload.kind.as_str()) {
                ("StatefulSet", "StatefulSet") => reference.name == workload.name,
                ("ReplicaSet", "Deployment") => {
                    !hash.is_empty() && reference.name == format!("{}-{hash}", workload.name)
                }
                _ => false,
            };
            if owns {
                found = Some(index);
                break 'owners;
            }
        }
        if matches!(
            reference.kind.as_str(),
            "ReplicaSet" | "StatefulSet" | "DaemonSet" | "Job"
        ) {
            return None;
        }
    }
    let index = found.or_else(|| {
        workloads.iter().position(|workload| {
            workload.namespace == namespace
                && workload
                    .selector
                    .as_ref()
                    .is_some_and(|selector| selector.matches(labels))
        })
    })?;

    workloads.get_mut(index)
}

/// The text at a path of a JSON object, or nothing.
fn text<'a>(value: &'a Value, path: &[&str]) -> &'a str {
    path.iter()
        .try_fold(value, |value, key| value.as_object()?.get(*key))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn list<'a>(value: &'a Value, path: &[&str]) -> &'a [Value] {
    path.iter()
        .try_fold(value, |value, key| value.as_object()?.get(*key))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn build_app(application: &Value, links: &HashMap<&str, Link>) -> App {
    let field = |path: &[&str]| text(application, path).to_owned();
    let mut app = App {
        name: field(&["metadata", "name"]),
        project: field(&["spec", "project"]),
        namespace: field(&["spec", "destination", "namespace"]),
        sync: field(&["status", "sync", "status"]),
        health: field(&["status", "health", "status"]),
        operation_phase: field(&["status", "operationState", "phase"]),
        operation_message: field(&["status", "operationState", "message"]),
        operation_finished_at: parse_time(text(application, &["status", "operationState", "finishedAt"])),
        revision: field(&["status", "sync", "revision"]),
        restart_opt_out: is_opt_out(&string_map(&application["metadata"]["annotations"])),
        source: app_source(application),
        ..App::default()
    };
    if let Some(last) = list(application, &["status", "history"])
        .last()
        .filter(|last| last.is_object())
    {
        if let Some(deployed_at) = last["deployedAt"].as_str() {
            app.deployed_at = parse_time(deployed_at);
        }
        if let Some(revision) = last["revision"].as_str().filter(|revision| !revision.is_empty()) {
            revision.clone_into(&mut app.revision);
        }
    }
    // A list with anything but text in it is not a list of images.
    app.images = list(application, &["status", "summary", "images"])
        .iter()
        .map(|image| image.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();
    for resource in list(application, &["status", "resources"]) {
        if !resource.is_object() {
            continue;
        }
        let key = format!("{}/{}", text(resource, &["namespace"]), text(resource, &["name"]));
        match text(resource, &["kind"]) {
            "Deployment" | "StatefulSet" => app.workloads.push(key),
            "HTTPRoute" => app.links.extend(links.get(key.as_str()).cloned()),
            _ => {}
        }
    }
    app.workloads.sort();

    app
}

fn app_resource_keys(applications: &[Value], name: &str) -> Vec<String> {
    applications
        .iter()
        .filter(|application| text(application, &["metadata", "name"]) == name)
        .flat_map(|application| list(application, &["status", "resources"]))
        .filter(|resource| resource.is_object())
        .map(|resource| {
            format!(
                "{}/{}/{}",
                text(resource, &["kind"]),
                text(resource, &["namespace"]),
                text(resource, &["name"])
            )
        })
        .collect()
}

/// Where an app comes from: its chart and version, or its repository and path.
fn app_source(application: &Value) -> String {
    let mut sources: Vec<&Value> = Vec::new();
    if let Some(source) = application["spec"].get("source").filter(|source| source.is_object()) {
        sources.push(source);
    }
    sources.extend(
        list(application, &["spec", "sources"])
            .iter()
            .filter(|source| source.is_object()),
    );
    for source in &sources {
        let chart = text(source, &["chart"]);
        if !chart.is_empty() {
            return format!("chart {chart}@{}", text(source, &["targetRevision"]));
        }
    }
    for source in &sources {
        let path = text(source, &["path"]);
        if !path.is_empty() {
            return format!("{} {path}", text(source, &["repoURL"]));
        }
    }

    String::new()
}

fn is_opt_out(annotations: &[(String, String)]) -> bool {
    annotations
        .iter()
        .find(|(name, _)| name == OPT_OUT_ANNOTATION)
        .is_some_and(|(_, value)| value.trim().eq_ignore_ascii_case("false"))
}

fn annotation_pairs(annotations: Option<&BTreeMap<String, String>>) -> Vec<(String, String)> {
    annotations
        .into_iter()
        .flatten()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

fn restartability(workload: &mut Workload, owner: Option<&App>, annotations: Option<&BTreeMap<String, String>>) {
    let reason = match owner {
        None => "not part of an Argo CD app".to_owned(),
        Some(owner) if owner.restart_opt_out || is_opt_out(&annotation_pairs(annotations)) => {
            format!("opted out with {OPT_OUT_ANNOTATION}")
        }
        Some(_) if workload.strategy == "OnDelete" => {
            "uses OnDelete updates; a restart would not roll its pods".to_owned()
        }
        Some(_) => {
            workload.restartable = true;
            return;
        }
    };
    workload.not_restartable_reason = reason;
}

fn rollout(stuck: bool, in_progress: bool) -> String {
    if stuck {
        "stuck"
    } else if in_progress {
        "progressing"
    } else {
        "complete"
    }
    .to_owned()
}

fn deployment_workload(deployment: &Deployment, owners: &HashMap<String, usize>, apps: &[App]) -> Workload {
    let spec = deployment.spec.clone();
    let status = deployment.status.clone().unwrap_or_default();
    let namespace = deployment.metadata.namespace.clone().unwrap_or_default();
    let name = deployment.metadata.name.clone().unwrap_or_default();
    let desired = spec.replicas.unwrap_or(1);
    let updated = status.updated_replicas.unwrap_or_default();
    let strategy = spec
        .strategy
        .and_then(|strategy| strategy.type_)
        .filter(|strategy| !strategy.is_empty())
        .unwrap_or_else(|| "RollingUpdate".to_owned());
    let in_progress = status.observed_generation.unwrap_or_default()
        < deployment.metadata.generation.unwrap_or_default()
        || updated < desired;
    let stuck = status.conditions.iter().flatten().any(|condition| {
        condition.type_.as_deref() == Some("Progressing")
            && condition.status.as_deref() == Some("False")
            && condition.reason.as_deref() == Some("ProgressDeadlineExceeded")
    });
    let owner = owners
        .get(&format!("Deployment/{namespace}/{name}"))
        .and_then(|index| apps.get(*index));
    let mut workload = Workload {
        app: owner.map(|owner| owner.name.clone()).unwrap_or_default(),
        kind: "Deployment".to_owned(),
        strategy,
        rollout: rollout(stuck, in_progress),
        desired,
        ready: status.ready_replicas.unwrap_or_default(),
        updated,
        restarted_at: restarted_at(
            spec.template
                .metadata
                .as_ref()
                .and_then(|meta| meta.annotations.as_ref()),
        ),
        selector: Selector::from_label_selector(Some(&spec.selector)),
        in_progress,
        namespace,
        name,
        ..Workload::default()
    };
    restartability(&mut workload, owner, deployment.metadata.annotations.as_ref());

    workload
}

fn stateful_set_workload(stateful_set: &StatefulSet, owners: &HashMap<String, usize>, apps: &[App]) -> Workload {
    let spec = stateful_set.spec.clone();
    let status = stateful_set.status.clone().unwrap_or_default();
    let namespace = stateful_set.metadata.namespace.clone().unwrap_or_default();
    let name = stateful_set.metadata.name.clone().unwrap_or_default();
    let desired = spec.replicas.unwrap_or(1);
    let updated = status.updated_replicas.unwrap_or_default();
    let strategy = spec
        .update_strategy
        .and_then(|strategy| strategy.type_)
        .filter(|strategy| !strategy.is_empty())
        .unwrap_or_else(|| "RollingUpdate".to_owned());
    let in_progress = status.observed_generation.unwrap_or_default()
        < stateful_set.metadata.generation.unwrap_or_default()
        || (strategy != "OnDelete" && updated < desired);
    let owner = owners
        .get(&format!("StatefulSet/{namespace}/{name}"))
        .and_then(|index| apps.get(*index));
    let mut workload = Workload {
        app: owner.map(|owner| owner.name.clone()).unwrap_or_default(),
        kind: "StatefulSet".to_owned(),
        strategy,
        rollout: rollout(false, in_progress),
        desired,
        ready: status.ready_replicas.unwrap_or_default(),
        updated,
        restarted_at: restarted_at(
            spec.template
                .metadata
                .as_ref()
                .and_then(|meta| meta.annotations.as_ref()),
        ),
        selector: Selector::from_label_selector(Some(&spec.selector)),
        in_progress,
        namespace,
        name,
        ..Workload::default()
    };
    restartability(&mut workload, owner, stateful_set.metadata.annotations.as_ref());

    workload
}

fn restarted_at(annotations: Option<&BTreeMap<String, String>>) -> Option<Timestamp> {
    parse_time(annotations?.get(RESTART_ANNOTATION)?)
}

/// A Kubernetes time on this app's clock.
fn timestamp(time: &Time) -> Timestamp {
    Timestamp::from_nanosecond(time.0.as_nanosecond()).unwrap_or_else(|_| zero_time())
}

fn time_or_zero(time: Option<&Time>) -> Timestamp {
    time.map_or_else(zero_time, timestamp)
}

fn build_pod(kube_pod: &KubePod, now: Timestamp) -> Pod {
    let spec = kube_pod.spec.clone().unwrap_or_default();
    let status = kube_pod.status.clone().unwrap_or_default();
    let phase = status.phase.clone().unwrap_or_default();
    let mut pod = Pod {
        namespace: kube_pod.metadata.namespace.clone().unwrap_or_default(),
        name: kube_pod.metadata.name.clone().unwrap_or_default(),
        phase: phase.clone(),
        node: spec.node_name.clone().unwrap_or_default(),
        containers: spec.containers.iter().map(|container| container.name.clone()).collect(),
        started_at: status.start_time.as_ref().map(timestamp),
        ..Pod::default()
    };
    let mut ready_since = zero_time();
    for condition in status.conditions.iter().flatten() {
        if condition.type_ == "Ready" {
            pod.ready = condition.status == "True";
            ready_since = time_or_zero(condition.last_transition_time.as_ref());
        }
    }
    for container in status.container_statuses.iter().flatten() {
        let terminated = container
            .last_state
            .as_ref()
            .and_then(|state| state.terminated.as_ref());
        if terminated.is_some() {
            pod.terminated.push(container.name.clone());
        }
        pod.restarts += container.restart_count;
        pod.images.push(container.image.clone());
        if pod.waiting.is_empty()
            && let Some(waiting) = container.state.as_ref().and_then(|state| state.waiting.as_ref())
        {
            pod.waiting = waiting.reason.clone().unwrap_or_default();
        }
        if let Some(terminated) = terminated {
            let finished_at = time_or_zero(terminated.finished_at.as_ref());
            if pod
                .last_termination
                .as_ref()
                .is_none_or(|last| finished_at > last.finished_at)
            {
                pod.last_termination = Some(Termination {
                    reason: terminated.reason.clone().unwrap_or_default(),
                    exit_code: terminated.exit_code,
                    finished_at,
                });
            }
        }
    }
    if pod.images.is_empty() {
        pod.images = spec
            .containers
            .iter()
            .map(|container| container.image.clone().unwrap_or_default())
            .collect();
    }

    let age = now.duration_since(time_or_zero(kube_pod.metadata.creation_timestamp.as_ref()));
    let recent_termination = pod
        .last_termination
        .as_ref()
        .filter(|last| now.duration_since(last.finished_at) < RECENT_WINDOW);
    pod.problem = if BLOCKING_WAITS.contains(&pod.waiting.as_str()) {
        pod.waiting.clone()
    } else if phase == "Pending" && age > PENDING_GRACE {
        "Pending".to_owned()
    } else if phase == "Failed" && age < RECENT_WINDOW {
        "Failed".to_owned()
    } else if phase == "Running"
        && !pod.ready
        && ready_since != zero_time()
        && now.duration_since(ready_since) > NOT_READY_GRACE
    {
        "NotReady".to_owned()
    } else if let Some(last) = recent_termination {
        if last.reason == "OOMKilled" {
            "OOMKilled"
        } else {
            "Restarted"
        }
        .to_owned()
    } else {
        String::new()
    };

    pod
}

fn build_node(
    kube_node: &KubeNode,
    usage: Option<&BTreeMap<String, NodeUsage>>,
    metrics: bool,
    role_label: &str,
) -> Node {
    let status = kube_node.status.clone().unwrap_or_default();
    let info = status.node_info.clone();
    let empty = BTreeMap::new();
    let labels = kube_node.metadata.labels.as_ref().unwrap_or(&empty);
    let name = kube_node.metadata.name.clone().unwrap_or_default();
    let mut node = Node {
        kubelet_version: info
            .as_ref()
            .map(|info| info.kubelet_version.clone())
            .unwrap_or_default(),
        kernel_version: info
            .as_ref()
            .map(|info| info.kernel_version.clone())
            .unwrap_or_default(),
        role: labels.get(role_label).cloned().unwrap_or_default(),
        ..Node::default()
    };
    if node.role.is_empty() && labels.contains_key("node-role.kubernetes.io/control-plane") {
        "control-plane".clone_into(&mut node.role);
    }
    for condition in status.conditions.iter().flatten() {
        if condition.type_ == "Ready" {
            node.ready = condition.status == "True";
        } else if condition.status == "True" && condition.type_.ends_with("Pressure") {
            node.pressure.push(condition.type_.clone());
        }
    }
    if metrics && let Some(used) = usage.and_then(|usage| usage.get(&name)) {
        let allocatable = |resource: &str| {
            status
                .allocatable
                .as_ref()
                .and_then(|allocatable| allocatable.get(resource))
                .and_then(|quantity| quantity::parse(&quantity.0))
                .unwrap_or_default()
        };
        let (cpu, _) = allocatable("cpu");
        if cpu > 0 {
            node.cpu_percent = Some(percent(used.cpu_milli, cpu));
        }
        let (_, memory) = allocatable("memory");
        if memory > 0 {
            node.memory_percent = Some(percent(used.memory_bytes, memory));
        }
    }
    node.name = name;

    node
}

/// A share as a percentage with one decimal.
// Usage and capacity are far below the range where a float loses whole numbers.
#[allow(clippy::cast_precision_loss)]
fn percent(used: i64, total: i64) -> f64 {
    (used as f64 / total as f64 * 1000.0).round() / 10.0
}

fn event_time(event: &KubeEvent) -> Timestamp {
    if let Some(last) = &event.last_timestamp {
        timestamp(last)
    } else if let Some(time) = &event.event_time {
        Timestamp::from_nanosecond(time.0.as_nanosecond()).unwrap_or_else(|_| zero_time())
    } else {
        time_or_zero(event.metadata.creation_timestamp.as_ref())
    }
}

/// An RFC 3339 time, or nothing for text that is not one.
pub(super) fn parse_time(value: &str) -> Option<Timestamp> {
    // The form Kubernetes and Argo CD write: a date, `T`, a time and an offset.
    if value.as_bytes().get(10) != Some(&b'T') {
        return None;
    }

    value.parse().ok()
}
