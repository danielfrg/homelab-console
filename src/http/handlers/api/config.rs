use laravel::prelude::*;
use serde_json::json;

use super::answer;
use crate::cluster::Console;

/// The console's settings the page needs.
pub async fn show(console: Inject<Console>) -> Response {
    answer(&json!({ "restart_enabled": console.restart_enabled() }))
}
