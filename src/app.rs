use std::sync::Arc;

use laravel::crypt::Encrypter;
use laravel::foundation::ApplicationBuilder;
use laravel::http::middleware::TrustHosts;
use laravel::{Application, inertia};

use crate::cluster::kube::Kube;
use crate::cluster::{Cluster, Console, Inventory, Reader};
use crate::config::console::Settings;
use crate::http::middleware::{HandleInertiaRequests, parse_allowed_hosts, sorted_allow};
use crate::links::{Catalog, Source};
use crate::{http, routes};

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_services(|app| {
            app.singleton(async |app| {
                let settings = app.config().section::<Settings>();
                Kube::connect(&settings.kubeconfig).await.map_err(laravel::Error::msg)
            });
            app.singleton(async |app| {
                let kube: Arc<Kube> = app.resolve().await?;
                Ok(Catalog::new(kube as Arc<dyn Source>))
            });
            app.singleton(async |app| {
                let settings = app.config().section::<Settings>();
                let kube: Arc<Kube> = app.resolve().await?;
                let links: Arc<Catalog> = app.resolve().await?;
                let inventory = Inventory::new(kube.clone() as Arc<dyn Reader>, Some(links))
                    .with_role_label(&settings.node_role_label);

                Ok(Console::new(inventory, kube as Arc<dyn Cluster>, settings.restarts()))
            });
        })
        .with_config(|config, _| {
            // The framework's own name is its default; this app has one.
            if config.app.name == "Laravel" {
                "Homelab Console".clone_into(&mut config.app.name);
            }
            // The session holds nothing. Without `APP_KEY` the cookies are encrypted with a key
            // that lasts as long as the process, which is all they need.
            if config.app.key.as_deref().is_none_or(|key| key.trim().is_empty()) {
                config.app.key = Some(Encrypter::generate_key(config.app.cipher));
            }
        })
        // Settings that cannot be used, or no way to reach a cluster, stop the app from starting.
        // A cluster that does not answer does not: the console then reports it as unavailable.
        .booted(async |app| {
            let settings = app.config().section::<Settings>();
            parse_allowed_hosts(&settings.mcp_allowed_hosts).map_err(laravel::Error::msg)?;
            let console = app.resolve::<Console>().await?;
            tracing::info!("Restart enabled: {}", console.restart_enabled());

            Ok(())
        })
        .with_errors(|errors, _| {
            errors.respond(http::errors::respond);
        })
        .with_routing(|routing, _| {
            routing
                .web(routes::web::routes)
                .routes(routes::api::routes)
                .routes(routes::mcp::routes);
        })
        .with_middleware(|middleware, _| {
            // The app keeps its own host rules: the page and the read-only API answer on any
            // host, as the probes need; logs, restart and MCP check theirs.
            middleware.remove::<TrustHosts>();
            middleware.append(sorted_allow);

            middleware.web(|web| {
                web.append(inertia::middleware(HandleInertiaRequests));
            });
        })
}

pub fn create() -> Application {
    configure().create()
}
