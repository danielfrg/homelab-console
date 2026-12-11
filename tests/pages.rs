//! The page and the probes.

mod common;

use common::{FakeCluster, console, raw};
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_console_is_one_page_that_reads_the_api(app: Application) {
    app.get("/")
        .await
        .assert_ok()
        .assert_see("Homelab Console</title>")
        .assert_inertia()
        .component("Console/Show");
}

#[laravel::test]
async fn the_page_answers_on_any_host(app: Application) {
    // The app keeps its own host rules: only logs, restart and MCP check the host.
    app.get("/").header("host", "192.0.2.10:8080").await.assert_ok();
}

#[laravel::test]
async fn the_probes_answer_whatever_the_cluster_does(app: Application) {
    let cluster = FakeCluster::with(raw());
    *cluster.down.lock().unwrap() = true;
    app.swap(console(&cluster, true));

    for path in ["/healthz", "/readyz"] {
        let response = app.get(path).header("host", "192.0.2.10:8080").await;
        response.assert_ok().assert_header("cache-control", "no-store");
        assert_eq!(response.text(), "ok\n");
    }
}

#[laravel::test]
async fn paths_that_are_gone_or_never_were_are_not_found(app: Application) {
    for path in [
        "/api/docs",
        "/api/openapi.json",
        "/api/openapi.yaml",
        "/assets/app.js",
        "/index.html",
        "/.env",
    ] {
        let response = app.get(path).await;
        response.assert_not_found();
        assert_eq!(response.text(), "404 page not found\n", "{path}");
    }
}

#[laravel::test(app = unnamed)]
async fn the_page_is_titled_when_no_name_is_configured(app: Application) {
    app.get("/")
        .await
        .assert_ok()
        .assert_see(">Homelab Console</title>")
        .assert_dont_see("Laravel");
}

/// The app as it runs without `APP_NAME`, where the framework falls back to its own name.
fn unnamed() -> Application {
    app::testing::configure().with_env("APP_NAME", "Laravel").create()
}
