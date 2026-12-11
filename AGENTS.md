# Agent Instructions

Homelab Console is a self-hosted console for a Kubernetes homelab: Argo CD
apps, workloads, pods, nodes, logs, restart, and a launchpad of app links.
A full-stack Laravel for Rust application serves a JSON API, an MCP endpoint and an
Inertia + Svelte 5 + TypeScript page. It keeps nothing of its own: no database, no volume.
It was renamed from Homelab Launcher; route annotations under the old
`homelab-launcher/` prefix are still read.

Read `PRODUCT.md` for user intent and `DESIGN.md` before changing the frontend.

The `README.md` and `justfile` own setup and usage.
They are written for humans: avoid big restructures, but update them when changes are user facing.

## Project Layout

- `src/app.rs`: application configuration (`Application::configure()`): the Kubernetes client, the links catalog and the console as services, the startup checks, error shapes, routing and middleware.
- `src/config/console.rs`: the app's own settings (`HOMELAB_CONSOLE_*`). The listen address is the framework's `SERVER_HOST` and `SERVER_PORT`.
- `src/routes/`: `web.rs` (the page), `api.rs` (the probes and `/api`, no session) and `mcp.rs` (`/mcp`).
- `src/http/handlers/`: `console.rs` renders the page; `api/` is the JSON API, one module per resource; `mcp.rs` answers MCP messages.
- `src/http/middleware/`: `allowed_host` and `same_origin_write` (the rules of logs and restart), `protect_mcp` (the MCP host and origin policy) and `sorted_allow`.
- `src/http/errors.rs`: error responses keep the shapes the Go app gave them. `src/http/url.rs` is the part of Go's `net/url` the host and origin rules were written against.
- `src/cluster/`: free of the framework's HTTP layer. `build.rs` joins what was read into a snapshot (pure); `overview.rs`, `resolve.rs` and `detail.rs` derive from it; `inventory.rs` caches it; `console.rs` is the entry point for the API and MCP, with logs and guarded restarts; `quantity.rs` and `selector.rs` read Kubernetes quantities and label selectors.
- `src/cluster/kube.rs`: every request the app makes to the Kubernetes API, and nothing else does.
- `src/links/`: the launchpad's links from HTTPRoutes and their cached catalog.
- `src/mcp/`: the MCP endpoint. `mod.rs` answers JSON-RPC messages (stateless, one answer per POST), `tools.rs` runs the tools, `tools.json` holds their names, descriptions and schemas, `schema.rs` checks arguments against them.
- `resources/js/pages/`: `Console/Show.svelte` and `Error.svelte`. `resources/js/components/` and `resources/js/lib/` hold the console itself, which reads `/api` and polls it.
- `tests/fixtures/go/`: what the Go app this one replaced read from a recorded cluster and what it answered: the joined snapshot, the overview, app details, quantities, links, and every HTTP and MCP exchange. `tests/cluster.rs`, `tests/links.rs` and `tests/exchanges.rs` compare this app with those files; keep them passing rather than editing the files.
- `tests/console.rs`, `tests/kube.rs`, `tests/policy.rs`, `tests/pages.rs`: logs and restart limits over a fake cluster (`tests/common`), the Kubernetes requests against a server that records them, the host rules, and the page. Tests never reach a cluster or read the settings of `.env` (`src/testing.rs`).

## Behavior Invariants

- The only Kubernetes writes are the `kubectl.kubernetes.io/restartedAt`
  pod-template annotation on Deployments and StatefulSets, and Events. Never
  read Secrets or ConfigMaps, or return env values, args, or volume sources.
  `tests/kube.rs` and the container smoke test list every request the app may make.
- Restart only workloads owned by an Argo CD app, never `OnDelete` workloads or
  anything annotated `homelab-console/restart: "false"`. Keep the in-progress
  and 3-per-hour limits. Writes never reinterpret an app name as a workload.
- Apps are Argo CD Applications; links come from route annotations. Never
  maintain a second app inventory.
