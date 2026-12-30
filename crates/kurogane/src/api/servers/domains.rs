//! The friendly addresses of a server, as `docs/api/domains.md` describes them.

use std::net::IpAddr;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    account::ActivityArea,
    domains::{
        CreateServerDomain, CredentialRef, DomainChoice, DomainKind, DomainStatus, ServerDomain,
        ServerDomains,
    },
};
use kurogane_db::{
    audit::{self, Actor, Note},
    domains::{self as db, Domain, Inserted, NewDomain, Record, Status},
    servers::ServerRow,
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, conflict, load_for};
use crate::{
    AppState, Problem,
    api::domains::{parse_labels, unavailable, zones_of},
    auth::{Credential, CurrentUser},
    domains::{self, Fault, Trouble},
    extract::ApiJson,
};

/// Reserved on every shared domain.
const ALWAYS_RESERVED: [&str; 3] = ["www", "mail", "panel"];
/// What a server has to be able to do to have an `SRV` record.
const MINECRAFT: &str = "minecraft-java";

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_domains, create_domain))
        .routes(routes!(delete_domain))
}

/// What a player types for a name.
pub(super) fn typed(hostname: String, kind: DomainKind, port: Option<u16>) -> String {
    match (kind, port) {
        (DomainKind::Address, Some(port)) => format!("{hostname}:{port}"),
        _ => hostname,
    }
}

fn view(domain: Domain) -> ServerDomain {
    let port = domain.server.as_ref().map(|(_, port)| *port);
    let address = typed(domain.hostname.clone(), domain.kind, port);
    ServerDomain {
        id: domain.id,
        shared: domain.shared_zone_id.is_some(),
        address,
        hostname: domain.hostname,
        kind: domain.kind,
        target: domain.target,
        status: match domain.status {
            Status::Active => DomainStatus::Active,
            // One being removed is never shown.
            Status::Updating | Status::Deleting => DomainStatus::Updating,
            Status::Failed => DomainStatus::Failed,
        },
        problem: domain.problem,
        created_by: domain.created_by,
    }
}

fn invalid(field: &str, message: impl Into<String>) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.to_owned(),
        message: message.into(),
    }])
}

fn taken() -> Problem {
    Problem::new(ErrorCode::NameTaken, "That name is taken.")
}

fn limit(say: &str) -> Problem {
    Problem::new(ErrorCode::DomainLimit, say)
}

/// Whether a reserved name is the name or something it is below.
fn reserved<'a>(name: &str, more: &'a [String]) -> bool {
    ALWAYS_RESERVED
        .into_iter()
        .chain(more.iter().map(String::as_str))
        .any(|held: &'a str| {
            name.strip_suffix(held)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        })
}

/// An address or a host name, as it is stored.
fn parse_target(target: &str) -> Option<String> {
    if let Ok(ip) = target.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    let name = parse_labels(target.strip_suffix('.').unwrap_or(target))?;
    // Digits at the end are an address that was mistyped.
    let last = name.rsplit('.').next()?;
    (!last.bytes().all(|b| b.is_ascii_digit())).then_some(name)
}

/// Where a new name goes, once everything about the request holds.
struct Place {
    credential: kurogane_db::domains::Credential,
    shared_zone_id: Option<Uuid>,
    zone_id: String,
    token: String,
    hostname: String,
    target: Option<String>,
}

