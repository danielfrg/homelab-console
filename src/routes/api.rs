use laravel::prelude::*;

use crate::http::handlers::api::{apps, config, links, logs, overview, pods, restart};
use crate::http::middleware::{allowed_host, same_origin_write};
use crate::http::text;

/// The JSON API and the probes: no session. Logs and restart only answer the allowed hosts, and
/// restart only its own pages.
pub fn routes(route: &mut Router) {
    route.get("/healthz", probe);
    route.get("/readyz", probe);

    route.prefix("/api").group(|route| {
        route.get("/links", links::index);
        route.get("/config", config::show);
        route.get("/overview", overview::show);
        route.get("/apps", apps::index);
        route.get("/apps/{name}", apps::show);
        route.get("/pods", pods::index);
        route.get("/logs", logs::show).middleware(allowed_host);
        route
            .post("/restart", restart::store)
            .middleware(same_origin_write)
            .middleware(allowed_host);
    });
}

/// The probes answer for the HTTP service alone, whatever the state of the cluster.
async fn probe() -> Response {
    text(StatusCode::OK, "ok").with_header("cache-control", "no-store")
}
