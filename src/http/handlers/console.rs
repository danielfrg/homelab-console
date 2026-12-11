use laravel::inertia::{self, Page};

/// The console. The page reads the cluster through the JSON API, which it polls.
pub async fn show() -> Page {
    inertia::render("Console/Show", ())
}
