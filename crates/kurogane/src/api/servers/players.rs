//! Players of a Minecraft server, as `docs/api/game-tools.md` describes them.

use std::collections::{BTreeSet, HashMap};

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use kurogane_core::{
    ErrorCode, FieldError, Permission, account::ActivityArea, lifecycle::State as Lifecycle,
};
use kurogane_db::{
    audit::{self, Note},
    servers::ServerRow,
};
use kurogane_proto::v1::command::Action as Command;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, conflict, node_offline, tools};
use crate::{
    AppState, Problem,
    auth::CurrentUser,
    extract::ApiJson,
    game::players::{self, Item, Listed, Position},
    hub::{CommandError, time_from_millis},
};

/// Of the players with data, the latest by when they were seen.
const MAX_PLAYERS: usize = 200;
const LOG_BYTES: u32 = tools::READ_BYTES;
const MAX_REASON_CHARS: usize = 200;
const OPS: &str = "ops.json";
const WHITELIST: &str = "whitelist.json";
const BANS: &str = "banned-players.json";
const USERCACHE: &str = "usercache.json";

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_players))
        .routes(routes!(get_player))
        .routes(routes!(player_action))
        .routes(routes!(set_whitelist))
}

#[derive(Serialize, ToSchema)]
pub(super) struct Player {
    uuid: Uuid,
    name: Option<String>,
    online: bool,
    operator: bool,
    whitelisted: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    last_seen: Option<OffsetDateTime>,
    /// When the game last saved the player's data.
    #[serde(with = "time::serde::rfc3339::option")]
    saved_at: Option<OffsetDateTime>,
    health: Option<f64>,
    max_health: Option<f64>,
    food: Option<i64>,
    position: Option<Position>,
    dimension: Option<String>,
    mode: Option<&'static str>,
    level: Option<i64>,
    playtime_seconds: Option<u64>,
    deaths: Option<u64>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Players {
    items: Vec<Player>,
    /// How many are online. Null when it cannot be told.
    online: Option<usize>,
    max: Option<u32>,
    whitelist_enabled: bool,
    whitelist: Vec<Listed>,
    operators: Vec<Listed>,
    bans: Vec<Listed>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct PlayerDetails {
    #[serde(flatten)]
    player: Player,
    inventory: Vec<Item>,
    armor: Vec<Item>,
    offhand: Vec<Item>,
    ender_chest: Vec<Item>,
}

/// The game's lists, and the names they give.
struct Lists {
    operators: Vec<Listed>,
    whitelist: Vec<Listed>,
    bans: Vec<Listed>,
    names: HashMap<Uuid, String>,
}

impl Lists {
    async fn read(state: &AppState, server_id: Uuid) -> Result<Self, Problem> {
        let paths = [OPS, WHITELIST, BANS, USERCACHE]
            .map(str::to_owned)
            .to_vec();
        let files = tools::read(state, server_id, paths, tools::READ_BYTES, false).await?;
        let listed = |path: &str| {
            files
                .get(path)
                .map_or_else(Vec::new, |file| players::listed(&file.data))
        };
        let (operators, whitelist, bans) = (listed(OPS), listed(WHITELIST), listed(BANS));
        // The cache of names last, so that it wins.
        let names = [&operators, &whitelist, &bans, &listed(USERCACHE)]
            .into_iter()
            .flatten()
            .map(|entry| (entry.uuid, entry.name.clone()))
            .collect();
        Ok(Self {
            operators,
            whitelist,
            bans,
            names,
        })
    }

    fn uuid_of(&self, name: &str) -> Option<Uuid> {
        self.names
            .iter()
            .find(|(_, known)| known.eq_ignore_ascii_case(name))
            .map(|(uuid, _)| *uuid)
    }
}

/// Where a world keeps what it knows about its players.
struct Layout {
    data: String,
    stats: String,
    /// The data files, by player, with when each was saved.
    saved: HashMap<Uuid, i64>,
}

async fn layout(state: &AppState, server_id: Uuid, level: &str) -> Result<Layout, Problem> {
    // 26.x, and then what came before it.
    for (data, stats) in [("players/data", "players/stats"), ("playerdata", "stats")] {
        let data = format!("{level}/{data}");
        let saved: HashMap<_, _> = tools::list(state, server_id, &data)
            .await?
            .iter()
            .filter(|entry| tools::is_file(entry))
            .filter_map(|entry| {
                let uuid = entry.name.strip_suffix(".dat")?;
                let uuid = Uuid::try_parse(uuid).ok()?;
                Some((uuid, entry.modified_at_ms))
            })
            .collect();
        if !saved.is_empty() {
            return Ok(Layout {
                data,
                stats: format!("{level}/{stats}"),
                saved,
            });
        }
    }
    Ok(Layout {
        data: String::new(),
        stats: String::new(),
        saved: HashMap::new(),
    })
}

/// Who is online; None when the log does not tell.
async fn online(state: &AppState, row: &ServerRow) -> Result<Option<BTreeSet<String>>, Problem> {
    if tools::is_off(row) || row.state == Lifecycle::Installing {
        return Ok(Some(BTreeSet::new()));
    }
    let paths = vec!["logs/latest.log".to_owned()];
    let mut files = tools::read(state, row.id, paths, LOG_BYTES, true).await?;
    Ok(files.remove("logs/latest.log").and_then(|log| {
        let cut = log.size_bytes > log.data.len() as u64;
        players::online(&String::from_utf8_lossy(&log.data), cut)
    }))
}

/// The names of those who are online, for extensions. The caller has decided who may ask.
pub(crate) async fn online_players(
    state: &AppState,
    row: &ServerRow,
) -> Result<BTreeSet<String>, Problem> {
    if !row.capabilities.iter().any(|c| c == "minecraft-java") {
        return Err(conflict("This server is not a Minecraft Java server."));
    }
    online(state, row)
        .await?
        .ok_or_else(|| conflict("It cannot be told who is online."))
}

/// Reads the data and stats of these players.
async fn details(
    state: &AppState,
    server_id: Uuid,
    layout: &Layout,
    lists: &Lists,
    online: &BTreeSet<String>,
    uuids: &[Uuid],
) -> Result<Vec<PlayerDetails>, Problem> {
    let data = |uuid: &Uuid| format!("{}/{uuid}.dat", layout.data);
    let stats = |uuid: &Uuid| format!("{}/{uuid}.json", layout.stats);
    let saved = uuids.iter().filter(|u| layout.saved.contains_key(u));
    let paths = saved.flat_map(|u| [data(u), stats(u)]).collect();
    let files = tools::read(state, server_id, paths, tools::READ_BYTES, false).await?;
    Ok(uuids
        .iter()
        .map(|uuid| {
            let saved = files
                .get(&data(uuid))
                .and_then(|file| players::saved(&file.data))
                .unwrap_or_default();
            let stats = files
                .get(&stats(uuid))
                .and_then(|file| players::stats(&file.data));
            let name = lists.names.get(uuid).cloned().or(saved.name);
            let saved_at = layout.saved.get(uuid).map(|ms| time_from_millis(*ms));
            let among = |list: &[Listed]| list.iter().any(|entry| entry.uuid == *uuid);
            let player = Player {
                uuid: *uuid,
                online: name.as_ref().is_some_and(|n| online.contains(n)),
                name,
                operator: among(&lists.operators),
                whitelisted: among(&lists.whitelist),
                last_seen: saved.last_played.map(time_from_millis).or(saved_at),
                saved_at,
                health: saved.health,
                max_health: saved.max_health,
                food: saved.food,
                position: saved.position,
                dimension: saved.dimension,
                mode: saved.mode,
                level: saved.level,
                playtime_seconds: stats.map(|s| s.0),
                deaths: stats.map(|s| s.1),
            };
            PlayerDetails {
                player,
                inventory: saved.inventory,
                armor: saved.armor,
                offhand: saved.offhand,
                ender_chest: saved.ender_chest,
            }
        })
        .collect())
}

/// Players, who is online, and the game's lists.
#[utoipa::path(
    get,
    path = "/servers/{id}/players",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The players", body = Players),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not a Minecraft Java server", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_players(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
) -> Result<Json<Players>, Problem> {
    let row = tools::minecraft(&state, &current, id, Permission::FilesRead).await?;
    let properties = tools::properties(&state, row.id).await?;
    let lists = Lists::read(&state, row.id).await?;
    let layout = layout(&state, row.id, &tools::level_name(&properties)).await?;
    let online = online(&state, &row).await?;
    let names = online.clone().unwrap_or_default();

    let mut latest: Vec<_> = layout.saved.iter().map(|(u, at)| (*u, *at)).collect();
    // Those who are online come first: their data may be old, or not there yet.
    for name in &names {
        if let Some(uuid) = lists.uuid_of(name) {
            latest.retain(|(u, _)| *u != uuid);
            latest.push((uuid, i64::MAX));
        }
    }
    latest.sort_by_key(|(uuid, at)| (std::cmp::Reverse(*at), *uuid));
    latest.truncate(MAX_PLAYERS);
    let uuids: Vec<_> = latest.into_iter().map(|(uuid, _)| uuid).collect();
    let mut items: Vec<_> = details(&state, row.id, &layout, &lists, &names, &uuids)
        .await?
        .into_iter()
        .map(|d| d.player)
        .collect();
    items.sort_by_key(|p| (!p.online, std::cmp::Reverse(p.last_seen)));

    Ok(Json(Players {
        items,
        online: online.map(|o| o.len()),
        max: properties.get("max-players").and_then(|v| v.parse().ok()),
        whitelist_enabled: properties.get("white-list").is_some_and(|v| v == "true"),
        whitelist: lists.whitelist,
        operators: lists.operators,
        bans: lists.bans,
    }))
}

/// One player, with what they carry.
#[utoipa::path(
    get,
    path = "/servers/{id}/players/{uuid}",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server"), ("uuid" = Uuid, Path, description = "The player")),
    responses(
        (status = 200, description = "The player", body = PlayerDetails),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or player", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not a Minecraft Java server", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_player(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((id, uuid)): Path<(String, String)>,
) -> Result<Json<PlayerDetails>, Problem> {
    let id = Uuid::parse_str(&id).map_err(|_| Problem::not_found())?;
    let row = tools::minecraft(&state, &current, id, Permission::FilesRead).await?;
    let uuid = Uuid::try_parse(&uuid).map_err(|_| Problem::not_found())?;
    let properties = tools::properties(&state, row.id).await?;
    let lists = Lists::read(&state, row.id).await?;
    let layout = layout(&state, row.id, &tools::level_name(&properties)).await?;
    if !layout.saved.contains_key(&uuid) && !lists.names.contains_key(&uuid) {
        return Err(Problem::not_found());
    }
    let online = online(&state, &row).await?.unwrap_or_default();
    details(&state, row.id, &layout, &lists, &online, &[uuid])
        .await?
        .pop()
        .map(Json)
        .ok_or_else(Problem::not_found)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Kick,
    Ban,
    Unban,
    Op,
    Deop,
    Whitelist,
    Unwhitelist,
    Message,
    Teleport,
}

impl Action {
    fn recorded(self) -> &'static str {
        match self {
            Self::Kick => "player.kick",
            Self::Ban => "player.ban",
            Self::Unban => "player.unban",
            Self::Op => "player.op",
            Self::Deop => "player.deop",
            Self::Whitelist => "player.whitelist",
            Self::Unwhitelist => "player.unwhitelist",
            Self::Message => "player.message",
            Self::Teleport => "player.teleport",
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(untagged)]
pub(super) enum Target {
    Player(String),
    Position { x: f64, y: f64, z: f64 },
}

#[derive(Deserialize, ToSchema)]
pub(super) struct PlayerAction {
    action: Action,
    player: String,
    /// Also the text of a message.
    reason: Option<String>,
    to: Option<Target>,
}

fn invalid(field: &str, message: &str) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.to_owned(),
        message: message.to_owned(),
    }])
}

