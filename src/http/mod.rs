pub mod errors;
pub mod handlers;
pub mod middleware;
pub mod url;

use laravel::prelude::*;

/// Go's `http.Error`: plain text and a newline.
pub fn text(status: StatusCode, message: &str) -> Response {
    format!("{message}\n").with_status(status).with_headers([
        ("content-type", "text/plain; charset=utf-8"),
        ("x-content-type-options", "nosniff"),
    ])
}
