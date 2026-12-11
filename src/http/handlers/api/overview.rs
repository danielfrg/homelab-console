use laravel::prelude::*;
use laravel::time::Timestamp;

use super::{answer, refused};
use crate::cluster::Console;

/// Cluster health at a glance.
pub async fn show(console: Inject<Console>) -> Response {
    match console.snapshot(false).await {
        Ok(snapshot) => answer(&snapshot.overview(Timestamp::now())),
        Err(error) => refused(error),
    }
}
