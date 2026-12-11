use laravel::prelude::*;

use crate::http::handlers::console;

pub fn routes(route: &mut Router) {
    route.get("/", console::show);
}
