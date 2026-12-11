use laravel::Application;
use laravel::foundation::ApplicationBuilder;

/// Create a fresh application for tests, reading `.env.testing` or `.env` with the overrides below.
pub fn create() -> Application {
    configure().create()
}

/// Tests never read the settings of `.env` or reach a cluster: every variable the app reads is
/// set here, the kubeconfig names a cluster that does not exist, and tests swap in a console
/// over recorded cluster state.
pub fn configure() -> ApplicationBuilder {
    crate::configure().for_testing(env!("CARGO_MANIFEST_DIR")).with_envs([
        ("APP_ENV", "testing"),
        ("APP_DEBUG", "true"),
        ("APP_NAME", "Homelab Console"),
        ("CACHE_STORE", "memory"),
        (
            "HOMELAB_CONSOLE_KUBECONFIG",
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/kubeconfig"),
        ),
        ("HOMELAB_CONSOLE_MCP_ALLOWED_HOSTS", "apps.example.net"),
        ("HOMELAB_CONSOLE_NODE_ROLE_LABEL", ""),
        ("HOMELAB_CONSOLE_RESTART_ENABLED", "true"),
        ("INERTIA_SSR", "false"),
        ("OTEL_SDK_DISABLED", "true"),
        ("QUEUE_CONNECTION", "sync"),
        ("SESSION_DRIVER", "memory"),
    ])
}
