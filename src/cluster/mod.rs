//! Argo CD apps, workloads, pods and nodes read into a compact snapshot for the console and the
//! agent tools, and guarded restarts.

mod build;
mod console;
mod detail;
mod inventory;
pub mod kube;
mod overview;
pub mod quantity;
mod resolve;
mod selector;
mod types;

use laravel::time::Timestamp;

pub use build::{DEFAULT_ROLE_LABEL, build};
pub use console::{
    Cluster, Console, Error, LogError, LogOptions, LogsRequest, LogsResult, Operation, RestartRequest, RestartResult,
    RestartedWorkload,
};
pub use detail::{AppDetail, WorkloadDetail, app_detail, app_haystack, filter_pods};
pub use inventory::{Inventory, Reader, Reading};
pub use overview::{AppSummary, Overview, Problem, RecentRestart};
pub use resolve::Lookup;
pub use types::{App, Event, Link, Node, NodeUsage, Pod, Raw, Snapshot, Termination, Workload};

/// The time Kubernetes means by "never": year one.
pub(crate) fn zero_time() -> Timestamp {
    Timestamp::from_second(-62_135_596_800).unwrap_or(Timestamp::UNIX_EPOCH)
}
