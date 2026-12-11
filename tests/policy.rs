//! The rules the recordings do not reach. Go: `internal/mcp/http_test.go`
//! (`TestHTTPPolicy`, `TestPolicyMethodsAndBodyLimit`, `TestMalformedAuthoritiesAndOrigins`) and
//! `cmd/homelab-console` (`TestRestartEnabled`).

mod common;

use app::config::console::Settings;
use app::http::middleware::parse_allowed_hosts;
use common::{FakeCluster, console, raw};
use laravel::testing::prelude::*;

fn settings(restart_enabled: &str, hosts: &str) -> Settings {
    Settings {
        mcp_allowed_hosts: hosts.to_owned(),
        restart_enabled: restart_enabled.to_owned(),
        node_role_label: String::new(),
        kubeconfig: String::new(),
    }
}

#[test]
fn allowed_hosts_are_exact_names_or_addresses() {
    for value in ["https://example.net", "*.example.net", "bad:8080", "a,,b"] {
        assert!(parse_allowed_hosts(value).is_err(), "{value}");
    }
    assert_eq!(
        parse_allowed_hosts("example.net, [::1]").unwrap(),
        ["example.net", "::1"]
    );
    assert!(parse_allowed_hosts("  ").unwrap().is_empty());
}

#[test]
fn only_an_explicit_false_turns_restart_off() {
    for value in ["", "true", "1", "yes", "0", "off"] {
        assert!(settings(value, "").restarts(), "{value:?}");
    }
    for value in ["false", " FALSE ", "False"] {
        assert!(!settings(value, "").restarts(), "{value:?}");
    }
}

#[test]
fn localhost_is_always_an_allowed_host() {
    let settings = settings("true", "apps.example.net, [2001:db8::1]");

    for host in [
        "localhost",
        "LOCALHOST",
        "127.0.0.1",
        "::1",
        "[::1]",
        "apps.example.net",
        "2001:db8::1",
    ] {
        assert!(settings.allows_host(host), "{host}");
    }
    for host in ["example.net", "evil.apps.example.net", ""] {
        assert!(!settings.allows_host(host), "{host}");
    }
}

#[laravel::test]
async fn an_mcp_request_over_a_megabyte_is_refused(app: Application) {
    app.swap(console(&FakeCluster::with(raw()), true));

    app.post("/mcp")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(" ".repeat((1 << 20) + 1))
        .await
        .assert_status(413)
        .assert_header("cache-control", "no-store")
        .assert_see("request body exceeds 1048576 bytes");
}

#[laravel::test(app = misconfigured)]
#[should_panic]
async fn hosts_that_are_not_exact_names_stop_the_app_from_starting(app: Application) {
    app.get("/healthz").await.assert_ok();
}

fn misconfigured() -> Application {
    app::testing::configure()
        .with_env("HOMELAB_CONSOLE_MCP_ALLOWED_HOSTS", "https://apps.example.net")
        .create()
}

#[laravel::test(app = unreachable)]
#[should_panic]
async fn no_way_to_reach_a_cluster_stops_the_app_from_starting(app: Application) {
    app.get("/healthz").await.assert_ok();
}

fn unreachable() -> Application {
    app::testing::configure()
        .with_env("HOMELAB_CONSOLE_KUBECONFIG", "/nonexistent/kubeconfig")
        .create()
}
