use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use laravel::time::{SignedDuration, Timestamp};
use serde::Serialize;
use tokio::sync::Mutex;

use super::Link;

const CACHE_TTL: SignedDuration = SignedDuration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

pub type Loading<'a> = Pin<Box<dyn Future<Output = Result<Vec<Link>, String>> + Send + 'a>>;

/// Where links come from: the cluster's HTTPRoutes.
pub trait Source: Send + Sync {
    fn list(&self) -> Loading<'_>;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    pub apps: Vec<Link>,
    /// Time of the last successful discovery.
    #[serde(rename = "updatedAt")]
    pub updated_at: Timestamp,
    /// Last successful discovery retained after a refresh failure.
    pub stale: bool,
}

/// The links, read one caller at a time and kept for thirty seconds. After a failed refresh the
/// last successful list is served, marked stale. It starts no background work.
pub struct Catalog {
    source: Arc<dyn Source>,
    cached: Mutex<Option<Snapshot>>,
    now: fn() -> Timestamp,
}

impl Catalog {
    pub fn new(source: Arc<dyn Source>) -> Self {
        Self {
            source,
            cached: Mutex::new(None),
            now: Timestamp::now,
        }
    }

    #[must_use]
    pub fn with_clock(mut self, now: fn() -> Timestamp) -> Self {
        self.now = now;
        self
    }

    /// The links; `refresh` skips the cache. An error only when no list was ever read.
    pub async fn snapshot(&self, refresh: bool) -> Result<Snapshot, String> {
        let mut cached = self.cached.lock().await;
        if !refresh
            && let Some(snapshot) = cached.as_ref()
            && (self.now)().duration_since(snapshot.updated_at) < CACHE_TTL
        {
            return Ok(snapshot.clone());
        }
        let discovered = tokio::time::timeout(REQUEST_TIMEOUT, self.source.list())
            .await
            .unwrap_or_else(|_| Err("the request timed out".to_owned()));
        match (discovered, cached.as_mut()) {
            (Ok(apps), _) => {
                let snapshot = Snapshot {
                    apps,
                    updated_at: (self.now)(),
                    stale: false,
                };
                *cached = Some(snapshot.clone());
                Ok(snapshot)
            }
            (Err(_), Some(snapshot)) => {
                snapshot.stale = true;
                Ok(snapshot.clone())
            }
            (Err(error), None) => Err(error),
        }
    }
}
