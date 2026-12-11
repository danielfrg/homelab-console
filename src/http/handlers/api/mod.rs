//! The JSON API the console page reads. Its answers and errors keep the shapes of the Go app's:
//! problem JSON with a `detail`, and a list of `errors` for input that cannot be read.

pub mod apps;
pub mod config;
pub mod links;
pub mod logs;
pub mod overview;
pub mod pods;
pub mod restart;

use laravel::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};

use crate::cluster::Error;

const UNAVAILABLE: &str = "Cluster data is temporarily unavailable";

pub fn answer(body: &impl Serialize) -> Response {
    Json(body).into_response()
}

/// An error as problem JSON.
pub fn problem(status: StatusCode, detail: &str) -> Response {
    problem_json(status, json!({ "detail": detail }))
}

fn problem_json(status: StatusCode, mut body: Value) -> Response {
    body["title"] = json!(status.canonical_reason().unwrap_or_default());
    body["status"] = json!(status.as_u16());

    Json(body)
        .with_status(status)
        .with_header("content-type", "application/problem+json")
}

pub fn unavailable() -> Response {
    problem(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE)
}

/// What the console refused, as the API reports it: a safe message as `400`, anything else as
/// unavailable.
pub fn refused(error: Error) -> Response {
    match error {
        Error::User(message) => problem(StatusCode::BAD_REQUEST, &message),
        Error::Unavailable => unavailable(),
    }
}

/// One piece of input that cannot be read.
pub struct Invalid {
    pub message: String,
    pub location: String,
    pub value: Value,
}

pub fn invalid(status: StatusCode, errors: &[Invalid]) -> Response {
    let errors: Vec<Value> = errors
        .iter()
        .map(|error| json!({ "message": error.message, "location": error.location, "value": error.value }))
        .collect();

    problem_json(status, json!({ "detail": "validation failed", "errors": errors }))
}

/// The query string's values, checked the way the Go API checked them.
pub struct Query {
    pairs: Vec<(String, String)>,
    errors: Vec<Invalid>,
}

impl Query {
    pub fn of(request: &Request) -> Self {
        let query = request.full_url();
        let query = query.split_once('?').map_or("", |(_, query)| query);

        Self {
            pairs: url::form_urlencoded::parse(query.as_bytes()).into_owned().collect(),
            errors: Vec::new(),
        }
    }

    /// The first value of a parameter, or nothing.
    pub fn text(&self, name: &str) -> String {
        self.pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
            .unwrap_or_default()
    }

    fn fail(&mut self, name: &str, value: &str, message: &str) {
        self.errors.push(Invalid {
            message: message.to_owned(),
            location: format!("query.{name}"),
            value: json!(value),
        });
    }

    /// `true`, `false` and the other spellings Go's `strconv.ParseBool` reads.
    pub fn flag(&mut self, name: &str) -> bool {
        let value = self.text(name);
        match value.as_str() {
            "" | "0" | "f" | "F" | "false" | "FALSE" | "False" => false,
            "1" | "t" | "T" | "true" | "TRUE" | "True" => true,
            _ => {
                self.fail(name, &value, "invalid boolean");
                false
            }
        }
    }

    pub fn integer(&mut self, name: &str) -> i64 {
        let value = self.text(name);
        if value.is_empty() {
            return 0;
        }
        value.parse().unwrap_or_else(|_| {
            self.fail(name, &value, "invalid integer");
            0
        })
    }

    /// One of a few words; nothing given means the first.
    pub fn choice(&mut self, name: &str, choices: &[&str]) -> String {
        let value = self.text(name);
        if value.is_empty() {
            return choices[0].to_owned();
        }
        if !choices.contains(&value.as_str()) {
            let message = format!("expected value to be one of \"{}\"", choices.join(", "));
            self.fail(name, &value, &message);
        }

        value
    }

    /// The answer for input that could not be read, if any.
    pub fn refusal(self) -> Option<Response> {
        (!self.errors.is_empty()).then(|| invalid(StatusCode::UNPROCESSABLE_ENTITY, &self.errors))
    }
}