async fn place(
    state: &AppState,
    user: Uuid,
    request: &CreateServerDomain,
) -> Result<Place, Problem> {
    let name = if request.name.is_empty() {
        Some(String::new())
    } else {
        parse_labels(&request.name)
    };
    let name = name.ok_or_else(|| {
        invalid(
            "name",
            "Use letters, digits and hyphens, with dots between the parts.",
        )
    })?;
    let host = |domain: &str| {
        let hostname = if name.is_empty() {
            domain.to_owned()
        } else {
            format!("{name}.{domain}")
        };
        if hostname.len() > 253 {
            return Err(invalid("name", "That is too long."));
        }
        Ok(hostname)
    };

    if let Some(domain_id) = request.domain_id {
        if request.target.is_some() {
            return Err(invalid(
                "target",
                "A shared domain always leads to the server's own node.",
            ));
        }
        if request.credential_id.is_some() || request.zone_id.is_some() {
            return Err(invalid(
                "domain_id",
                "Give a shared domain or a token, not both.",
            ));
        }
        let zone = db::zone(&state.db, domain_id)
            .await?
            .ok_or_else(|| invalid("domain_id", "There is no such shared domain."))?;
        if !zone.enabled {
            return Err(conflict("That domain takes no new names."));
        }
        if name.is_empty() {
            return Err(invalid("name", "Enter a name."));
        }
        if reserved(&name, &zone.reserved) {
            return Err(invalid("name", "That name is reserved."));
        }
        let credential = db::credential(&state.db, zone.credential_id)
            .await?
            .ok_or_else(|| conflict("That domain takes no new names."))?;
        let token = domains::token_of(state, &credential)
            .map_err(|e| Problem::internal(&e))?
            .ok_or_else(|| {
                Problem::new(
                    ErrorCode::Unavailable,
                    "The Cloudflare token of that domain has to be entered again.",
                )
            })?;
        return Ok(Place {
            hostname: host(&zone.domain)?,
            credential,
            shared_zone_id: Some(zone.id),
            zone_id: zone.zone_id,
            token,
            target: None,
        });
    }

    let (Some(credential_id), Some(zone_id)) = (request.credential_id, &request.zone_id) else {
        return Err(invalid("domain_id", "Choose a domain."));
    };
    // Another person's token is as one that does not exist, for admins too.
    let credential = db::credential(&state.db, credential_id)
        .await?
        .filter(|credential| credential.owner_id == Some(user))
        .ok_or_else(|| invalid("credential_id", "You have no such token."))?;
    let target = request
        .target
        .as_deref()
        .map(|target| {
            parse_target(target)
                .ok_or_else(|| invalid("target", "Enter an IP address or a host name."))
        })
        .transpose()?;
    let (token, zones) = zones_of(state, &credential).await?;
    let zone = zones
        .into_iter()
        .find(|zone| zone.id == *zone_id)
        .ok_or_else(|| invalid("zone_id", "The token does not see such a domain."))?;
    let hostname = host(&zone.name.to_ascii_lowercase())?;
    if target.as_deref() == Some(&hostname) {
        return Err(invalid("target", "A name cannot lead to itself."));
    }
    Ok(Place {
        credential,
        shared_zone_id: None,
        zone_id: zone.id,
        token,
        hostname,
        target,
    })
}

/// Stores the name and makes its records. It runs on when the request is dropped.
async fn make(
    state: AppState,
    actor: Actor,
    server: ServerRow,
    user: Uuid,
    kind: DomainKind,
    place: Place,
) -> Result<ServerDomain, Problem> {
    let target = place.target.as_deref().unwrap_or(&server.public_address);
    let wanted = domains::wanted(&place.hostname, kind, target, server.port);
    let api = state.domains.cloudflare.with(&place.token);
    // Before anything is stored. Each record is looked for again before it is made.
    for (record, name, ..) in &wanted {
        match domains::in_the_way(&api, &place.zone_id, record, name).await {
            Ok(false) => {}
            Ok(true) => return Err(taken()),
            Err(Fault::Unreachable | Fault::Busy(_)) => {
                return Err(Problem::new(
                    ErrorCode::Unavailable,
                    "Cloudflare could not be asked. Try again later.",
                ));
            }
            Err(fault) => return Err(unavailable(&fault)),
        }
    }

    let id = Uuid::now_v7();
    let records: Vec<Record> = wanted
        .into_iter()
        .map(|(kind, name, content, port)| Record {
            id: Uuid::now_v7(),
            domain_id: id,
            record_id: None,
            kind: kind.to_owned(),
            name,
            content,
            port,
        })
        .collect();
    let new = NewDomain {
        id,
        server_id: server.id,
        credential_id: place.credential.id,
        shared_zone_id: place.shared_zone_id,
        zone_id: &place.zone_id,
        hostname: &place.hostname,
        kind,
        target: place.target.as_deref(),
        created_by: user,
    };
    // Before the worker can see it.
    let turn = state.domains.take(id).await;
    match db::insert(&state.db, &new, &records).await? {
        Inserted::Done => {}
        Inserted::NoServer => return Err(Problem::not_found()),
        Inserted::Closed => return Err(conflict("That domain takes no new names.")),
        Inserted::SharedLimit => {
            return Err(limit(
                "This server has all the names it may have on that domain.",
            ));
        }
        Inserted::Limit => return Err(limit("This server has 50 names, which is the most.")),
        Inserted::Taken => return Err(taken()),
    }
    // What Cloudflare refuses outright leaves nothing behind. When it did not answer, the
    // name stays and is finished later.
    if let Err(trouble) = domains::reconcile(&state, id).await
        && trouble.is_final()
    {
        db::mark_deleting(&state.db, id, None).await?;
        // What cannot be removed now is by the worker.
        let _ = domains::reconcile(&state, id).await;
        return Err(match trouble {
            Trouble::Cloudflare(fault) => unavailable(&fault),
            _ => taken(),
        });
    }
    drop(turn);
    let note = Note::server(
        &actor,
        "domain.create",
        Some(ActivityArea::Settings),
        server.id,
        &server.name,
    )
    .with("hostname", place.hostname.clone());
    audit::add(&state.db, &note).await?;
    let domain = db::domain(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok(view(domain))
}

/// A server's addresses, and what it can have more on.
#[utoipa::path(
    get,
    path = "/servers/{id}/domains",
    tag = "domains",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The addresses", body = ServerDomains),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn list_domains(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<ServerDomains>, Problem> {
    load_for(&state, &caller, id, Permission::NetworkRead).await?;
    let domains = db::of_server(&state.db, id).await?;
    let shared = db::zones(&state.db)
        .await?
        .into_iter()
        .filter(|zone| zone.enabled)
        .map(|zone| DomainChoice {
            used: domains
                .iter()
                .filter(|domain| domain.shared_zone_id == Some(zone.id))
                .count() as i64,
            id: zone.id,
            domain: zone.domain,
            limit: zone.per_server,
        })
        .collect();
    let own = db::credentials(&state.db, Some(caller.id()))
        .await?
        .into_iter()
        .map(|credential| CredentialRef {
            id: credential.id,
            name: credential.name,
        })
        .collect();
    Ok(Json(ServerDomains {
        items: domains.into_iter().map(view).collect(),
        shared,
        own,
    }))
}

