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