/// The console command of an action. Every part of it has been checked.
fn command(request: &PlayerAction) -> Result<String, Problem> {
    let name = |field: &str, name: &str| {
        players::name_is_valid(name)
            .then(|| name.to_owned())
            .ok_or_else(|| invalid(field, "This is not a player's name."))
    };
    let player = name("player", &request.player)?;
    let reason = request.reason.as_deref().map(str::trim).unwrap_or_default();
    if reason.chars().count() > MAX_REASON_CHARS
        || reason
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(invalid(
            "reason",
            "Write one line of at most 200 characters.",
        ));
    }
    let with_reason = |command: &str| format!("{command} {player} {reason}").trim().to_owned();
    Ok(match request.action {
        Action::Kick => with_reason("kick"),
        Action::Ban => with_reason("ban"),
        Action::Unban => format!("pardon {player}"),
        Action::Op => format!("op {player}"),
        Action::Deop => format!("deop {player}"),
        Action::Whitelist => format!("whitelist add {player}"),
        Action::Unwhitelist => format!("whitelist remove {player}"),
        Action::Message => {
            if reason.is_empty() {
                return Err(invalid("reason", "Write the message."));
            }
            with_reason("tell")
        }
        Action::Teleport => match &request.to {
            Some(Target::Player(to)) => format!("tp {player} {}", name("to", to)?),
            Some(Target::Position { x, y, z }) => {
                if [x, y, z].iter().any(|v| !v.is_finite() || v.abs() > 3e7) {
                    return Err(invalid("to", "This place is outside the world."));
                }
                format!("tp {player} {x:.3} {y:.3} {z:.3}")
            }
            None => return Err(invalid("to", "Say where to.")),
        },
    })
}

