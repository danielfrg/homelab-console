//! The cluster through the Kubernetes API. Every request this app makes to the cluster is in
//! this file: lists of workloads, pods, nodes, warning events, Argo CD Applications, node
//! metrics and HTTPRoutes; pod logs; and the two writes, the restart annotation and the event
//! that records it. It never reads Secrets or ConfigMaps.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::AsyncReadExt;
use http::{HeaderValue, Request, header};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::{Client, Config};
use laravel::time::Timestamp;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::console::{Cluster, LogError, LogOptions, Operation};
use super::inventory::{Reader, Reading};
use super::quantity;
use super::types::{NodeUsage, RESTART_ANNOTATION, Raw, Workload};
use crate::links::{self, Loading, Source};

/// How long one request to the cluster may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const ARGO_NAMESPACE: &str = "argocd";
const NAME: &str = "homelab-console";

#[derive(Clone)]
pub struct Kube {
    client: Client,
}

impl Kube {
    /// Uses the pod's rotating credentials when deployed, or the standard kubeconfig loading
    /// rules (`KUBECONFIG`, then `~/.kube/config`) on a developer's machine. A path names one
    /// kubeconfig file instead.
    pub async fn connect(kubeconfig: &str) -> Result<Self, String> {
        let in_cluster = ["KUBERNETES_SERVICE_HOST", "KUBERNETES_SERVICE_PORT"]
            .iter()
            .all(|name| std::env::var(name).is_ok_and(|value| !value.is_empty()));
        let config = if !kubeconfig.is_empty() {
            let file = Kubeconfig::read_from(kubeconfig).map_err(|error| format!("load {kubeconfig}: {error}"))?;
            Config::from_custom_kubeconfig(file, &KubeConfigOptions::default())
                .await
                .map_err(|error| format!("load {kubeconfig}: {error}"))?
        } else if in_cluster {
            Config::incluster().map_err(|error| format!("load in-cluster Kubernetes configuration: {error}"))?
        } else {
            Config::from_kubeconfig(&KubeConfigOptions::default())
                .await
                .map_err(|error| format!("load Kubernetes kubeconfig: {error}"))?
        };

        Self::new(config)
    }

    pub fn new(mut config: Config) -> Result<Self, String> {
        config.connect_timeout = Some(REQUEST_TIMEOUT);
        config.read_timeout = Some(REQUEST_TIMEOUT);
        config.write_timeout = Some(REQUEST_TIMEOUT);
        config
            .headers
            .push((header::USER_AGENT, HeaderValue::from_static(NAME)));
        let client = Client::try_from(config).map_err(|error| format!("Kubernetes client: {error}"))?;

        Ok(Self { client })
    }

    async fn send<T: DeserializeOwned>(&self, request: Request<Vec<u8>>) -> Result<T, kube::Error> {
        match tokio::time::timeout(REQUEST_TIMEOUT, self.client.request::<T>(request)).await {
            Ok(answer) => answer,
            Err(_) => Err(kube::Error::Service("the request timed out".into())),
        }
    }

    /// The items of a list.
    async fn list<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>, String> {
        let request = Request::get(path).body(Vec::new()).map_err(|error| error.to_string())?;
        let mut answer: Value = self.send(request).await.map_err(|error| format!("{path}: {error}"))?;
        let items = match answer.get_mut("items").map(Value::take) {
            Some(Value::Null) | None => return Ok(Vec::new()),
            Some(items) => items,
        };

        serde_json::from_value(items).map_err(|error| format!("{path}: {error}"))
    }
}

impl Reader for Kube {
    fn read(&self) -> Reading<'_> {
        Box::pin(async {
            let mut raw = Raw {
                deployments: self.list("/apis/apps/v1/deployments").await?,
                stateful_sets: self.list("/apis/apps/v1/statefulsets").await?,
                pods: self.list("/api/v1/pods").await?,
                nodes: self.list("/api/v1/nodes").await?,
                ..Raw::default()
            };
            // Events, Argo CD and metrics are extras: the console works without them.
            if let Ok(events) = self.list("/api/v1/events?fieldSelector=type%3DWarning").await {
                raw.events = events;
            }
            match self
                .list(&format!(
                    "/apis/argoproj.io/v1alpha1/namespaces/{ARGO_NAMESPACE}/applications"
                ))
                .await
            {
                Ok(applications) => raw.applications = applications,
                Err(_) => raw.argo_failed = true,
            }
            match self.list::<Value>("/apis/metrics.k8s.io/v1beta1/nodes").await {
                Ok(metrics) => raw.node_usage = Some(node_usage(&metrics)),
                Err(_) => raw.metrics_failed = true,
            }

            Ok(raw)
        })
    }
}

