//! Searching for mods, plugins and packs for one server, as `docs/api/content.md` describes
//! it.

use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::header,
    response::{IntoResponse, Response},
};
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    changes::SoftwareKind,
    content::{ContentSearch, ContentVersion, Loader, Pack, PackDetails, PackVersion, Source},
};
use kurogane_db::{
    integrations::{self as db, Settings},
    servers::{self, ServerRow},
};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::{router::OpenApiRouter, routes};

use super::{Id, changes::version_in, conflict, forbidden, load_for};
use crate::{
    AppState, Problem,
    auth::{Caller, CurrentUser, Reach},
    content::{self, Fault, Fit, Kind, Search, Session, Version, pack},
    installed::Takes,
};

const MINECRAFT: &str = "minecraft-java";
/// The sources page through no more than this.
const MOST_PAGE: u32 = 50;
const MOST_TEXT: usize = 100;
/// The largest icon that is passed on.
const MOST_ICON_BYTES: u64 = 1024 * 1024;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(search_content))
        .routes(routes!(content_icon))
        .routes(routes!(list_versions))
        .routes(routes!(search_modpacks))
        .routes(routes!(get_modpack))
}

fn has(row: &ServerRow, capability: &str) -> bool {
    row.capabilities.iter().any(|c| c == capability)
}

fn invalid(field: &str, message: impl Into<String>) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.to_owned(),
        message: message.into(),
    }])
}

/// What one of these tools needs of a server: the permission, one of the capabilities and,
/// for Minecraft, a template the admin chose. With `mods.install` also that members may.
pub(crate) async fn gate(
    state: &AppState,
    caller: &Caller,
    id: uuid::Uuid,
    permission: Permission,
    capabilities: &[&str],
) -> Result<(ServerRow, Reach, Settings), Problem> {
    let (row, access) = load_for(state, caller, id, permission).await?;
    let settings = db::settings(&state.db).await?;
    if permission == Permission::ModsInstall && !settings.members_may_install && !access.is_admin()
    {
        return Err(forbidden());
    }
    if !capabilities.iter().any(|capability| has(&row, capability)) {
        return Err(conflict("This server's template does not take these."));
    }
    if let Some(chosen) = &settings.template_slugs
        && has(&row, MINECRAFT)
    {
        let template = servers::find_template(&state.db, row.template_id)
            .await?
            .ok_or_else(Problem::not_found)?;
        if !chosen.contains(&template.slug) {
            return Err(conflict(
                "Mods and plugins are not set up for this server's template.",
            ));
        }
    }
    Ok((row, access, settings))
}

#[derive(Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct Software {
    /// `paper`, `purpur`, `fabric`, `quilt`, `forge` or `neoforge`, where the server's settings
    /// do not tell.
    pub(super) loader: Option<String>,
    /// The Minecraft version, where the server's settings do not tell.
    pub(super) version: Option<String>,
}

/// What a server can load: what its template and variables say, and otherwise what the
/// caller gave.
pub(crate) async fn takes(
    state: &AppState,
    row: &ServerRow,
    loader: Option<&str>,
    version: Option<&str>,
) -> Result<Takes, Problem> {
    if has(row, "palworld") {
        return Ok(Takes {
            kind: Kind::Palworld,
            loader: None,
            minecraft: None,
        });
    }
    if has(row, "rust") && !has(row, MINECRAFT) {
        return Ok(Takes {
            kind: Kind::Rust,
            loader: None,
            minecraft: None,
        });
    }
    let template = servers::find_template(&state.db, row.template_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let detected = template
        .slug
        .strip_prefix("minecraft-")
        .and_then(Loader::parse);
    let variables = servers::variables(&state.db, row.id)
        .await?
        .into_iter()
        .collect();
    let loader = match (detected, loader) {
        (Some(loader), _) => Some(loader),
        (None, Some(name)) => {
            Some(Loader::parse(name).ok_or_else(|| invalid("loader", "There is no such loader."))?)
        }
        (None, None) => None,
    };
    let minecraft = match (version_in(&variables).filter(|v| is_release(v)), version) {
        (Some(version), _) => Some(version),
        (None, Some(version)) if is_release(version) => Some(version.to_owned()),
        (None, Some(_)) => return Err(invalid("version", "Give a Minecraft version.")),
        (None, None) => None,
    };
    let plugins = loader.map_or_else(|| has(row, "plugins"), Loader::takes_plugins);
    Ok(Takes {
        kind: if plugins { Kind::Plugins } else { Kind::Mods },
        loader,
        minecraft,
    })
}

/// 422 unless both the loader and the version are known, as installing needs them.
pub(super) fn known(takes: &Takes) -> Result<(), Problem> {
    if matches!(takes.kind, Kind::Palworld | Kind::Rust) {
        return Ok(());
    }
    let mut errors = Vec::new();
    let mut missing = |field: &str, message: &str| {
        errors.push(FieldError {
            field: field.to_owned(),
            message: message.to_owned(),
        });
    };
    if takes.loader.is_none() {
        missing("loader", "Say which loader the server runs.");
    }
    if takes.minecraft.is_none() {
        missing("version", "Say which Minecraft version the server runs.");
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Problem::validation(errors))
    }
}

