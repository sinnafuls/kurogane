//! The Extensions page of the admins, as `docs/api/extensions.md` describes it.

use std::{collections::BTreeSet, time::Duration};

use axum::{
    Json,
    body::Bytes,
    extract::{Path, Request, State},
    http::{StatusCode, header},
};
use kurogane_core::{
    ErrorCode, FieldError,
    extensions::{
        BundledExtension, CallExtension, CallResult, Extension, ExtensionSlot, Extensions,
        Inspection, InstallExtension, PersonExtensions, SlotKind, UpdateExtension,
    },
};
use kurogane_db::extensions as db;
use serde_json::{Map, Value};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    AppState, Problem,
    auth::{AdminSession, AdminUser, CurrentUser},
    extensions::{self, Run, Who, package},
    extract::ApiJson,
};

const UPLOAD_DEADLINE: Duration = Duration::from_secs(60);
const MAX_METHOD_CHARS: usize = 64;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_extensions, install_extension))
        .routes(routes!(inspect_extension))
        .routes(routes!(inspect_bundled))
        .routes(routes!(update_extension, remove_extension))
        .routes(routes!(call_extension_as_admin))
        .routes(routes!(person_extensions))
        .routes(routes!(call_extension_as_person))
}

fn on_package(message: String) -> Problem {
    Problem::validation(vec![FieldError {
        field: "package".into(),
        message,
    }])
}

fn shown(row: db::Row) -> Extension {
    let manifest = extensions::manifest_or_bare(&row);
    Extension {
        settings: extensions::settings_of(&manifest, &row),
        grants: extensions::grants_of(&row.grants),
        id: row.id,
        name: manifest.name,
        version: manifest.version,
        description: manifest.description,
        author: manifest.author,
        licence: manifest.licence,
        slots: manifest.slots,
        actions: manifest.actions,
        enabled: row.enabled,
        last_error: row.last_error,
        failed_at: row.failed_at,
        setting_fields: manifest.settings,
        hash: row.hash,
        installed_at: row.installed_at,
    }
}

async fn find(state: &AppState, id: &str) -> Result<db::Row, Problem> {
    db::find(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)
}