fn log_path(namespace: &str, pod: &str, options: &LogOptions) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    if !options.container.is_empty() {
        query.append_pair("container", &options.container);
    }
    if options.previous {
        query.append_pair("previous", "true");
    }
    query.append_pair("tailLines", &options.tail_lines.to_string());

    format!("/api/v1/namespaces/{namespace}/pods/{pod}/log?{}", query.finish())
}

/// What each node uses, from the metrics API's `usage.cpu` and `usage.memory`.
fn node_usage(metrics: &[Value]) -> BTreeMap<String, NodeUsage> {
    metrics
        .iter()
        .map(|item| {
            let quantity = |resource: &str| item["usage"][resource].as_str().and_then(quantity::parse);
            let usage = NodeUsage {
                cpu_milli: quantity("cpu").map_or(0, |(milli, _)| milli),
                memory_bytes: quantity("memory").map_or(0, |(_, whole)| whole),
            };

            (item["metadata"]["name"].as_str().unwrap_or_default().to_owned(), usage)
        })
        .collect()
}

impl Source for Kube {
    fn list(&self) -> Loading<'_> {
        Box::pin(async {
            let routes: Vec<Value> = Kube::list(self, "/apis/gateway.networking.k8s.io/v1/httproutes").await?;

            Ok(links::from_routes(&routes))
        })
    }
}

impl Cluster for Kube {
    fn logs<'a>(
        &'a self,
        namespace: &'a str,
        pod: &'a str,
        options: LogOptions,
    ) -> Operation<'a, Result<Vec<u8>, LogError>> {
        Box::pin(async move {
            let path = log_path(namespace, pod, &options);
            let request = Request::get(&path)
                .body(Vec::new())
                .map_err(|error| LogError::Other(error.to_string()))?;

            let read = async {
                let stream = self.client.request_stream(request).await.map_err(|error| match error {
                    kube::Error::Api(status) if status.code == 400 => LogError::BadRequest,
                    error => LogError::Other(format!("{path}: {error}")),
                })?;
                let mut body = Vec::new();
                stream
                    .take(options.limit as u64)
                    .read_to_end(&mut body)
                    .await
                    .map_err(|error| LogError::Other(format!("{path}: {error}")))?;

                Ok(body)
            };
            tokio::time::timeout(REQUEST_TIMEOUT, read)
                .await
                .unwrap_or_else(|_| Err(LogError::Other(format!("{path}: the request timed out"))))
        })
    }

    fn restart<'a>(&'a self, workload: &'a Workload, stamp: &'a str) -> Operation<'a, Result<(), String>> {
        Box::pin(async move {
            let resource = match workload.kind.as_str() {
                "Deployment" => "deployments",
                "StatefulSet" => "statefulsets",
                kind => return Err(format!("unsupported kind {kind}")),
            };
            let path = format!(
                "/apis/apps/v1/namespaces/{}/{resource}/{}?fieldManager={NAME}",
                workload.namespace, workload.name
            );
            let patch = json!({
                "spec": { "template": { "metadata": { "annotations": { RESTART_ANNOTATION: stamp } } } },
            });
            let request = Request::patch(&path)
                .header(header::CONTENT_TYPE, "application/strategic-merge-patch+json")
                .body(patch.to_string().into_bytes())
                .map_err(|error| error.to_string())?;
            self.send::<Value>(request)
                .await
                .map_err(|error| format!("{path}: {error}"))?;

            Ok(())
        })
    }

    fn record_restart<'a>(&'a self, workload: &'a Workload, message: &'a str, at: Timestamp) -> Operation<'a, ()> {
        Box::pin(async move {
            let stamp = at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
            let event = json!({
                "apiVersion": "v1",
                "kind": "Event",
                "metadata": { "generateName": format!("{}.", workload.name), "namespace": workload.namespace },
                "involvedObject": {
                    "apiVersion": "apps/v1", "kind": workload.kind,
                    "namespace": workload.namespace, "name": workload.name,
                },
                "reason": "Restarted",
                "message": message,
                "type": "Normal",
                "count": 1,
                "source": { "component": NAME },
                "firstTimestamp": stamp,
                "lastTimestamp": stamp,
            });
            let path = format!("/api/v1/namespaces/{}/events", workload.namespace);
            let Ok(request) = Request::post(&path)
                .header(header::CONTENT_TYPE, "application/json")
                .body(event.to_string().into_bytes())
            else {
                return;
            };
            if let Err(error) = self.send::<Value>(request).await {
                tracing::warn!("console: {path}: {error}");
            }
        })
    }
}