- Preserve hostname aliases, icon fallbacks, stale snapshots, and distinct loading/error/empty states.
- Tools never probe app destinations.
- Health probes (`/healthz`, `/readyz`) report the HTTP service independently of Kubernetes availability.
- MCP tools read the same cached snapshot as the HTTP API (only logs and
  restart go live); lists are bounded and stable, and errors are sanitized:
  only `cluster::Error::User` messages reach a person or an agent.
- The JSON API and MCP answer as the Go app did: same routes, fields, statuses and messages.
  The generated API documentation (`/api/docs`, `/api/openapi.json`) is gone.
- The app keeps its own host rules instead of the framework's trusted hosts: the page, the
  read-only API and the probes answer on any host (a probe arrives by pod address); logs,
  restart and MCP only answer localhost and `HOMELAB_CONSOLE_MCP_ALLOWED_HOSTS`, restart
  refuses requests from other sites, and MCP refuses a foreign `Origin`.
- A kubeconfig that cannot be loaded, or hosts that are not exact names, stop the app from
  starting. A cluster that does not answer does not: it is reported as unavailable.
- `APP_KEY` is optional: the session holds nothing, so without it the app encrypts its
  cookies with a key made at startup.

## Commands

Run the `just` recipes from the repo root:

- `just install`: install the frontend dependencies.
- `just dev`: the app server and the Vite dev server, restarting on changes (`pnpm dev`).
- `just check`: `cargo fmt --check`, clippy, the Rust tests, `pnpm check` (format, lint), `pnpm types:check` and the frontend unit tests.
- `just build`: build the frontend assets and the release binary.
- `just image` / `just smoke`: build the container image and run `scripts/container-smoke.sh` against it: once with a cluster that does not answer, and once inside a simulated cluster (`scripts/fake-kube-api.py`) with a service account over TLS.
- Run one Rust test file with `cargo test --test exchanges`; app commands with `laravel <command>` (for example `laravel route:list`), or `cargo run -- <command>` without the `laravel` CLI.
- The app uses pnpm; where the bundled skills or framework docs say `npm run <script>`, use `pnpm <script>`.

## Conventions

- Check the installed framework docs first. Never guess Laravel for Rust APIs from Laravel PHP or other Rust frameworks: use the `writing-laravel-rust-apps` skill to locate and read the exact Markdown docs for the installed `laravel-rust` version.
- Check sibling files before adding new code and match the application's existing patterns.
- Keep handlers lean and resource-oriented (`index`, `show`, `store`), one module per resource.
- Write expressive, direct, idiomatic Rust. Use comments sparingly: only for a non-obvious *why*.
- Keep tests focused on app behavior, and run them against the fake cluster of `tests/common`; never against a real one.

## Frontend Conventions

`DESIGN.md` owns the theme, typography, layout, and interaction rules; read it before changing the frontend.

`resources/js/design-system/` is synced from the shared design-system repo
(`pnpm sync homelab-console` there) and is never edited by hand. Change it in
design-system, sync, and check with `pnpm sync --check`.

`resources/js/app.ts` imports the synced design-system CSS first, then `app.css` last (this app has no
`palette.css`), so app rules win ties with the theme. Prefer tokens and class selectors over
`!important`. Never edit `resources/js/design-system/` (it is synced from the design-system repo
with `pnpm sync`).

The page is one Inertia page that keeps its views in the URL hash (`#/pods`, `#/apps/<name>`)
and reads the JSON API with `fetch`, polling it; it gets no cluster data as props.

## Skills

Load the relevant skill under `.agents/skills/` when working on these areas:

- `writing-laravel-rust-apps`: locating version-matched framework docs, application structure, resource handlers and Rust style.
- `testing-laravel-rust-apps`: writing feature tests and swapping services.
- `inertia-frontend`: Inertia v3 pages, shared props and Vite Plus assets (this app uses Svelte).
- `upgrading-laravel-rust`: upgrading `laravel-rust` and applying the changes from its bundled `docs/upgrade.md`.
