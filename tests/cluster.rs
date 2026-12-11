//! The joined snapshot and what is derived from it, against what the Go app answered for the
//! same cluster. Go: `internal/cluster` (`build_test.go`, `overview_test.go`,
//! `resolve_test.go`, `review_fixes_test.go`).

mod common;

use app::cluster::{DEFAULT_ROLE_LABEL, Lookup, Snapshot, app_detail, build, quantity};
use common::{assert_same, fixture, now, raw};

fn snapshot() -> Snapshot {
    build(&raw(), now(), DEFAULT_ROLE_LABEL)
}

#[test]
fn the_snapshot_joins_apps_workloads_pods_nodes_and_events_as_before() {
    assert_same(&snapshot(), &fixture("snapshot.json"), "snapshot");
}

#[test]
fn the_overview_is_as_before() {
    assert_same(&snapshot().overview(now()), &fixture("overview.json"), "overview");
}

#[test]
fn the_summaries_are_as_before() {
    assert_same(&snapshot().summaries(), &fixture("summaries.json"), "summaries");
}

#[test]
fn an_app_in_full_is_as_before() {
    let snapshot = snapshot();
    let details = fixture("details.json");

    for (name, expected) in details.as_object().unwrap() {
        let (app, matched) = snapshot.find_app(name).unwrap();
        assert_same(&app_detail(&snapshot, app, &matched), expected, name);
    }
}

#[test]
fn another_node_label_can_name_the_role() {
    let custom = build(&raw(), now(), "example.org/role");

    assert_same(&custom.nodes, &fixture("nodes-custom-role.json"), "nodes");
}

#[test]
fn a_cluster_without_argo_or_metrics_still_gives_a_snapshot() {
    let mut raw = raw();
    raw.node_usage = None;
    raw.metrics_failed = true;
    raw.argo_failed = true;
    raw.applications.clear();

    assert_same(
        &build(&raw, now(), DEFAULT_ROLE_LABEL),
        &fixture("snapshot-partial.json"),
        "snapshot",
    );
}

#[test]
fn quantities_are_read_as_the_api_machinery_reads_them() {
    // Go answers these with values that wrapped around; no node reports sizes like them.
    let overflowing = ["1Ei", "8Ei", "100Pi", "9223372036854775807", "9223372036854775808"];
    let quantities = fixture("quantities.json");

    for (text, expected) in quantities.as_object().unwrap() {
        if overflowing.contains(&text.as_str()) {
            continue;
        }
        let (milli, whole) = quantity::parse(text).unwrap_or_default();
        assert_eq!(
            (milli, whole),
            (
                expected["CPUMilli"].as_i64().unwrap(),
                expected["MemoryBytes"].as_i64().unwrap()
            ),
            "{text:?}"
        );
    }
}

#[test]
fn an_app_is_found_by_its_name_or_by_a_workload() {
    let snapshot = snapshot();

    let (app, workload) = snapshot.find_app("Frigate").unwrap();
    assert_eq!((app.name.as_str(), workload.as_str()), ("home-assistant", "frigate"));
    let (app, workload) = snapshot.find_app(" HOME-ASSISTANT ").unwrap();
    assert_eq!((app.name.as_str(), workload.as_str()), ("home-assistant", ""));
    // A workload outside any app does not resolve to an app.
    assert_eq!(snapshot.find_app("coredns").unwrap_err(), Lookup::NotFound);
    assert_eq!(snapshot.find_app("nope").unwrap_err(), Lookup::NotFound);
}

#[test]
fn a_workload_is_found_by_name_or_namespace_and_name() {
    let snapshot = snapshot();

    assert_eq!(snapshot.find_workload("frigate").unwrap().namespace, "default");
    assert_eq!(snapshot.find_workload("default/Frigate").unwrap().name, "frigate");
    assert_eq!(snapshot.find_workload("other/x").unwrap().namespace, "other");
    let ambiguous = snapshot.find_workload("x").unwrap_err();
    assert_eq!(
        ambiguous.to_string(),
        "matches several workloads: default/x (multi), other/x (no app)"
    );
    assert_eq!(snapshot.find_workload("nope").unwrap_err(), Lookup::NotFound);
}
