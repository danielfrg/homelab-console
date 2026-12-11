//! Logs, guarded restarts and the cached snapshot. Go: `internal/cluster` (`console_test.go`,
//! `review_fixes_test.go`, `inventory_test.go`).

mod common;

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use app::cluster::{Cluster, Console, Error, Inventory, LogError, LogsRequest, Reader, RestartRequest};
use app::links::{Catalog, Link, Loading, Source};
use common::{FakeCluster, console, fixture, now, raw};
use laravel::time::{SignedDuration, Timestamp};

fn logs(workload: &str, pod: &str) -> LogsRequest {
    LogsRequest {
        workload: workload.to_owned(),
        pod: pod.to_owned(),
        ..LogsRequest::default()
    }
}

fn restart(workload: &str, app: &str) -> RestartRequest {
    RestartRequest {
        workload: workload.to_owned(),
        app: app.to_owned(),
        ..RestartRequest::default()
    }
}

fn message<T: std::fmt::Debug>(result: Result<T, Error>) -> String {
    match result {
        Err(Error::User(message)) => message,
        other => panic!("expected a message for the user, got {other:?}"),
    }
}

#[tokio::test]
async fn logs_default_to_the_newest_pod_and_a_hundred_lines() {
    let cluster = FakeCluster::with(raw());
    let console = console(&cluster, true);

    let result = console.logs(&logs("grafana", "")).await.unwrap();
    assert_eq!(
        (result.pod.as_str(), result.container.as_str(), result.truncated),
        ("grafana-6d4f-abc", "grafana", false)
    );
    assert_eq!(result.other_pods, ["grafana-1a2b-xyz"]);
    let (pod, options) = cluster.log_requests.lock().unwrap().last().cloned().unwrap();
    assert_eq!(pod, "monitoring/grafana-6d4f-abc");
    assert_eq!(
        (options.tail_lines, options.previous, options.container.as_str()),
        (100, false, "grafana")
    );

    assert_eq!(
        message(
            console
                .logs(&LogsRequest {
                    lines: 501,
                    ..logs("", "frigate-abc")
                })
                .await
        ),
        "lines must be 1 to 500"
    );
    assert_eq!(message(console.logs(&logs("", "")).await), "pass workload or pod");
    assert_eq!(message(console.logs(&logs("", "nope")).await), "no pod named nope");
}

#[tokio::test]
async fn logs_are_cut_at_sixty_four_kibibytes() {
    let cluster = FakeCluster::with(raw());
    *cluster.log_answer.lock().unwrap() = Some(Ok(vec![b'x'; 70_000]));
    let console = console(&cluster, true);

    let result = console
        .logs(&LogsRequest {
            lines: 500,
            ..logs("", "default/frigate-abc")
        })
        .await
        .unwrap();

    assert_eq!((result.text.len(), result.truncated), (65_536, true));
    assert_eq!(cluster.log_requests.lock().unwrap()[0].1.tail_lines, 500);
}

#[tokio::test]
async fn previous_logs_are_per_container() {
    let cluster = FakeCluster::with(raw());
    let console = console(&cluster, true);
    let previous = |pod: &str, container: &str| LogsRequest {
        container: container.to_owned(),
        previous: true,
        ..logs("", pod)
    };

    // Only the sidecar of this pod has a previous instance worth reading.
    assert!(message(console.logs(&previous("frigate-abc", "frigate")).await).contains("no previous container logs"));
    assert!(console.logs(&previous("restarted", "sidecar")).await.is_ok());
    assert!(cluster.log_requests.lock().unwrap().last().unwrap().1.previous);

    // The API server can still say there is none.
    *cluster.log_answer.lock().unwrap() = Some(Err(LogError::BadRequest));
    assert!(message(console.logs(&previous("restarted", "sidecar")).await).contains("no previous container logs"));
    // Any other failure is not the user's to read.
    *cluster.log_answer.lock().unwrap() = Some(Err(LogError::Other("secret detail".to_owned())));
    assert_eq!(
        console.logs(&previous("restarted", "sidecar")).await,
        Err(Error::Unavailable)
    );
}

#[tokio::test]
async fn a_restart_sets_the_annotation_records_an_event_and_reads_again() {
    let cluster = FakeCluster::with(raw());
    let console = console(&cluster, true);

    let result = console
        .restart(&RestartRequest {
            reason: "cameras frozen".to_owned(),
            source: "mcp".to_owned(),
            ..restart("frigate", "")
        })
        .await
        .unwrap();

    assert_eq!(result.restarted.len(), 1);
    assert_eq!(result.restarted[0].name, "frigate");
    assert_eq!(result.message, "Rollout started; check get_app for progress.");
    assert_eq!(
        *cluster.restarts.lock().unwrap(),
        ["Deployment default/frigate 2026-10-28T12:00:00Z"]
    );
    assert_eq!(
        *cluster.events.lock().unwrap(),
        ["default/frigate: Restarted by homelab-console via mcp: cameras frozen"]
    );
    // The next read goes to the cluster, not the cache.
    let reads = *cluster.reads.lock().unwrap();
    console.snapshot(false).await.unwrap();
    assert_eq!(*cluster.reads.lock().unwrap(), reads + 1);
}

#[tokio::test]
async fn a_workload_named_like_its_app_restarts_alone() {
    let cluster = FakeCluster::with(raw());
    let console = console(&cluster, true);

    console.restart(&restart("home-assistant", "")).await.unwrap();

    assert_eq!(
        *cluster.restarts.lock().unwrap(),
        ["Deployment default/home-assistant 2026-10-28T12:00:00Z"]
    );
    assert_eq!(
        *cluster.events.lock().unwrap(),
        ["default/home-assistant: Restarted by homelab-console via api"]
    );
}

