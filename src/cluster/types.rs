use std::collections::BTreeMap;

use k8s_openapi::api::apps::v1::{Deployment, StatefulSet};
use k8s_openapi::api::core::v1::{Event as KubeEvent, Node as KubeNode, Pod as KubePod};
use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::Value;

use super::selector::Selector;
use crate::links;

pub(super) const RESTART_ANNOTATION: &str = "kubectl.kubernetes.io/restartedAt";
pub(super) const OPT_OUT_ANNOTATION: &str = "homelab-console/restart";

/// Everything read from the cluster before it is joined. `argo_failed` and `metrics_failed`
/// record sources that could not be read; they do not fail the read.
#[derive(Debug, Clone, Default)]
pub struct Raw {
    /// Argo CD Applications, as the API returns them.
    pub applications: Vec<Value>,
    pub deployments: Vec<Deployment>,
    pub stateful_sets: Vec<StatefulSet>,
    pub pods: Vec<KubePod>,
    pub nodes: Vec<KubeNode>,
    pub events: Vec<KubeEvent>,
    pub node_usage: Option<BTreeMap<String, NodeUsage>>,
    pub links: Vec<links::Link>,
    pub argo_failed: bool,
    pub metrics_failed: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NodeUsage {
    pub cpu_milli: i64,
    pub memory_bytes: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Snapshot {
    pub updated_at: Timestamp,
    pub stale: bool,
    pub argo_available: bool,
    pub metrics_available: bool,
    pub apps: Vec<App>,
    pub workloads: Vec<Workload>,
    pub pods: Vec<Pod>,
    pub nodes: Vec<Node>,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct App {
    pub name: String,
    pub project: String,
    pub namespace: String,
    pub sync: String,
    pub health: String,
    pub operation_phase: String,
    pub operation_message: String,
    pub operation_finished_at: Option<Timestamp>,
    pub revision: String,
    pub deployed_at: Option<Timestamp>,
    pub images: Vec<String>,
    pub source: String,
    pub links: Vec<Link>,
    /// `namespace/name`.
    pub workloads: Vec<String>,
    #[serde(skip)]
    pub restart_opt_out: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Link {
    pub name: String,
    pub url: String,
    pub aliases: Vec<String>,
    pub description: String,
    pub group: String,
    pub icon: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Workload {
    pub app: String,
    pub kind: String,
    pub namespace: String,
    pub name: String,
    pub strategy: String,
    /// `complete`, `progressing` or `stuck`.
    pub rollout: String,
    pub desired: i32,
    pub ready: i32,
    pub updated: i32,
    pub restarted_at: Option<Timestamp>,
    pub restartable: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub not_restartable_reason: String,
    pub pods: Vec<String>,

    #[serde(skip)]
    pub(super) selector: Option<Selector>,
    #[serde(skip)]
    pub(super) in_progress: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Pod {
    pub namespace: String,
    pub name: String,
    pub app: String,
    pub workload: String,
    pub phase: String,
    pub node: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub waiting: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub problem: String,
    pub ready: bool,
    pub restarts: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_termination: Option<Termination>,
    pub started_at: Option<Timestamp>,
    pub images: Vec<String>,
    pub containers: Vec<String>,

    /// Containers with a previous (terminated) instance.
    #[serde(skip)]
    pub(super) terminated: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Termination {
    pub reason: String,
    pub exit_code: i32,
    pub finished_at: Timestamp,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Node {
    pub name: String,
    pub role: String,
    pub kubelet_version: String,
    pub kernel_version: String,
    pub ready: bool,
    pub pressure: Vec<String>,
    pub cpu_percent: Option<f64>,
    pub memory_percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub namespace: String,
    /// `Kind/name`.
    pub object: String,
    pub reason: String,
    pub message: String,
    pub count: i32,
    pub last_seen: Timestamp,
}
