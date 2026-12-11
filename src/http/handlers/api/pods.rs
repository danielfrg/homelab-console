use laravel::prelude::*;
use serde_json::json;

use super::{Query, answer, refused};
use crate::cluster::{Console, filter_pods};

/// The cluster's pods, filtered by app, namespace, node or problems only.
pub async fn index(console: Inject<Console>, request: Request) -> Response {
    let mut query = Query::of(&request);
    let problems_only = query.flag("problems_only");
    let (app, namespace, node) = (query.text("app"), query.text("namespace"), query.text("node"));
    if let Some(refusal) = query.refusal() {
        return refusal;
    }
    let snapshot = match console.snapshot(false).await {
        Ok(snapshot) => snapshot,
        Err(error) => return refused(error),
    };
    let pods = filter_pods(&snapshot.pods, &app, &namespace, &node, problems_only);

    answer(&json!({ "pods": pods, "updated_at": snapshot.updated_at, "stale": snapshot.stale }))
}
