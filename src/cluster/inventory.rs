use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use laravel::time::{SignedDuration, Timestamp};
use tokio::sync::Mutex;

use super::build::{DEFAULT_ROLE_LABEL, build};
use super::types::{Raw, Snapshot};
use crate::links::Catalog;

const SNAPSHOT_TTL: SignedDuration = SignedDuration::from_secs(15);
/// Twice the time one request to the cluster may take.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

pub type Reading<'a> = Pin<Box<dyn Future<Output = Result<Raw, String>> + Send + 'a>>;
pub(super) type Clock = Arc<dyn Fn() -> Timestamp + Send + Sync>;

/// Reads the cluster's state. Workloads, pods and nodes are required; Argo CD and metrics that
/// cannot be read are recorded in [`Raw`] and do not fail the read.
pub trait Reader: Send + Sync {
    fn read(&self) -> Reading<'_>;
}

#[derive(Default)]
struct State {
    cached: Option<Snapshot>,
    fresh: bool,
}

/// The joined snapshot, read one caller at a time and kept for fifteen seconds. After a failed
/// refresh the last good snapshot is served, marked stale.
pub struct Inventory {
    reader: Arc<dyn Reader>,
    links: Option<Arc<Catalog>>,
    state: Mutex<State>,
    now: Clock,
    role_label: String,
}

impl Inventory {
    pub fn new(reader: Arc<dyn Reader>, links: Option<Arc<Catalog>>) -> Self {
        Self {
            reader,
            links,
            state: Mutex::new(State::default()),
            now: Arc::new(Timestamp::now),
            role_label: DEFAULT_ROLE_LABEL.to_owned(),
        }
    }

    /// The node label read for each node's role. An empty key keeps the default.
    #[must_use]
    pub fn with_role_label(mut self, key: &str) -> Self {
        if !key.is_empty() {
            key.clone_into(&mut self.role_label);
        }
        self
    }

    #[must_use]
    pub fn with_clock(mut self, now: impl Fn() -> Timestamp + Send + Sync + 'static) -> Self {
        self.now = Arc::new(now);
        self
    }

    /// The snapshot; `refresh` skips the cache. An error only when no snapshot was ever read.
    pub async fn snapshot(&self, refresh: bool) -> Result<Snapshot, String> {
        let mut state = self.state.lock().await;
        if !refresh
            && state.fresh
            && let Some(cached) = &state.cached
            && (self.now)().duration_since(cached.updated_at) < SNAPSHOT_TTL
        {
            return Ok(cached.clone());
        }
        let read = tokio::time::timeout(READ_TIMEOUT, async {
            let mut raw = self.reader.read().await?;
            if let Some(links) = &self.links
                && let Ok(links) = links.snapshot(refresh).await
            {
                raw.links = links.apps;
            }
            Ok(raw)
        })
        .await
        .unwrap_or_else(|_| Err("reading the cluster timed out".to_owned()));
        match read {
            Ok(raw) => {
                let snapshot = build(&raw, (self.now)(), &self.role_label);
                state.cached = Some(snapshot.clone());
                state.fresh = true;
                Ok(snapshot)
            }
            Err(error) => match state.cached.as_mut() {
                Some(cached) => {
                    cached.stale = true;
                    Ok(cached.clone())
                }
                None => Err(error),
            },
        }
    }

    /// Makes the next read go to the cluster; used after a restart.
    pub async fn invalidate(&self) {
        self.state.lock().await.fresh = false;
    }
}
