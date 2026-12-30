//! The icon that a server shows in the game's list, as `docs/api/game-tools.md` describes it.

use std::io::Cursor;

use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, State, rejection::BytesRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use kurogane_core::{ErrorCode, FieldError, Permission, account::ActivityArea};
use kurogane_db::{
    audit::{self, Note},
    servers::ServerRow,
};
use utoipa_axum::{
    router::{OpenApiRouter, UtoipaMethodRouterExt},
    routes,
};

use super::{Id, node_offline, tools};
use crate::{AppState, Problem, auth::CurrentUser};

const PATH: &str = "server-icon.png";
const SIDE: u32 = 64;
const MAX_BYTES: usize = 256 * 1024;

pub(super) fn router() -> OpenApiRouter<AppState> {
    let limit = DefaultBodyLimit::max(MAX_BYTES);
    OpenApiRouter::new().routes(routes!(get_icon, put_icon, delete_icon).layer(limit))
}

/// The picture of a 64 by 64 PNG, written anew: nothing else of the file is kept.
fn anew(file: &[u8]) -> Option<Vec<u8>> {
    let limits = png::Limits { bytes: 1024 * 1024 };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(file), limits);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let header = decoder.read_header_info().ok()?;
    if (header.width, header.height) != (SIDE, SIDE) {
        return None;
    }
    let mut reader = decoder.read_info().ok()?;
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut pixels).ok()?;
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, SIDE, SIDE);
    encoder.set_color(frame.color_type);
    encoder.set_depth(frame.bit_depth);
    encoder
        .write_header()
        .ok()?
        .write_image_data(pixels.get(..frame.buffer_size())?)
        .ok()?;
    Some(out)
}

/// The icon.
#[utoipa::path(
    get,
    path = "/servers/{id}/icon",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The PNG", body = Vec<u8>, content_type = "image/png"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or no icon", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not a Minecraft Java server", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_icon(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
) -> Result<Response, Problem> {
    let row = tools::minecraft(&state, &current, id, Permission::FilesRead).await?;
    let file = tools::read_one(&state, row.id, PATH, tools::READ_BYTES)
        .await?
        // Another program's file, so it is read like an upload before anyone sees it.
        .and_then(|file| anew(&file.data))
        .ok_or_else(Problem::not_found)?;
    Ok(([(header::CONTENT_TYPE, "image/png")], file).into_response())
}

/// Records what the node is about to be asked to do.
async fn record(
    state: &AppState,
    current: &CurrentUser,
    row: &ServerRow,
    action: &'static str,
) -> Result<(), Problem> {
    if !state.hub.is_online(row.node_id) {
        return Err(node_offline());
    }
    let area = Some(ActivityArea::Files);
    let note = Note::server(&current.actor, action, area, row.id, &row.name);
    audit::add(&state.db, &note).await?;
    Ok(())
}

/// Set the icon.
#[utoipa::path(
    put,
    path = "/servers/{id}/icon",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    request_body(content = Vec<u8>, content_type = "image/png"),
    responses(
        (status = 204, description = "It shows after a restart"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not a Minecraft Java server, or it is being installed", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "Larger than 256 KiB", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Not a PNG of 64 by 64", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn put_icon(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    body: Result<Bytes, BytesRejection>,
) -> Result<StatusCode, Problem> {
    let row = tools::minecraft(&state, &current, id, Permission::FilesWrite).await?;
    let body = body.map_err(|_| {
        Problem::new(
            ErrorCode::PayloadTooLarge,
            "The icon is larger than 256 KiB.",
        )
    })?;
    let icon = anew(&body).ok_or_else(|| {
        Problem::validation(vec![FieldError {
            field: "icon".to_owned(),
            message: "Choose a PNG of 64 by 64 pixels.".to_owned(),
        }])
    })?;
    tools::writable(&state, &row).await?;
    let old = tools::read_one(&state, row.id, PATH, 1).await?;
    record(&state, &current, &row, "icon.update").await?;
    let version = old.as_ref().map(|file| file.version.as_str());
    tools::write(&state, &current, &row, PATH, version, icon).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Remove the icon.
#[utoipa::path(
    delete,
    path = "/servers/{id}/icon",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 204, description = "Gone"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not a Minecraft Java server, or it is being installed", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_icon(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    let row = tools::minecraft(&state, &current, id, Permission::FilesWrite).await?;
    tools::writable(&state, &row).await?;
    record(&state, &current, &row, "icon.remove").await?;
    tools::remove(&state, row.id, vec![PATH.to_owned()], false).await?;
    Ok(StatusCode::NO_CONTENT)
}
