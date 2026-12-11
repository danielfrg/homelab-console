//! The files under `tests/fixtures/go` were written by the Go app this one replaces: what it
//! read from a cluster (`raw.json`, `routes.json`) and what it answered. See the commit that
//! added them for the code that wrote them.
#![allow(dead_code)]

use std::collections::BTreeMap;

use app::cluster::{NodeUsage, Raw};
use laravel::time::Timestamp;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// The moment the recorded cluster was looked at.
pub fn now() -> Timestamp {
    "2026-10-28T12:00:00Z".parse().unwrap()
}

pub fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/go/{name}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"));

    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{path}: {error}"))
}

fn field<T: DeserializeOwned + Default>(raw: &Value, name: &str) -> T {
    match &raw[name] {
        Value::Null => T::default(),
        value => serde_json::from_value(value.clone()).unwrap_or_else(|error| panic!("{name}: {error}")),
    }
}

/// The recorded cluster state.
pub fn raw() -> Raw {
    let raw = fixture("raw.json");
    let usage = match &raw["NodeUsage"] {
        Value::Null => None,
        Value::Object(nodes) => Some(
            nodes
                .iter()
                .map(|(name, usage)| {
                    let usage = NodeUsage {
                        cpu_milli: usage["CPUMilli"].as_i64().unwrap(),
                        memory_bytes: usage["MemoryBytes"].as_i64().unwrap(),
                    };
                    (name.clone(), usage)
                })
                .collect::<BTreeMap<_, _>>(),
        ),
        other => panic!("NodeUsage: {other}"),
    };

    Raw {
        applications: field(&raw, "Applications"),
        deployments: field(&raw, "Deployments"),
        stateful_sets: field(&raw, "StatefulSets"),
        pods: field(&raw, "Pods"),
        nodes: field(&raw, "Nodes"),
        events: field(&raw, "Events"),
        node_usage: usage,
        links: field(&raw, "Links"),
        argo_failed: !raw["ArgoErr"].is_null(),
        metrics_failed: !raw["MetricsErr"].is_null(),
    }
}

/// JSON with every number as a float and no difference between `1` and `1.0`, which is how a
/// client reads it.
pub fn normal(value: &Value) -> Value {
    match value {
        Value::Number(number) => serde_json::json!(number.as_f64()),
        Value::Array(items) => Value::Array(items.iter().map(normal).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), normal(value))).collect()),
        other => other.clone(),
    }
}

/// Asserts that a value serializes to the JSON the Go app wrote, naming the first difference.
#[track_caller]
pub fn assert_same(actual: &impl Serialize, expected: &Value, what: &str) {
    let actual = normal(&serde_json::to_value(actual).unwrap());
    let expected = normal(expected);
    if let Some(difference) = first_difference(&actual, &expected, "") {
        panic!("{what}: {difference}");
    }
}

pub fn first_difference(actual: &Value, expected: &Value, path: &str) -> Option<String> {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => {
            for key in actual.keys().chain(expected.keys()) {
                let here = format!("{path}.{key}");
                match (actual.get(key), expected.get(key)) {
                    (Some(actual), Some(expected)) => {
                        if let Some(difference) = first_difference(actual, expected, &here) {
                            return Some(difference);
                        }
                    }
                    (Some(actual), None) => return Some(format!("{here} is {actual}, expected nothing")),
                    (None, Some(expected)) => return Some(format!("{here} is missing, expected {expected}")),
                    (None, None) => {}
                }
            }
            None
        }
        (Value::Array(actual), Value::Array(expected)) => {
            if actual.len() != expected.len() {
                return Some(format!(
                    "{path} has {} items, expected {}: {} vs {}",
                    actual.len(),
                    expected.len(),
                    Value::Array(actual.clone()),
                    Value::Array(expected.clone())
                ));
            }
            actual
                .iter()
                .zip(expected)
                .enumerate()
                .find_map(|(index, (actual, expected))| first_difference(actual, expected, &format!("{path}[{index}]")))
        }
        (actual, expected) if actual == expected => None,
        (actual, expected) => Some(format!("{path} is {actual}, expected {expected}")),
    }
}

