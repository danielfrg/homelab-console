use laravel::prelude::*;
use serde_json::json;

use super::{Query, answer, problem, refused};
use crate::cluster::{AppSummary, Console, Lookup, app_detail};

/// The Argo CD apps, by name; `status=problems` keeps the ones that are not synced and healthy.
pub async fn index(console: Inject<Console>, request: Request) -> Response {
    let mut query = Query::of(&request);
    let status = query.choice("status", &["all", "problems"]);
    let search = query.text("query").trim().to_lowercase();
    if let Some(refusal) = query.refusal() {
        return refusal;
    }
    let snapshot = match console.snapshot(false).await {
        Ok(snapshot) => snapshot,
        Err(error) => return refused(error),
    };
    let apps: Vec<AppSummary> = snapshot
        .summaries()
        .into_iter()
        .filter(|summary| status != "problems" || summary.needs_attention())
        .filter(|summary| search.is_empty() || summary.name.to_lowercase().contains(&search))
        .collect();

    answer(&json!({ "apps": apps, "updated_at": snapshot.updated_at, "stale": snapshot.stale }))
}

/// One app with its workloads and pods; a workload's name finds the app that owns it.
pub async fn show(Params(name): Params<String>, console: Inject<Console>) -> Response {
    let snapshot = match console.snapshot(false).await {
        Ok(snapshot) => snapshot,
        Err(error) => return refused(error),
    };

    match snapshot.find_app(&name) {
        Ok((app, matched)) => answer(&app_detail(&snapshot, app, &matched)),
        Err(Lookup::NotFound) => problem(StatusCode::NOT_FOUND, "Not found"),
        Err(ambiguous) => problem(StatusCode::BAD_REQUEST, &ambiguous.to_string()),
    }
}