#[tokio::test]
async fn restarts_that_are_refused() {
    let cluster = FakeCluster::with(raw());
    let console = console(&cluster, true);

    for request in [
        restart("vault", ""),
        restart("coredns", ""),
        restart("plex", ""),
        restart("", "vault"),
        restart("", ""),
        restart("frigate", "home-assistant"),
        restart("nope", ""),
        restart("", "nope"),
    ] {
        assert!(!message(console.restart(&request).await).is_empty());
    }
    assert!(cluster.restarts.lock().unwrap().is_empty());

    let off = common::console(&cluster, false);
    assert_eq!(
        message(off.restart(&restart("frigate", "")).await),
        "restart is disabled"
    );
    assert!(!off.restart_enabled() && console.restart_enabled());
}

#[tokio::test]
async fn a_crashing_workload_can_be_restarted() {
    let cluster = FakeCluster::with(raw());

    assert!(console(&cluster, true).restart(&restart("sonarr", "")).await.is_ok());
}

static CLOCK: AtomicI64 = AtomicI64::new(0);

fn moving_clock() -> Timestamp {
    now() + SignedDuration::from_mins(CLOCK.load(Ordering::SeqCst))
}

#[tokio::test]
async fn a_workload_restarts_at_most_three_times_an_hour() {
    let cluster = FakeCluster::with(raw());
    let inventory = Inventory::new(cluster.clone() as Arc<dyn Reader>, None).with_clock(moving_clock);
    let console = Console::new(inventory, cluster.clone() as Arc<dyn Cluster>, true).with_clock(moving_clock);

    for _ in 0..3 {
        console.restart(&restart("frigate", "")).await.unwrap();
        CLOCK.fetch_add(1, Ordering::SeqCst);
    }
    assert!(message(console.restart(&restart("frigate", "")).await).contains("3 times in the last hour"));
    CLOCK.fetch_add(61, Ordering::SeqCst);
    assert!(console.restart(&restart("frigate", "")).await.is_ok());
}

#[tokio::test]
async fn a_failed_restart_says_what_did_restart() {
    let cluster = FakeCluster::with(raw());
    *cluster.refuse_restart_of.lock().unwrap() = Some("default/home-assistant".to_owned());
    let console = console(&cluster, true);

    let told = message(console.restart(&restart("", "home-assistant")).await);

    assert_eq!(
        told,
        "restarted default/frigate; could not restart default/home-assistant: the Kubernetes API refused the change; check get_app before retrying"
    );
    assert_eq!(cluster.restarts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn nothing_restarts_on_stale_data() {
    let cluster = FakeCluster::with(raw());
    let console = console(&cluster, true);
    console.snapshot(false).await.unwrap();
    *cluster.down.lock().unwrap() = true;

    assert!(message(console.restart(&restart("frigate", "")).await).contains("stale"));
    assert!(cluster.restarts.lock().unwrap().is_empty());
}

struct Links(Mutex<Result<Vec<Link>, String>>);

impl Source for Links {
    fn list(&self) -> Loading<'_> {
        Box::pin(async { self.0.lock().unwrap().clone() })
    }
}

static INVENTORY_CLOCK: AtomicI64 = AtomicI64::new(0);

fn inventory_clock() -> Timestamp {
    now() + SignedDuration::from_secs(INVENTORY_CLOCK.load(Ordering::SeqCst))
}

#[tokio::test]
async fn the_snapshot_is_cached_goes_stale_and_can_be_invalidated() {
    let mut without_links = raw();
    without_links.links.clear();
    let cluster = FakeCluster::with(without_links);
    let recorded: Vec<Link> = serde_json::from_value(fixture("raw.json")["Links"].clone()).unwrap();
    let links = Arc::new(Catalog::new(Arc::new(Links(Mutex::new(Ok(recorded))))));
    let inventory = Inventory::new(cluster.clone() as Arc<dyn Reader>, Some(links)).with_clock(inventory_clock);
    let reads = || *cluster.reads.lock().unwrap();

    let first = inventory.snapshot(false).await.unwrap();
    assert_eq!((reads(), first.stale), (1, false));
    // The links are joined into the apps that own their routes.
    assert_eq!(first.find_app("home-assistant").unwrap().0.links.len(), 1);

    INVENTORY_CLOCK.store(10, Ordering::SeqCst);
    inventory.snapshot(false).await.unwrap();
    assert_eq!(reads(), 1, "a read within fifteen seconds is served from the cache");

    INVENTORY_CLOCK.store(20, Ordering::SeqCst);
    *cluster.down.lock().unwrap() = true;
    let stale = inventory.snapshot(false).await.unwrap();
    assert_eq!((reads(), stale.stale, stale.apps.is_empty()), (2, true, false));

    *cluster.down.lock().unwrap() = false;
    inventory.invalidate().await;
    assert!(!inventory.snapshot(false).await.unwrap().stale);
    assert_eq!(reads(), 3, "invalidating forces a fresh read");
    inventory.snapshot(true).await.unwrap();
    assert_eq!(reads(), 4, "a refresh forces a read");
}

#[tokio::test]
async fn a_first_read_that_fails_is_an_error_and_missing_links_are_not() {
    let down = FakeCluster::with(raw());
    *down.down.lock().unwrap() = true;
    assert!(
        Inventory::new(down as Arc<dyn Reader>, None)
            .snapshot(false)
            .await
            .is_err()
    );

    let cluster = FakeCluster::with(raw());
    let no_links = Arc::new(Catalog::new(Arc::new(Links(Mutex::new(Err("routes down".to_owned()))))));
    let snapshot = Inventory::new(cluster as Arc<dyn Reader>, Some(no_links))
        .snapshot(false)
        .await
        .unwrap();
    assert!(!snapshot.apps.is_empty());
}