/// The installed extensions, and those that ship with the panel.
#[utoipa::path(
    get,
    path = "/admin/extensions",
    tag = "extensions",
    responses(
        (status = 200, description = "The extensions", body = Extensions),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_extensions(
    State(state): State<AppState>,
    _: AdminUser,
) -> Result<Json<Extensions>, Problem> {
    let installed: Vec<Extension> = db::list(&state.db).await?.into_iter().map(shown).collect();
    let bundled = extensions::bundled(&state)
        .iter()
        .map(|one| BundledExtension {
            id: one.manifest.id.clone(),
            name: one.manifest.name.clone(),
            version: one.manifest.version.clone(),
            description: one.manifest.description.clone(),
            installed_version: installed
                .iter()
                .find(|found| found.id == one.manifest.id)
                .map(|found| found.version.clone()),
        })
        .collect();
    Ok(Json(Extensions {
        safe_mode: extensions::safe_mode(&state),
        installed,
        bundled,
    }))
}

async fn inspected(state: &AppState, bytes: Bytes) -> Result<Json<Inspection>, Problem> {
    let (id, pending) = extensions::inspect(state, bytes)
        .await
        .map_err(on_package)?;
    let installed = db::find(&state.db, &pending.manifest.id).await?;
    let had = installed
        .as_ref()
        .map(|row| extensions::grants_of(&row.grants));
    let replaces = installed.map(|row| extensions::manifest_or_bare(&row).version);
    let new_grants = pending
        .manifest
        .grants
        .iter()
        .copied()
        .filter(|grant| had.as_ref().is_none_or(|had| !had.contains(grant)))
        .collect();
    Ok(Json(Inspection {
        id,
        manifest: pending.manifest,
        hash: pending.hash,
        replaces,
        new_grants,
    }))
}

/// Read a package, before it is installed.
#[utoipa::path(
    post,
    path = "/admin/extensions/inspect",
    tag = "extensions",
    request_body(content = Vec<u8>, content_type = "application/octet-stream", description = "The zip, at most 8 MiB"),
    responses(
        (status = 200, description = "What it is, kept for 15 minutes", body = Inspection),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The package is larger than 8 MiB", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as application/octet-stream", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The package is not acceptable", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn inspect_extension(
    State(state): State<AppState>,
    _: AdminSession,
    request: Request,
) -> Result<Json<Inspection>, Problem> {
    let sent = request.headers().get(header::CONTENT_TYPE);
    if sent.is_none_or(|kind| kind.as_bytes() != b"application/octet-stream") {
        return Err(Problem::new(
            ErrorCode::UnsupportedMediaType,
            "Send the zip as application/octet-stream.",
        ));
    }
    let body = axum::body::to_bytes(request.into_body(), package::MAX_PACKAGE);
    let bytes = tokio::time::timeout(UPLOAD_DEADLINE, body)
        .await
        .map_err(|_| {
            Problem::new(
                ErrorCode::RequestTimeout,
                "The request took too long to arrive. Try again.",
            )
        })?
        .map_err(|_| {
            Problem::new(
                ErrorCode::PayloadTooLarge,
                "The package is larger than 8 MiB.",
            )
        })?;
    inspected(&state, bytes).await
}

/// Read one of the packages that ship with the panel.
#[utoipa::path(
    post,
    path = "/admin/extensions/bundled/{id}/inspect",
    tag = "extensions",
    params(("id" = String, Path, description = "The bundled extension")),
    responses(
        (status = 200, description = "What it is, kept for 15 minutes", body = Inspection),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin, or there is no such package", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The package is not acceptable", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn inspect_bundled(
    State(state): State<AppState>,
    _: AdminSession,
    Path(id): Path<String>,
) -> Result<Json<Inspection>, Problem> {
    let bytes = extensions::bundled(&state)
        .iter()
        .find(|one| one.manifest.id == id)
        .map(|one| one.bytes.clone())
        .ok_or_else(Problem::not_found)?;
    inspected(&state, bytes).await
}

/// Install a package that was read, or update the one that is installed.
#[utoipa::path(
    post,
    path = "/admin/extensions",
    tag = "extensions",
    request_body = InstallExtension,
    responses(
        (status = 201, description = "The extension", body = Extension),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin, or the inspection has expired", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The grants are not those of the package", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn install_extension(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    ApiJson(request): ApiJson<InstallExtension>,
) -> Result<(StatusCode, Json<Extension>), Problem> {
    let pending = extensions::inspection(&state, request.inspection).ok_or_else(|| {
        Problem::new(
            ErrorCode::NotFound,
            "The package is no longer held. Choose it again.",
        )
    })?;
    let manifest = &pending.manifest;
    let approved: BTreeSet<_> = request.grants.iter().collect();
    if approved != manifest.grants.iter().collect() {
        return Err(Problem::new(
            ErrorCode::GrantsChanged,
            "The grants to approve are not those of the package.",
        ));
    }
    let grants: Vec<String> = manifest
        .grants
        .iter()
        .map(|grant| grant.as_str().to_owned())
        .collect();
    let note = |action| {
        extensions::note(&admin.actor, action, &manifest.id, &manifest.name)
            .with("version", manifest.version.as_str())
            .with("grants", grants.clone())
    };
    let written = serde_json::to_string(manifest).map_err(|e| Problem::internal(&e))?;
    let new = db::New {
        id: &manifest.id,
        version: &manifest.version,
        manifest: &written,
        package: &pending.bytes,
        hash: &pending.hash,
        grants: &grants,
    };
    let (installed, updated) = (note("extension.install"), note("extension.update"));
    db::install(&state.db, &new, &installed, &updated).await?;
    extensions::forget_inspection(&state, request.inspection);
    extensions::prune(&state).await?;
    let row = find(&state, &manifest.id).await?;
    Ok((StatusCode::CREATED, Json(shown(row))))
}

/// The settings to store, checked against what the extension has.
fn checked_settings(
    row: &db::Row,
    settings: &Map<String, Value>,
) -> Result<Map<String, Value>, Problem> {
    let manifest = extensions::manifest_or_bare(row);
    let errors: Vec<FieldError> = settings
        .iter()
        .filter_map(|(key, value)| {
            let message = match manifest.settings.iter().find(|field| field.key == *key) {
                None => "There is no such setting.",
                Some(field) if !package::fits(field.kind, value) => {
                    "This is not a value of its kind, or a text of over 1000 characters."
                }
                Some(_) => return None,
            };
            Some(FieldError {
                field: format!("settings.{key}"),
                message: message.into(),
            })
        })
        .collect();
    if errors.is_empty() {
        Ok(settings.clone())
    } else {
        Err(Problem::validation(errors))
    }
}

/// Switch an extension on or off, or change its settings.
#[utoipa::path(
    patch,
    path = "/admin/extensions/{ext}",
    tag = "extensions",
    params(("ext" = String, Path, description = "The extension")),
    request_body = UpdateExtension,
    responses(
        (status = 200, description = "The extension", body = Extension),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin, or there is no such extension", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A setting is wrong", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_extension(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<UpdateExtension>,
) -> Result<Json<Extension>, Problem> {
    let row = find(&state, &id).await?;
    let name = extensions::manifest_or_bare(&row).name;
    let settings = request
        .settings
        .as_ref()
        .map(|settings| checked_settings(&row, settings))
        .transpose()?
        .filter(|settings| !settings.is_empty());
    let switched = request.enabled.map(|enabled| {
        let action = if enabled {
            "extension.enable"
        } else {
            "extension.disable"
        };
        (enabled, extensions::note(&admin.actor, action, &id, &name))
    });
    let settings = settings.map(|settings| {
        // Their names only: the values are the extension's business.
        let keys: Vec<&String> = settings.keys().collect();
        let note = extensions::note(&admin.actor, "extension.settings", &id, &name)
            .with("settings", serde_json::json!(keys));
        (Value::Object(settings).to_string(), note)
    });
    let found = db::update(
        &state.db,
        &id,
        switched.as_ref().map(|(enabled, note)| (*enabled, note)),
        settings
            .as_ref()
            .map(|(value, note)| (value.as_str(), note)),
    )
    .await?;
    if !found {
        return Err(Problem::not_found());
    }
    extensions::phrases::reload(&state).await;
    crate::status::changed(&state);
    Ok(Json(shown(find(&state, &id).await?)))
}

/// Remove an extension and all that it keeps.
#[utoipa::path(
    delete,
    path = "/admin/extensions/{ext}",
    tag = "extensions",
    params(("ext" = String, Path, description = "The extension")),
    responses(
        (status = 204, description = "It is gone"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin, or there is no such extension", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn remove_extension(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    Path(id): Path<String>,
) -> Result<StatusCode, Problem> {
    let row = find(&state, &id).await?;
    let name = extensions::manifest_or_bare(&row).name;
    let note = extensions::note(&admin.actor, "extension.remove", &id, &name);
    if !db::delete(&state.db, &id, &note).await? {
        return Err(Problem::not_found());
    }
    extensions::prune(&state).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) fn check_method(request: &CallExtension) -> Result<(), Problem> {
    let chars = request.method.chars().count();
    if chars == 0 || chars > MAX_METHOD_CHARS {
        return Err(Problem::validation(vec![FieldError {
            field: "method".into(),
            message: "Use from 1 to 64 characters.".into(),
        }]));
    }
    Ok(())
}

/// Call an extension without a server, from its page for admins.
#[utoipa::path(
    post,
    path = "/admin/extensions/{ext}/call",
    tag = "extensions",
    params(("ext" = String, Path, description = "The extension")),
    request_body = CallExtension,
    responses(
        (status = 200, description = "What it answered", body = CallResult),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin, or there is no such extension or it is off", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The extension refused", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many run at once, or the caller has made too many calls", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "The extension failed", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn call_extension_as_admin(
    State(state): State<AppState>,
    AdminUser { caller, actor, .. }: AdminUser,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<CallExtension>,
) -> Result<Json<CallResult>, Problem> {
    check_method(&request)?;
    extensions::count_call(&state, caller.id())?;
    let row = extensions::enabled(&state, &id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let run = Run::Call {
        method: request.method,
        input: request.input,
        person: (true, Vec::new()),
    };
    let who = Who::Person { caller, actor };
    let result = extensions::invoke(&state, row, run, None, who).await?;
    Ok(Json(CallResult { result }))
}

/// The pages that extensions have for whoever is signed in.
#[utoipa::path(
    get,
    path = "/extensions",
    tag = "extensions",
    responses(
        (status = 200, description = "Of those that are on", body = PersonExtensions),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn person_extensions(
    State(state): State<AppState>,
    CurrentUser { .. }: CurrentUser,
) -> Result<Json<PersonExtensions>, Problem> {
    let rows = if extensions::safe_mode(&state) {
        Vec::new()
    } else {
        db::list(&state.db).await?
    };
    let mut items = Vec::new();
    for row in rows.into_iter().filter(|row| row.enabled) {
        let Some(manifest) = extensions::manifest_of(&row) else {
            continue;
        };
        for slot in manifest.slots {
            if slot.slot == SlotKind::PersonPage {
                items.push(ExtensionSlot {
                    extension: row.id.clone(),
                    name: manifest.name.clone(),
                    slot: slot.slot,
                    title: slot.title,
                    page: format!("/extension-files/{}/{}", row.hash, slot.page),
                });
            }
        }
    }
    Ok(Json(PersonExtensions { items }))
}

/// Call an extension without a server, from its page for whoever is signed in.
#[utoipa::path(
    post,
    path = "/extensions/{ext}/call",
    tag = "extensions",
    params(("ext" = String, Path, description = "The extension")),
    request_body = CallExtension,
    responses(
        (status = 200, description = "What it answered", body = CallResult),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "From another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such extension, it is off, or it has no page for people", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The extension refused", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many run at once, or the caller has made too many calls", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "The extension failed", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn call_extension_as_person(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<CallExtension>,
) -> Result<Json<CallResult>, Problem> {
    check_method(&request)?;
    extensions::count_call(&state, caller.id())?;
    let row = extensions::enabled(&state, &id)
        .await?
        .filter(|row| {
            extensions::manifest_of(row).is_some_and(|manifest| {
                manifest
                    .slots
                    .iter()
                    .any(|slot| slot.slot == SlotKind::PersonPage)
            })
        })
        .ok_or_else(Problem::not_found)?;
    let run = Run::Call {
        method: request.method,
        input: request.input,
        // A key for some servers only is no admin of the panel.
        person: (
            caller.is_admin() && caller.server_limit().is_none(),
            Vec::new(),
        ),
    };
    let who = Who::Person { caller, actor };
    let result = extensions::invoke(&state, row, run, None, who).await?;
    Ok(Json(CallResult { result }))
}
