use super::types::{App, Snapshot, Workload};

/// Why a name did not resolve to one thing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Lookup {
    #[error("not found")]
    NotFound,
    /// Every workload a bare name matched, as `namespace/name (app)`.
    #[error("matches several workloads: {}", .0.join(", "))]
    Ambiguous(Vec<String>),
}

impl Snapshot {
    /// An Argo app by name, or the app owning a uniquely named workload. The second result
    /// names that workload, or is empty.
    pub fn find_app(&self, name: &str) -> Result<(&App, String), Lookup> {
        let name = name.trim().to_lowercase();
        if let Some(app) = self.apps.iter().find(|app| app.name.to_lowercase() == name) {
            return Ok((app, String::new()));
        }
        let workload = self.find_workload(&name)?;

        self.apps
            .iter()
            .find(|app| app.name == workload.app)
            .map(|app| (app, workload.name.clone()))
            .ok_or(Lookup::NotFound)
    }

    /// A workload by `name` or `namespace/name`, whatever the case.
    pub fn find_workload(&self, reference: &str) -> Result<&Workload, Lookup> {
        let reference = reference.trim().to_lowercase();
        let (namespace, name) = reference.split_once('/').unwrap_or(("", &reference));
        let matches: Vec<&Workload> = self
            .workloads
            .iter()
            .filter(|workload| {
                workload.name.to_lowercase() == name
                    && (namespace.is_empty() || workload.namespace.to_lowercase() == namespace)
            })
            .collect();
        match matches.as_slice() {
            [] => Err(Lookup::NotFound),
            [workload] => Ok(workload),
            several => {
                let mut candidates: Vec<String> = several
                    .iter()
                    .map(|workload| {
                        let app = if workload.app.is_empty() {
                            "no app"
                        } else {
                            &workload.app
                        };
                        format!("{}/{} ({app})", workload.namespace, workload.name)
                    })
                    .collect();
                candidates.sort();
                Err(Lookup::Ambiguous(candidates))
            }
        }
    }
}
