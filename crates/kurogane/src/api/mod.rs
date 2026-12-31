//! The public REST API. The OpenAPI document is generated from these handlers.

pub mod about;
pub mod account;
#[cfg(test)]
mod account_tests;
pub mod audit;
pub mod auth;
pub mod backup_storage;
mod banners;
pub mod branding;
pub(crate) mod budgets;
pub mod catalogue;
pub mod database_hosts;
pub mod domains;
pub mod email;
pub mod extensions;
pub mod health;
pub mod hooks;
pub mod integrations;
pub mod links;
pub mod migrations;
mod mounts;
pub mod nodes;
pub mod notifications;
mod overview;
pub mod page;
mod private_networks;
pub mod servers;
pub mod ssh_keys;
mod status;
pub mod template_groups;
pub mod templates;
pub mod users;

use kurogane_core::{Permission, api};
use utoipa::OpenApi;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::AppState;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Kurogane API",
        description = "Everything the Kurogane panel can do.",
        license(name = "AGPL-3.0-only", identifier = "AGPL-3.0-only")
    ),
    // Among them the socket's messages, which no operation in the document refers to.
    components(schemas(Permission, api::SocketMessage, api::SocketCommand, api::Node, api::NodeCreated, api::CreateNode, api::Allocation, api::CreateAllocations, api::Template, api::TemplateDetails, api::CreateTemplate, api::TemplateGroup, api::UpdateTemplate, api::ImportEgg, api::EggImport, api::Startup, api::UpdateStartup, api::UpgradeServer, api::Server, api::CreateServer, api::ServerCreated, api::ConfirmName, api::PowerRequest, api::JobStarted)),
    tags(
        (name = "auth", description = "Signing in and out"),
        (name = "account", description = "Your password, two-factor, sessions and API keys"),
        (name = "users", description = "People, invites and the sign-in rules"),
        (name = "nodes", description = "The machines that run servers"),
        (name = "servers", description = "Game servers"),
        (name = "templates", description = "How servers are installed and started"),
        (name = "files", description = "A server's files and SFTP"),
        (name = "backups", description = "Backups of servers, and their storage"),
        (name = "changes", description = "Server software, and changes that can be undone"),
        (name = "members", description = "Who a server is shared with"),
        (name = "databases", description = "MySQL and MariaDB databases and their hosts"),
        (name = "domains", description = "Friendly addresses through Cloudflare"),
        (name = "schedules", description = "What a server does at set times"),
        (name = "extensions", description = "Tools added to the panel"),
        (name = "content", description = "Mods, plugins and modpacks, and their sources"),
        (name = "audit", description = "The audit log and what was done to each server"),
        (name = "system", description = "The panel itself")
    )
)]
struct ApiDoc;

/// Every API route, relative to `/api`.
pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi()).nest(
        "/v1",
        OpenApiRouter::new()
            .routes(routes!(auth::login))
            .routes(routes!(auth::logout))
            .routes(routes!(auth::session))
            .routes(routes!(health::health))
            .merge(about::router())
            .merge(account::router())
            .merge(budgets::router())
            .merge(links::router())
            .merge(hooks::router())
            .merge(migrations::router())
            .merge(users::router())
            .merge(nodes::router())
            .merge(overview::router())
            .merge(servers::router())
            .merge(mounts::router())
            .merge(private_networks::router())
            .merge(templates::router())
            .merge(template_groups::router())
            .merge(catalogue::router())
            .merge(audit::router())
            .merge(database_hosts::router())
            .merge(backup_storage::router())
            .merge(banners::router())
            .merge(status::router())
            .merge(domains::router())
            .merge(extensions::router())
            .merge(integrations::router())
            .merge(email::router())
            .merge(notifications::router())
            .merge(ssh_keys::router())
            .merge(branding::router()),
    )
}

/// The OpenAPI document as it is committed to `docs/api/openapi.json`.
pub fn openapi_json() -> Result<String, serde_json::Error> {
    let (_, doc) = OpenApiRouter::<AppState>::new()
        .nest("/api", router())
        .split_for_parts();
    let mut doc = serde_json::to_value(doc)?;
    // Nesting keeps the outer document's info, so take ours.
    doc["info"] = serde_json::to_value(ApiDoc::openapi().info)?;
    doc["tags"] = serde_json::to_value(ApiDoc::openapi().tags)?;
    Ok(serde_json::to_string_pretty(&doc)? + "\n")
}