/// A version number such as `1.21.1`, and no `latest`.
fn is_release(version: &str) -> bool {
    version.len() <= 32
        && version.starts_with(|c: char| c.is_ascii_digit())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// What a search and a list of versions are made for.
async fn fit(
    state: &AppState,
    row: &ServerRow,
    given: &Software,
) -> Result<(Kind, Option<Loader>, Option<String>), Problem> {
    let takes = takes(
        state,
        row,
        given.loader.as_deref(),
        given.version.as_deref(),
    )
    .await?;
    known(&takes)?;
    Ok((takes.kind, takes.loader, takes.minecraft))
}

pub(super) fn query<T>(query: Result<Query<T>, QueryRejection>) -> Result<T, Problem> {
    query.map(|Query(query)| query).map_err(|_| {
        Problem::new(
            ErrorCode::BadRequest,
            "The query is not in the expected format.",
        )
    })
}

fn parse_search(q: Option<&str>, page: Option<u32>) -> Result<(String, u32), Problem> {
    let text = q.unwrap_or_default().trim();
    if text.len() > MOST_TEXT || text.chars().any(char::is_control) {
        return Err(invalid("q", "Search for up to 100 characters."));
    }
    let page = page.unwrap_or(1);
    if !(1..=MOST_PAGE).contains(&page) {
        return Err(invalid("page", "Give a page from 1 to 50."));
    }
    Ok((text.to_owned(), page))
}

pub(super) fn count_search(state: &AppState, user: uuid::Uuid) -> Result<(), Problem> {
    state
        .sources
        .count_search(user)
        .map_err(Problem::rate_limited)
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct ContentQuery {
    q: Option<String>,
    /// From 1.
    page: Option<u32>,
    loader: Option<String>,
    version: Option<String>,
}

/// Search every enabled source for mods or plugins that fit the server.
#[utoipa::path(
    get,
    path = "/servers/{id}/content/search",
    tag = "content",
    params(("id" = Uuid, Path, description = "The server"), ContentQuery),
    responses(
        (status = 200, description = "20 of each source", body = ContentSearch),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`: the template takes none, or is not one the admin chose", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted, or the loader or version is not known", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many searches", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn search_content(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
    given: Result<Query<ContentQuery>, QueryRejection>,
) -> Result<Json<ContentSearch>, Problem> {
    let capabilities = ["mods", "plugins", "palworld", "rust"];
    let (row, ..) = gate(&state, &caller, id, Permission::FilesRead, &capabilities).await?;
    let given = query(given)?;
    let (text, page) = parse_search(given.q.as_deref(), given.page)?;
    let software = Software {
        loader: given.loader,
        version: given.version,
    };
    let (kind, loader, version) = fit(&state, &row, &software).await?;
    count_search(&state, caller.id())?;
    let search = Search {
        text: &text,
        fit: Fit {
            kind,
            loader,
            game_version: version.as_deref(),
        },
        page,
    };
    Ok(Json(content::search(&state, None, &search).await?))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct IconQuery {
    /// An `icon_url` of a search or a pack.
    url: String,
}

/// The type of an image, by its first bytes. No SVG, which can hold a script.
fn image_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

/// An icon of a source, so that the browser talks to no other site.
#[utoipa::path(
    get,
    path = "/servers/{id}/content/icon",
    tag = "content",
    params(("id" = Uuid, Path, description = "The server"), IconQuery),
    responses(
        (status = 200, description = "The image, at most 1 MiB", content_type = "image/png", body = Vec<u8>),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or no image that may be loaded there", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`: the template takes no mods", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn content_icon(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
    given: Result<Query<IconQuery>, QueryRejection>,
) -> Result<Response, Problem> {
    let capabilities = ["mods", "plugins", "palworld", MINECRAFT];
    gate(&state, &caller, id, Permission::FilesRead, &capabilities).await?;
    let url = query(given)?.url;
    let bytes = state
        .sources
        .icon(&url, MOST_ICON_BYTES)
        .await
        .map_err(|_| Problem::not_found())?;
    let kind = image_type(&bytes).ok_or_else(Problem::not_found)?;
    let headers = [
        (header::CONTENT_TYPE, kind),
        // CurseForge's data may be kept for this long.
        (header::CACHE_CONTROL, "private, max-age=300"),
    ];
    Ok((headers, bytes).into_response())
}

/// The versions of a project that fit the server, newest first.
#[utoipa::path(
    get,
    path = "/servers/{id}/content/projects/{source}/{project}/versions",
    tag = "content",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("source" = String, Path, description = "The source"),
        ("project" = String, Path, description = "The project"),
        Software,
    ),
    responses(
        (status = 200, description = "The versions", body = Vec<ContentVersion>),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or project, or the source is off", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`: the template takes none", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The loader or version is not known", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many requests", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
        (status = 503, description = "The source did not answer", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_versions(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Path((id, source, project)): Path<(String, String, String)>,
    given: Result<Query<Software>, QueryRejection>,
) -> Result<Json<Vec<ContentVersion>>, Problem> {
    let id = uuid::Uuid::parse_str(&id).map_err(|_| Problem::not_found())?;
    let capabilities = ["mods", "plugins", "palworld", "rust"];
    let (row, ..) = gate(&state, &caller, id, Permission::FilesRead, &capabilities).await?;
    let (kind, loader, version) = fit(&state, &row, &query(given)?).await?;
    let source = Source::parse(&source).ok_or_else(Problem::not_found)?;
    count_search(&state, caller.id())?;
    let session = content::open(&state, source).await?;
    let fit = Fit {
        kind,
        loader,
        game_version: version.as_deref(),
    };
    let versions = session
        .versions(&project, &fit)
        .await
        .map_err(|fault| fault.problem(source))?;
    Ok(Json(versions.into_iter().map(|v| v.info).collect()))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct PackQuery {
    q: Option<String>,
    /// Only this source.
    source: Option<String>,
    /// From 1.
    page: Option<u32>,
}

/// Search the sources for packs.
#[utoipa::path(
    get,
    path = "/servers/{id}/modpacks/search",
    tag = "content",
    params(("id" = Uuid, Path, description = "The server"), PackQuery),
    responses(
        (status = 200, description = "20 of each source", body = ContentSearch),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`: not a Minecraft server, or not one the admin chose", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many searches", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn search_modpacks(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
    given: Result<Query<PackQuery>, QueryRejection>,
) -> Result<Json<ContentSearch>, Problem> {
    gate(&state, &caller, id, Permission::FilesRead, &[MINECRAFT]).await?;
    let given = query(given)?;
    let (text, page) = parse_search(given.q.as_deref(), given.page)?;
    let only = given
        .source
        .map(|name| {
            Source::parse(&name).ok_or_else(|| invalid("source", "There is no such source."))
        })
        .transpose()?;
    count_search(&state, caller.id())?;
    let search = Search {
        text: &text,
        fit: Fit {
            kind: Kind::Modpacks,
            loader: None,
            game_version: None,
        },
        page,
    };
    Ok(Json(content::search(&state, only, &search).await?))
}

pub(super) fn pack_version(version: &Version) -> PackVersion {
    let info = &version.info;
    PackVersion {
        id: info.id.clone(),
        name: info.name.clone(),
        channel: info.channel,
        published_at: info.published_at,
        minecraft: info.game_versions.first().cloned(),
        loader: info.loaders.iter().find_map(|name| Loader::parse(name)),
    }
}

fn unreadable(say: impl std::fmt::Display) -> Problem {
    Problem::new(ErrorCode::Unavailable, say.to_string())
}

/// What the manifest inside a `.mrpack` or CurseForge `.zip` says: the loader, its version
/// and the memory asked for.
async fn read_manifest(
    state: &AppState,
    source: Source,
    version: &Version,
) -> Result<Option<(Option<String>, Option<Loader>, Option<String>, Option<u64>)>, Problem> {
    let Some(download) = version.download("pack") else {
        // Blocked, so nothing of it can be read.
        return Ok(None);
    };
    // shortcut: a pack past the cap is shown without its loader version and memory; upgrade
    // when the install reads archives from disk and can give them.
    if download.max_bytes > pack::MOST_ARCHIVE_BYTES {
        return Ok(None);
    }
    let _turn = state
        .sources
        .reading
        .acquire()
        .await
        .map_err(|e| Problem::internal(&anyhow::Error::new(e)))?;
    let key = content::download_key(state, source)
        .await
        .filter(|_| download.key_from.is_some());
    let archive = state
        .sources
        .fetch(
            &download.url,
            content::FILE_HOSTS,
            download.max_bytes,
            &download.hashes,
            key,
        )
        .await
        .map_err(unreadable)?;
    let read = tokio::task::spawn_blocking(move || {
        if source == Source::Modrinth {
            let json = pack::read_entry(&archive, pack::MODRINTH_INDEX)?;
            pack::parse_index(&json).map(|i| (i.minecraft, i.loader, i.loader_version, None))
        } else {
            let json = pack::read_entry(&archive, pack::CURSEFORGE_MANIFEST)?;
            pack::parse_manifest(&json)
                .map(|m| (m.minecraft, m.loader, m.loader_version, m.memory_bytes))
        }
    })
    .await
    .map_err(|e| Problem::internal(&e))?;
    read.map(Some).map_err(unreadable)
}

async fn details(
    state: &AppState,
    session: &Session<'_>,
    project: &str,
    version: &Version,
    memory_limit: u64,
) -> Result<PackDetails, Problem> {
    let source = session.source();
    let listed = pack_version(version);
    let (mut minecraft, mut loader) = (listed.minecraft, listed.loader);
    let (mut loader_version, mut memory_bytes, mut java) = (None, None, None);
    if source == Source::Ftb {
        let needs = session
            .ftb_needs(project, &listed.id)
            .await
            .map_err(|fault: Fault| fault.problem(source))?;
        (loader_version, memory_bytes, java) =
            (needs.loader_version, needs.memory_bytes, needs.java);
    } else if let Some(read) = read_manifest(state, source, version).await? {
        minecraft = read.0.or(minecraft);
        loader = read.1.or(loader);
        (loader_version, memory_bytes) = (read.2, read.3);
    }
    if java.is_none()
        && let Some(minecraft) = &minecraft
    {
        // What Mojang names for the version. A list that cannot be had leaves it unsaid.
        java = state
            .software
            .java_of(SoftwareKind::Vanilla, minecraft)
            .await
            .unwrap_or_default()
            .and_then(|java| u16::try_from(java).ok());
    }
    Ok(PackDetails {
        version_id: listed.id,
        java,
        memory_too_low: memory_bytes.is_some_and(|asked| memory_limit < asked),
        minecraft,
        loader,
        loader_version,
        memory_bytes,
    })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct DetailsQuery {
    /// The version whose details to give; the newest release when left out.
    version: Option<String>,
}

/// A pack, its versions and what one of them needs.
#[utoipa::path(
    get,
    path = "/servers/{id}/modpacks/{source}/{project}",
    tag = "content",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("source" = String, Path, description = "The source"),
        ("project" = String, Path, description = "The pack"),
        DetailsQuery,
    ),
    responses(
        (status = 200, description = "The pack", body = Pack),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, pack or version, or the source is off", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`: not a Minecraft server", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many requests", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
        (status = 503, description = "The source did not answer, or the pack cannot be read", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_modpack(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Path((id, source, project)): Path<(String, String, String)>,
    given: Result<Query<DetailsQuery>, QueryRejection>,
) -> Result<Json<Pack>, Problem> {
    let id = uuid::Uuid::parse_str(&id).map_err(|_| Problem::not_found())?;
    let (row, ..) = gate(&state, &caller, id, Permission::FilesRead, &[MINECRAFT]).await?;
    let wanted = query(given)?.version;
    let source = Source::parse(&source).ok_or_else(Problem::not_found)?;
    count_search(&state, caller.id())?;
    let session = content::open(&state, source).await?;
    let failed = |fault: Fault| fault.problem(source);
    let found = session
        .project(Kind::Modpacks, &project)
        .await
        .map_err(failed)?;
    let all = Fit {
        kind: Kind::Modpacks,
        loader: None,
        game_version: None,
    };
    let versions = session.versions(&project, &all).await.map_err(failed)?;
    let chosen = match &wanted {
        Some(wanted) => match versions.iter().find(|v| v.info.id == *wanted) {
            Some(version) => Some(version.clone()),
            // Older than the list reaches.
            None => Some(session.version(&project, wanted).await.map_err(failed)?),
        },
        None => versions
            .iter()
            .find(|v| v.info.channel == kurogane_core::content::ReleaseChannel::Release)
            .or_else(|| versions.first())
            .cloned(),
    };
    let memory_limit = u64::try_from(row.limits.memory_bytes).unwrap_or_default();
    let details = match &chosen {
        Some(version) => Some(details(&state, &session, &project, version, memory_limit).await?),
        None => None,
    };
    Ok(Json(Pack {
        source,
        project_id: found.id,
        title: found.title,
        summary: found.summary,
        icon_url: found.icon_url,
        page_url: found.page_url,
        versions: versions.iter().map(pack_version).collect(),
        details,
    }))
}