fn note(current: &CurrentUser, action: &'static str, row: &ServerRow) -> Note {
    let area = Some(ActivityArea::Console);
    Note::server(&current.actor, action, area, row.id, &row.name)
}

/// Records and sends one console command to a server that runs.
async fn send(state: &AppState, row: &ServerRow, note: &Note, text: String) -> Result<(), Problem> {
    if !state.hub.is_online(row.node_id) {
        return Err(node_offline());
    }
    audit::add(&state.db, note).await?;
    state
        .hub
        .command(row.id, Command::Input(text))
        .await
        .map_err(|error| match error {
            CommandError::NotConnected => node_offline(),
            _ => Problem::new(ErrorCode::Conflict, "The server did not take the command."),
        })
}

/// `yyyy-MM-dd HH:mm:ss +0000`, as the game writes the time of a ban.
fn stamp(at: OffsetDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} +0000",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

/// The change of one of the game's lists that an action makes on a server that is off.
async fn edit_list(
    state: &AppState,
    current: &CurrentUser,
    row: &ServerRow,
    request: &PlayerAction,
    note: &Note,
) -> Result<(), Problem> {
    let path = match request.action {
        Action::Ban | Action::Unban => BANS,
        Action::Op | Action::Deop => OPS,
        Action::Whitelist | Action::Unwhitelist => WHITELIST,
        _ => return Err(conflict("The server has to run for this.")),
    };
    tools::writable(state, row).await?;
    let lists = Lists::read(state, row.id).await?;
    let uuid = lists.uuid_of(&request.player).ok_or_else(|| {
        invalid(
            "player",
            "This player has never been here, so it must be done while the server runs.",
        )
    })?;
    let name = lists.names.get(&uuid).unwrap_or(&request.player);
    let mut entry = Map::from_iter([
        ("uuid".to_owned(), Value::from(uuid.to_string())),
        ("name".to_owned(), Value::from(name.as_str())),
    ]);
    let mut add = |key: &str, value: Value| {
        entry.insert(key.to_owned(), value);
    };
    let entry = match request.action {
        Action::Unban | Action::Deop | Action::Unwhitelist => None,
        Action::Op => {
            let properties = tools::properties(state, row.id).await?;
            let level = properties.get("op-permission-level");
            add(
                "level",
                level.and_then(|v| v.parse::<u8>().ok()).unwrap_or(4).into(),
            );
            add("bypassesPlayerLimit", false.into());
            Some(entry)
        }
        Action::Ban => {
            add("created", stamp(OffsetDateTime::now_utc()).into());
            add("source", "Panel".into());
            add("expires", "forever".into());
            let reason = request.reason.as_deref().map(str::trim).unwrap_or_default();
            let reason = if reason.is_empty() {
                "Banned by an operator."
            } else {
                reason
            };
            add("reason", reason.into());
            Some(entry)
        }
        _ => Some(entry),
    };
    let file = tools::text(state, row.id, path, tools::READ_BYTES as usize).await?;
    let old = file.as_ref().map(|f| f.text.as_bytes());
    let new = players::relisted(old, uuid, name, entry)
        .ok_or_else(|| conflict(format!("{path} is not a list that can be changed.")))?;
    audit::add(&state.db, note).await?;
    let version = file.as_ref().map(|f| f.version.as_str());
    tools::write(state, current, row, path, version, new)
        .await
        .map(drop)
}