// A cluster that holds the recorded state, for the console to run over.

use std::sync::{Arc, Mutex};

use app::cluster::{Cluster, Console, Inventory, LogError, LogOptions, Operation, Reader, Reading, Workload};
use app::links::{Catalog, Link, Loading, Source};

#[derive(Default)]
pub struct FakeCluster {
    pub raw: Mutex<Raw>,
    /// Reading the cluster fails.
    pub down: Mutex<bool>,
    pub reads: Mutex<usize>,
    /// Every restart the cluster was asked for, as `Kind namespace/name stamp`.
    pub restarts: Mutex<Vec<String>>,
    /// Every restart recorded as an event, as `namespace/name: message`.
    pub events: Mutex<Vec<String>>,
    /// Every log request, as `namespace/pod` and its options.
    pub log_requests: Mutex<Vec<(String, LogOptions)>>,
    /// What the logs answer instead of the default text.
    pub log_answer: Mutex<Option<Result<Vec<u8>, LogError>>>,
    /// A workload, as `namespace/name`, whose restart the cluster refuses.
    pub refuse_restart_of: Mutex<Option<String>>,
}

impl FakeCluster {
    pub fn with(raw: Raw) -> Arc<Self> {
        Arc::new(Self {
            raw: Mutex::new(raw),
            ..Self::default()
        })
    }
}

impl Reader for FakeCluster {
    fn read(&self) -> Reading<'_> {
        Box::pin(async {
            *self.reads.lock().unwrap() += 1;
            if *self.down.lock().unwrap() {
                return Err("secret detail".to_owned());
            }
            Ok(self.raw.lock().unwrap().clone())
        })
    }
}

impl Cluster for FakeCluster {
    fn logs<'a>(
        &'a self,
        namespace: &'a str,
        pod: &'a str,
        options: LogOptions,
    ) -> Operation<'a, Result<Vec<u8>, LogError>> {
        Box::pin(async move {
            self.log_requests
                .lock()
                .unwrap()
                .push((format!("{namespace}/{pod}"), options.clone()));
            if let Some(answer) = self.log_answer.lock().unwrap().clone() {
                return answer.map(|mut body| {
                    body.truncate(options.limit);
                    body
                });
            }
            let previous = if options.previous { " previous" } else { "" };
            let lines = "line\n".repeat(usize::try_from(options.tail_lines).unwrap());

            Ok(format!("{namespace}/{pod} {}{previous}\n{lines}", options.container).into_bytes())
        })
    }

    fn restart<'a>(&'a self, workload: &'a Workload, stamp: &'a str) -> Operation<'a, Result<(), String>> {
        Box::pin(async move {
            let key = format!("{}/{}", workload.namespace, workload.name);
            if self.refuse_restart_of.lock().unwrap().as_deref() == Some(&key) {
                return Err("forbidden: rbac secret detail".to_owned());
            }
            self.restarts
                .lock()
                .unwrap()
                .push(format!("{} {key} {stamp}", workload.kind));
            Ok(())
        })
    }

    fn record_restart<'a>(&'a self, workload: &'a Workload, message: &'a str, _at: Timestamp) -> Operation<'a, ()> {
        Box::pin(async move {
            self.events
                .lock()
                .unwrap()
                .push(format!("{}/{}: {message}", workload.namespace, workload.name));
        })
    }
}

/// The real console over a fake cluster, with the clock at the recorded moment.
pub fn console(cluster: &Arc<FakeCluster>, restart_enabled: bool) -> Console {
    let inventory = Inventory::new(cluster.clone() as Arc<dyn Reader>, None).with_clock(now);

    Console::new(inventory, cluster.clone() as Arc<dyn Cluster>, restart_enabled).with_clock(now)
}

struct RecordedLinks;

impl Source for RecordedLinks {
    fn list(&self) -> Loading<'_> {
        Box::pin(async { Ok(serde_json::from_value::<Vec<Link>>(fixture("links.json")).unwrap()) })
    }
}

/// The links the Go app found in the recorded routes.
pub fn catalog() -> Catalog {
    Catalog::new(Arc::new(RecordedLinks))
}
