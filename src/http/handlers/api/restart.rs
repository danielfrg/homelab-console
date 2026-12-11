use laravel::prelude::*;
use serde_json::Value;

use super::{Invalid, answer, invalid, problem, refused};
use crate::cluster::{Console, RestartRequest};

/// A rolling restart of one workload, or of every restartable workload of an app.
pub async fn store(console: Inject<Console>, request: Request) -> Response {
    let body = request.content().map(|bytes| bytes.as_ref()).unwrap_or_default();
    if body.is_empty() {
        return problem(StatusCode::BAD_REQUEST, "request body is required");
    }
    let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(body) else {
        return invalid(
            StatusCode::UNPROCESSABLE_ENTITY,
            &[Invalid {
                message: "expected object".to_owned(),
                location: "body".to_owned(),
                value: serde_json::from_slice(body).unwrap_or_default(),
            }],
        );
    };
    let mut errors = Vec::new();
    let mut restart = RestartRequest {
        source: "ui".to_owned(),
        ..RestartRequest::default()
    };
    for (name, value) in &fields {
        let field = match name.as_str() {
            "workload" => &mut restart.workload,
            "app" => &mut restart.app,
            "reason" => &mut restart.reason,
            _ => {
                errors.push(Invalid {
                    message: "unexpected property".to_owned(),
                    location: format!("body.{name}"),
                    value: Value::Object(fields.clone()),
                });
                continue;
            }
        };
        match value.as_str() {
            Some(text) => text.clone_into(field),
            None => errors.push(Invalid {
                message: "expected string".to_owned(),
                location: format!("body.{name}"),
                value: value.clone(),
            }),
        }
    }
    if !errors.is_empty() {
        return invalid(StatusCode::UNPROCESSABLE_ENTITY, &errors);
    }

    match console.restart(&restart).await {
        Ok(result) => answer(&result),
        Err(error) => refused(error),
    }
}
