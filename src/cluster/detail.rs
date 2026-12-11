//! What the HTTP API and the MCP tools share: one app in full, the pod filters and the text an
//! app is searched by.

use std::collections::HashSet;

use laravel::time::Timestamp;
use serde::Serialize;

use super::types::{App, Event, Pod, Snapshot, Workload};

const MAX_APP_EVENTS: usize = 20;

/// A workload with its pods in full, where the workload alone only names them.
#[derive(Debug, Clone)]
pub struct WorkloadDetail {
    pub workload: Workload,
    pub pods: Vec<Pod>,
}

impl Serialize for WorkloadDetail {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut workload = serde_json::to_value(&self.workload).map_err(serde::ser::Error::custom)?;
        workload["pods"] = serde_json::to_value(&self.pods).map_err(serde::ser::Error::custom)?;

        workload.serialize(serializer)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AppDetail {
    pub updated_at: Timestamp,
    pub stale: bool,
    pub app: App,
    pub matched_workload: String,
    pub workloads: Vec<WorkloadDetail>,
    pub events: Vec<Event>,
}

/// One app with its workloads, their pods and the warning events about them.
pub fn app_detail(snapshot: &Snapshot, app: &App, matched_workload: &str) -> AppDetail {
    let mut detail = AppDetail {
        updated_at: snapshot.updated_at,
        stale: snapshot.stale,
        app: app.clone(),
        matched_workload: matched_workload.to_owned(),
        workloads: Vec::new(),
        events: Vec::new(),
    };
    let mut names = HashSet::new();
    let mut prefixes = Vec::new();
    for key in &app.workloads {
        let Ok(workload) = snapshot.find_workload(key) else {
            continue;
        };
        let pods: Vec<Pod> = snapshot
            .pods
            .iter()
            .filter(|pod| pod.namespace == workload.namespace && pod.workload == workload.name)
            .cloned()
            .collect();
        names.extend(pods.iter().map(|pod| format!("{}/{}", pod.namespace, pod.name)));
        names.insert(format!("{}/{}", workload.namespace, workload.name));
        prefixes.push(format!("{}/{}-", workload.namespace, workload.name));
        detail.workloads.push(WorkloadDetail {
            workload: workload.clone(),
            pods,
        });
    }
    for event in &snapshot.events {
        let object = event.object.split_once('/').map_or("", |(_, name)| name);
        let key = format!("{}/{object}", event.namespace);
        let related = names.contains(&key) || prefixes.iter().any(|prefix| key.starts_with(prefix));
        if related && detail.events.len() < MAX_APP_EVENTS {
            detail.events.push(event.clone());
        }
    }

    detail
}

/// The pods that pass the `list_pods` filters.
pub fn filter_pods(pods: &[Pod], app: &str, namespace: &str, node: &str, problems_only: bool) -> Vec<Pod> {
    pods.iter()
        .filter(|pod| {
            (app.is_empty() || pod.app.to_lowercase() == app.to_lowercase())
                && (namespace.is_empty() || pod.namespace == namespace)
                && (node.is_empty() || pod.node == node)
                && (!problems_only || !pod.problem.is_empty())
        })
        .cloned()
        .collect()
}

/// What a search matches an app by: its name, its workloads' names, and its links' names,
/// hostnames and aliases.
pub fn app_haystack(app: &App) -> String {
    let mut parts = vec![app.name.clone()];
    for workload in &app.workloads {
        parts.push(workload.split_once('/').map_or("", |(_, name)| name).to_owned());
    }
    for link in &app.links {
        parts.push(link.name.clone());
        if let Ok(url) = url::Url::parse(&link.url) {
            parts.push(url.host_str().unwrap_or_default().to_owned());
        }
        parts.extend(link.aliases.iter().cloned());
    }

    parts.join(" ").to_lowercase()
}
