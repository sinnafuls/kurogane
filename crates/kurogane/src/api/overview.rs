//! The admin overview, from `docs/api/more-tools.md`.

use axum::{Json, extract::State};
use kurogane_core::api::{
    BackupTotals, Capacity, NodeCounts, NodeOverview, NodeState, Overview, PortCounts, ServerCounts,
};
use kurogane_db::overview;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{AppState, Problem, auth::AdminUser};

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(get_overview))
}

/// What the whole panel holds.
#[utoipa::path(
    get,
    path = "/admin/overview",
    tag = "nodes",
    responses(
        (status = 200, description = "The counts", body = Overview),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_overview(
    _: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Overview>, Problem> {
    let (nodes, groups, totals) = overview::read(&state.db).await?;
    let mut servers = ServerCounts::default();
    for group in &groups {
        let count = group.count;
        servers.total += count;
        if group.suspended {
            servers.suspended += count;
        }
        if !state.hub.is_online(group.node_id) {
            servers.unknown += count;
        } else if group.asleep {
            servers.asleep += count;
        } else {
            match group.state.as_str() {
                "running" => servers.running += count,
                "offline" => servers.offline += count,
                "crashed" => servers.crashed += count,
                _ => {}
            }
        }
    }
    let mut counts = NodeCounts::default();
    let mut ports = PortCounts::default();
    let per_node = nodes
        .into_iter()
        .map(|node| {
            let status = match (node.enrolled, state.hub.is_online(node.id)) {
                (false, _) => NodeState::Pending,
                (true, true) => NodeState::Online,
                (true, false) => NodeState::Offline,
            };
            let usage = (status == NodeState::Online)
                .then(|| state.hub.usage(node.id))
                .flatten();
            let its = || groups.iter().filter(|group| group.node_id == node.id);
            counts.total += 1;
            counts.online += i64::from(status == NodeState::Online);
            ports.used += node.ports_used;
            ports.total += node.ports_total;
            NodeOverview {
                servers: its().map(|group| group.count).sum(),
                ports: PortCounts {
                    used: node.ports_used,
                    total: node.ports_total,
                },
                memory: Capacity {
                    used: usage.as_ref().map(|usage| usage.memory_bytes),
                    allocated: its().map(|group| group.memory_bytes).sum(),
                    total: node.memory_bytes,
                },
                disk: Capacity {
                    used: usage.as_ref().map(|usage| usage.disk_bytes),
                    allocated: its().map(|group| group.disk_bytes).sum(),
                    total: node.disk_bytes,
                },
                id: node.id,
                name: node.name,
                state: status,
            }
        })
        .collect();
    Ok(Json(Overview {
        servers,
        users: totals.users,
        nodes: counts,
        databases: totals.databases,
        backups: BackupTotals {
            count: totals.backups,
            size_bytes: totals.backup_bytes,
        },
        ports,
        per_node,
    }))
}
