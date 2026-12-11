//! Links from HTTPRoutes. Go: `internal/apps` (`TestNormalizeRoutes`,
//! `TestConsoleAnnotationPrefix`, `TestCatalogCacheRefreshAndStaleFallback`,
//! `TestCatalogEmptySuccessAndFirstFailure`).

mod common;

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use app::links::{Catalog, Link, Loading, Source, from_routes};
use common::{assert_same, fixture};
use laravel::time::Timestamp;
use serde_json::{Value, json};

fn route(namespace: &str, name: &str, hosts: &[&str], annotations: Value) -> Value {
    json!({
        "apiVersion": "gateway.networking.k8s.io/v1", "kind": "HTTPRoute",
        "metadata": { "namespace": namespace, "name": name, "annotations": annotations },
        "spec": { "hostnames": hosts },
    })
}

fn link(id: &str, name: &str) -> Link {
    Link {
        id: id.to_owned(),
        name: name.to_owned(),
        url: String::new(),
        aliases: Vec::new(),
        description: String::new(),
        group: String::new(),
        icon: String::new(),
    }
}

#[test]
fn routes_become_links_as_before() {
    let routes = fixture("routes.json");

    assert_same(
        &from_routes(routes["items"].as_array().unwrap()),
        &fixture("links.json"),
        "links",
    );
}

#[test]
fn the_console_prefix_wins_over_the_launcher_one() {
    let links = from_routes(&[
        route(
            "apps",
            "new-http",
            &["new.example.test"],
            json!({ "homelab-console/name": "New", "homelab-console/group": "Tools" }),
        ),
        route(
            "apps",
            "both-http",
            &["both.example.test"],
            json!({ "homelab-launcher/name": "Old", "homelab-console/name": "Preferred" }),
        ),
        route(
            "apps",
            "hidden-http",
            &["hidden.example.test"],
            json!({ "homelab-console/enabled": "false" }),
        ),
    ]);

    assert_eq!(links.len(), 2);
    assert_eq!((links[0].name.as_str(), links[0].group.as_str()), ("New", "Tools"));
    assert_eq!(links[1].name, "Preferred");
}

#[test]
fn a_route_whose_hostnames_are_not_text_is_left_out() {
    let mut odd = route("apps", "odd-http", &[], json!({}));
    odd["spec"]["hostnames"] = json!(["ok.example.test", 5]);
    let mut none = route("apps", "none-http", &[], json!({}));
    none["spec"] = json!({});

    assert!(from_routes(&[odd, none]).is_empty());
}

#[derive(Default)]
struct TestSource {
    links: Mutex<Vec<Link>>,
    fail: Mutex<bool>,
    calls: AtomicUsize,
}

impl Source for TestSource {
    fn list(&self) -> Loading<'_> {
        Box::pin(async {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if *self.fail.lock().unwrap() {
                return Err("upstream unavailable".to_owned());
            }
            Ok(self.links.lock().unwrap().clone())
        })
    }
}

static CLOCK: AtomicI64 = AtomicI64::new(0);

fn clock() -> Timestamp {
    Timestamp::from_second(1_800_000_000 + CLOCK.load(Ordering::SeqCst)).unwrap()
}

#[tokio::test]
async fn the_catalog_caches_refreshes_and_falls_back_to_a_stale_list() {
    let source = Arc::new(TestSource::default());
    *source.links.lock().unwrap() = vec![link("default/calendar-http", "Calendar")];
    let catalog = Catalog::new(source.clone()).with_clock(clock);
    let start = clock();

    let first = catalog.snapshot(false).await.unwrap();
    assert_eq!((first.apps.len(), first.stale, first.updated_at), (1, false, start));

    let cached = catalog.snapshot(false).await.unwrap();
    assert_eq!(source.calls.load(Ordering::SeqCst), 1);
    assert_eq!(cached.apps[0].name, "Calendar");

    *source.fail.lock().unwrap() = true;
    let stale = catalog.snapshot(true).await.unwrap();
    assert_eq!(source.calls.load(Ordering::SeqCst), 2);
    assert!(stale.stale);
    assert_eq!((stale.updated_at, stale.apps[0].name.as_str()), (start, "Calendar"));

    CLOCK.store(31, Ordering::SeqCst);
    let expired = catalog.snapshot(false).await.unwrap();
    assert_eq!(source.calls.load(Ordering::SeqCst), 3);
    assert!(expired.stale);

    *source.fail.lock().unwrap() = false;
    *source.links.lock().unwrap() = vec![link("default/files-http", "Files")];
    let recovered = catalog.snapshot(true).await.unwrap();
    assert_eq!(source.calls.load(Ordering::SeqCst), 4);
    assert!(!recovered.stale);
    assert_eq!(
        (recovered.apps[0].name.as_str(), recovered.updated_at),
        ("Files", clock())
    );
}

#[tokio::test]
async fn an_empty_list_is_a_success_and_a_first_failure_is_an_error() {
    let source = Arc::new(TestSource::default());
    let catalog = Catalog::new(source.clone());

    let empty = catalog.snapshot(false).await.unwrap();
    assert!(empty.apps.is_empty() && !empty.stale);

    *source.fail.lock().unwrap() = true;
    let stale = catalog.snapshot(true).await.unwrap();
    assert!(stale.apps.is_empty() && stale.stale);

    assert!(Catalog::new(source).snapshot(false).await.is_err());
}