/// Do something with a player.
#[utoipa::path(
    post,
    path = "/servers/{id}/players/actions",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = PlayerAction,
    responses(
        (status = 204, description = "Done"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The state does not allow this", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad name, reason or target", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn player_action(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<PlayerAction>,
) -> Result<StatusCode, Problem> {
    let row = tools::minecraft(&state, &current, id, Permission::ConsoleWrite).await?;
    let text = command(&request)?;
    let note =
        note(&current, request.action.recorded(), &row).with("player", request.player.as_str());
    if row.state == Lifecycle::Running {
        send(&state, &row, &note, text).await?;
    } else if tools::is_off(&row) {
        edit_list(&state, &current, &row, &request, &note).await?;
    } else {
        return Err(conflict("Wait until the server runs or is stopped."));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub(super) struct WhitelistSwitch {
    enabled: bool,
}

/// Turn the whitelist on or off.
#[utoipa::path(
    patch,
    path = "/servers/{id}/players/whitelist",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = WhitelistSwitch,
    responses(
        (status = 204, description = "Done"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The state does not allow this", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn set_whitelist(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<WhitelistSwitch>,
) -> Result<StatusCode, Problem> {
    let row = tools::minecraft(&state, &current, id, Permission::ConsoleWrite).await?;
    let note = note(&current, "player.whitelist", &row).with("enabled", request.enabled);
    if row.state == Lifecycle::Running {
        let switch = if request.enabled { "on" } else { "off" };
        send(&state, &row, &note, format!("whitelist {switch}")).await?;
    } else if tools::is_off(&row) {
        tools::writable(&state, &row).await?;
        audit::add(&state.db, &note).await?;
        let value = request.enabled.to_string();
        tools::set_property(&state, &current, &row, "white-list", &value).await?;
    } else {
        return Err(conflict("Wait until the server runs or is stopped."));
    }
    Ok(StatusCode::NO_CONTENT)
}
