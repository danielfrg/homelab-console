use std::collections::{BTreeMap, HashMap};

use laravel::time::Timestamp;
use serde::Serialize;

use super::build::RECENT_WINDOW;
use super::types::{Link, Node, Snapshot};

const MAX_PROBLEMS: usize = 50;

#[derive(Debug, Clone, Serialize)]
pub struct AppSummary {
    pub name: String,
    pub sync: String,
    pub health: String,
    /// Ready workloads over total, like `4/4`.
    pub ready: String,
    pub link: String,
    pub deployed_at: Option<Timestamp>,
    /// Every HTTPRoute link the app owns.
    pub links: Vec<Link>,
}

impl AppSummary {
    /// Whether the app is anything but synced and healthy.
    pub fn needs_attention(&self) -> bool {
        self.sync != "Synced" || self.health != "Healthy"
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Problem {
    /// `node`, `workload` or `pod`.
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub namespace: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub app: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecentRestart {
    pub app: String,
    pub namespace: String,
    pub name: String,
    pub restarted_at: Timestamp,
}

#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    pub updated_at: Timestamp,
    pub stale: bool,
    pub argo_available: bool,
    pub metrics_available: bool,
    pub nodes: Vec<Node>,
    pub app_totals: BTreeMap<String, usize>,
    pub needs_attention: Vec<AppSummary>,
    pub problems: Vec<Problem>,
    pub problem_total: usize,
    pub recent_restarts: Vec<RecentRestart>,
}

impl Snapshot {
    /// One compact line per app, in name order.
    pub fn summaries(&self) -> Vec<AppSummary> {
        let workloads: HashMap<String, _> = self
            .workloads
            .iter()
            .map(|workload| (format!("{}/{}", workload.namespace, workload.name), workload))
            .collect();

        self.apps
            .iter()
            .map(|app| {
                let ready = app
                    .workloads
                    .iter()
                    .filter_map(|key| workloads.get(key))
                    .filter(|workload| workload.ready >= workload.desired)
                    .count();

                AppSummary {
                    name: app.name.clone(),
                    sync: app.sync.clone(),
                    health: app.health.clone(),
                    ready: format!("{ready}/{}", app.workloads.len()),
                    link: app.links.first().map(|link| link.url.clone()).unwrap_or_default(),
                    deployed_at: app.deployed_at,
                    links: app.links.clone(),
                }
            })
            .collect()
    }

    /// "Is everything OK?": node health, app totals, and the problems worth a look, nodes first,
    /// then workloads, then pods.
    pub fn overview(&self, now: Timestamp) -> Overview {
        let mut overview = Overview {
            updated_at: self.updated_at,
            stale: self.stale,
            argo_available: self.argo_available,
            metrics_available: self.metrics_available,
            nodes: self.nodes.clone(),
            app_totals: BTreeMap::new(),
            needs_attention: Vec::new(),
            problems: Vec::new(),
            problem_total: 0,
            recent_restarts: Vec::new(),
        };
        for summary in self.summaries() {
            *overview.app_totals.entry(snake(&summary.sync)).or_default() += 1;
            *overview.app_totals.entry(snake(&summary.health)).or_default() += 1;
            if summary.needs_attention() {
                overview.needs_attention.push(summary);
            }
        }

        let mut problems = Vec::new();
        for node in &self.nodes {
            let problem = |reason: &str| Problem {
                kind: "node".to_owned(),
                name: node.name.clone(),
                reason: reason.to_owned(),
                ..Problem::default()
            };
            if !node.ready {
                problems.push(problem("NotReady"));
            }
            problems.extend(node.pressure.iter().map(|pressure| problem(pressure)));
        }
        for workload in &self.workloads {
            let problem = |reason: String| Problem {
                kind: "workload".to_owned(),
                namespace: workload.namespace.clone(),
                name: workload.name.clone(),
                app: workload.app.clone(),
                reason,
            };
            if workload.rollout == "stuck" {
                problems.push(problem("rollout stuck".to_owned()));
            } else if workload.desired > 0 && workload.ready < workload.desired {
                problems.push(problem(format!("{}/{} ready", workload.ready, workload.desired)));
            }
            if let Some(restarted_at) = workload.restarted_at
                && now.duration_since(restarted_at) < RECENT_WINDOW
            {
                overview.recent_restarts.push(RecentRestart {
                    app: workload.app.clone(),
                    namespace: workload.namespace.clone(),
                    name: workload.name.clone(),
                    restarted_at,
                });
            }
        }
        for pod in &self.pods {
            if !pod.problem.is_empty() {
                problems.push(Problem {
                    kind: "pod".to_owned(),
                    namespace: pod.namespace.clone(),
                    name: pod.name.clone(),
                    app: pod.app.clone(),
                    reason: pod.problem.clone(),
                });
            }
        }
        overview
            .recent_restarts
            .sort_by_key(|restart| std::cmp::Reverse(restart.restarted_at));
        overview.problem_total = problems.len();
        problems.truncate(MAX_PROBLEMS);
        overview.problems = problems;

        overview
    }
}

/// `OutOfSync` as `out_of_sync`; nothing as `unknown`.
fn snake(value: &str) -> String {
    let mut out = String::new();
    for (index, letter) in value.char_indices() {
        if letter.is_uppercase() && index > 0 {
            out.push('_');
        }
        out.extend(letter.to_lowercase());
    }
    if out.is_empty() {
        "unknown".clone_into(&mut out);
    }

    out
}
