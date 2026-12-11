use laravel::prelude::*;

use super::{Query, answer, problem};
use crate::links::Catalog;

/// The app links discovered from HTTPRoutes; `refresh` skips the cache.
pub async fn index(catalog: Inject<Catalog>, request: Request) -> Response {
    let mut query = Query::of(&request);
    let refresh = query.flag("refresh");
    if let Some(refusal) = query.refusal() {
        return refusal;
    }

    match catalog.snapshot(refresh).await {
        Ok(snapshot) => answer(&snapshot),
        Err(_) => problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "App discovery is temporarily unavailable",
        ),
    }
}
