use laravel::prelude::*;

use super::{Query, answer, refused};
use crate::cluster::{Console, LogsRequest};

/// The end of a pod's logs: the pod named, or the newest pod of a workload.
pub async fn show(console: Inject<Console>, request: Request) -> Response {
    let mut query = Query::of(&request);
    let logs = LogsRequest {
        workload: query.text("workload"),
        pod: query.text("pod"),
        container: query.text("container"),
        previous: query.flag("previous"),
        lines: query.integer("lines"),
    };
    if let Some(refusal) = query.refusal() {
        return refusal;
    }

    match console.logs(&logs).await {
        Ok(result) => answer(&result),
        Err(error) => refused(error),
    }
}