/// Give a server an address.
#[utoipa::path(
    post,
    path = "/servers/{id}/domains",
    tag = "domains",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = CreateServerDomain,
    responses(
        (status = 201, description = "Made, or being made", body = ServerDomain),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`, `domain_limit`, or `conflict` for a domain that takes no new names", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "Cloudflare could not be asked or refused", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn create_domain(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<CreateServerDomain>,
) -> Result<(StatusCode, Json<ServerDomain>), Problem> {
    let (server, _) = load_for(&state, &caller, id, Permission::NetworkWrite).await?;
    if request.kind == DomainKind::Minecraft && !server.capabilities.iter().any(|c| c == MINECRAFT)
    {
        return Err(invalid(
            "kind",
            "This server is not a Minecraft Java server.",
        ));
    }
    let place = place(&state, caller.id(), &request).await?;
    let user = caller.id();
    let made = tokio::spawn(make(state, actor, server, user, request.kind, place))
        .await
        .map_err(|e| Problem::internal(&e))??;
    Ok((StatusCode::CREATED, Json(made)))
}

/// Remove an address. Whoever set its token up always may.
#[utoipa::path(
    delete,
    path = "/servers/{id}/domains/{domain}",
    tag = "domains",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("domain" = Uuid, Path, description = "The address")
    ),
    responses(
        (status = 204, description = "Being removed"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn delete_domain(
    State(state): State<AppState>,
    CurrentUser {
        caller,
        actor,
        credential,
    }: CurrentUser,
    Path((server, domain)): Path<(String, String)>,
) -> Result<StatusCode, Problem> {
    let id: Uuid = server.parse().map_err(|_| Problem::not_found())?;
    let found = match domain.parse() {
        Ok(domain) => db::domain(&state.db, domain)
            .await?
            .filter(|domain| domain.server_id == id && domain.status != Status::Deleting),
        Err(_) => None,
    };
    // Their own record, made with their own token. A key is held to what it was made for.
    let own = matches!(credential, Credential::Session(_))
        && found
            .as_ref()
            .is_some_and(|domain| domain.credential_owner == Some(caller.id()));
    let name = if own {
        kurogane_db::servers::find(&state.db, id)
            .await?
            .ok_or_else(Problem::not_found)?
            .name
    } else {
        let (server, _) = load_for(&state, &caller, id, Permission::NetworkWrite).await?;
        server.name
    };
    let domain = found.ok_or_else(Problem::not_found)?;
    let note = Note::server(
        &actor,
        "domain.delete",
        Some(ActivityArea::Settings),
        id,
        &name,
    )
    .with("hostname", domain.hostname);
    if !db::mark_deleting(&state.db, domain.id, Some(&note)).await? {
        return Err(Problem::not_found());
    }
    state.domains.wake();
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::{parse_target, reserved};

    #[test]
    fn a_reserved_name_covers_what_is_below_it() {
        let more = vec!["shop".to_owned()];
        for name in ["www", "a.mail", "shop", "x.y.shop", "panel"] {
            assert!(reserved(name, &more), "{name}");
        }
        for name in ["mailbox", "email", "mail.a", "shopping"] {
            assert!(!reserved(name, &more), "{name}");
        }
    }

    #[test]
    fn a_target_is_an_address_or_a_host_name() {
        assert_eq!(parse_target("2001:DB8::1").as_deref(), Some("2001:db8::1"));
        assert_eq!(
            parse_target("Node.Example.net.").as_deref(),
            Some("node.example.net")
        );
        for bad in ["", "a b", "999.1.2.3", "a..b", "-a.b", "http://x"] {
            assert_eq!(parse_target(bad), None, "{bad}");
        }
    }
}
