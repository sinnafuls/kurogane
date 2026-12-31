//! Every operation of the API against everyone who could ask for it: nobody, sessions of every
//! relation to a server, members with each permission and with all but it, and API keys.
//!
//! Each row of [`table`] says what an operation needs. Who is refused sends a request that would
//! change something if it were let through, and nothing may change, the audit log included. Who
//! is let through sends one that gets past the permission check and changes as little as it can.

use std::collections::{BTreeMap, BTreeSet};

use axum::http::Method;
use kurogane_db::PgPool;
use kurogane_proto::v1::command::Action;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    backups, eggs, email, filenode::*, fleet::*, gateway::listening, people::*, servers::settle,
    socket, ssh_keys, support::*, templates,
};

const PERMISSIONS: [&str; 32] = [
    "console.read",
    "console.write",
    "power.start",
    "power.stop",
    "power.restart",
    "power.kill",
    "files.read",
    "files.write",
    "files.sftp",
    "startup.read",
    "startup.write",
    "startup.command",
    "backups.read",
    "backups.create",
    "backups.restore",
    "backups.download",
    "backups.delete",
    "backups.settings",
    "schedules.read",
    "schedules.write",
    "alerts.write",
    "network.read",
    "network.write",
    "databases.read",
    "databases.write",
    "databases.password",
    "mods.install",
    "members.manage",
    "activity.read",
    "server.rename",
    "server.reinstall",
    "server.delete",
];
const NEW_PASSWORD: &str = "another-long-password-7";

/// What an operation asks of whoever sends it.
#[derive(Clone, Copy)]
enum Need {
    /// No sign-in. Only nobody tries these.
    Public,
    /// A person signed in with a session; an API key never does.
    Account,
    /// Anyone signed in, keys included.
    SignedIn,
    /// Admins, and keys that act as one. `404` to others.
    Admin,
    /// Admin sessions only: users, invites, sign-in rules and a node's settings. `403` to every key.
    People,
    /// Making a server.
    Create,
    /// Being the server's owner, with a budget. Nobody here has one, so all are refused;
    /// `budgets.rs` has who is let through.
    BudgetOwner,
    /// Being able to see the server.
    See,
    /// All of these permissions on the server.
    Server(&'static [&'static str]),
    /// Being an admin, and with a key also these permissions.
    AdminOnly(&'static [&'static str]),
    /// `files.sftp`, and never with a key.
    SftpPassword,
    /// Anyone signed in; a key needs `network.write`. Which network they reach is in
    /// `private_networks.rs`.
    Networks,
    /// The same, and never with a key that is limited to some servers.
    NewNetwork,
}

#[derive(Clone)]
enum Body {
    None,
    Json(Value),
    Bytes(&'static str),
}

#[derive(Clone)]
struct Probe {
    path: String,
    body: Body,
}

struct Op {
    method: Method,
    /// The path as the API document writes it, without `/api/v1`.
    spec: &'static str,
    need: Need,
    /// Sent by who must be refused.
    real: Probe,
    /// Sent by who must be let through.
    harmless: Probe,
    /// What the harmless request answers once it is past the permission check.
    passes: &'static [u16],
}

impl Op {
    fn harmless(mut self, path: String, body: Body) -> Self {
        self.harmless = Probe { path, body };
        self
    }
}

fn op(
    method: Method,
    spec: &'static str,
    need: Need,
    path: impl Into<String>,
    body: Body,
    passes: &'static [u16],
) -> Op {
    let probe = Probe {
        path: path.into(),
        body,
    };
    Op {
        method,
        spec,
        need,
        real: probe.clone(),
        harmless: probe,
        passes,
    }
}

/// Two Cloudflare tokens, a shared domain and a name of the server on it.
async fn dns(pool: &PgPool, server: Uuid, owner: Uuid) -> [Uuid; 4] {
    let [token, own, shared, name] = [(); 4].map(|()| Uuid::now_v7());
    for (id, owner) in [(token, Option::None), (own, Some(owner))] {
        sqlx::query(
            "INSERT INTO dns_credentials (id, owner_id, name, last_four, tested_at) \
             VALUES ($1, $2, 'dns', 'abcd', now())",
        )
        .bind(id)
        .bind(owner)
        .execute(pool)
        .await
        .expect("a token");
    }
    sqlx::query(
        "INSERT INTO dns_zones (id, credential_id, zone_id, domain) \
         VALUES ($1, $2, 'zone', 'example.com')",
    )
    .bind(shared)
    .bind(token)
    .execute(pool)
    .await
    .expect("a shared domain");
    sqlx::query(
        "INSERT INTO server_domains \
             (id, server_id, credential_id, shared_zone_id, zone_id, hostname, kind, status) \
         VALUES ($1, $2, $3, $4, 'zone', 'kept.example.com', 'address', 'active')",
    )
    .bind(name)
    .bind(server)
    .bind(token)
    .bind(shared)
    .execute(pool)
    .await
    .expect("a name");
    [token, own, shared, name]
}

/// What the requests name.
#[derive(Default)]
struct Ids {
    server: Uuid,
    node: Uuid,
    spare_node: Uuid,
    job: Uuid,
    schedule: Uuid,
    /// A later version of the server's template, and two that no server uses.
    latest: Uuid,
    spare_template: Uuid,
    doomed_template: Uuid,
    /// The template groups, last first.
    groups: Vec<Uuid>,
    owner: Uuid,
    /// A member of the server, and someone who has nothing to do with it.
    target: Uuid,
    victim: Uuid,
    session: Uuid,
    key: Uuid,
    invite: Uuid,
    /// Replaced by a fresh invite before each request that withdraws one.
    fresh_invite: Uuid,
    /// A database of the server, on a host that nothing answers for.
    database: Uuid,
    /// A complete backup of the server.
    backup: Uuid,
    /// The panel's, and the owner's.
    storage: Uuid,
    own_storage: Uuid,
    /// The panel's notification target, and the owner's.
    target_hook: Uuid,
    own_hook: Uuid,
    /// The server's primary port, and a mount it does not have.
    port: Uuid,
    mount: Uuid,
    /// A Cloudflare token of the panel and one of the owner's, a shared domain and a name of the
    /// server on it.
    token: Uuid,
    own_token: Uuid,
    shared: Uuid,
    name: Uuid,
}

fn schedule(name: &str) -> Value {
    json!({
        "name": name,
        "cron": "0 4 * * *",
        "time_zone": "UTC",
        "enabled": false,
        "tasks": [{ "kind": "command", "value": "save-all", "delay_seconds": 0 }]
    })
}

fn hook(name: &str) -> Value {
    json!({
        "name": name,
        "channel": "webhook",
        "address": "https://hooks.invalid/in",
        "events": ["disk.low"]
    })
}

/// A notification target without an address.
async fn insert_hook(pool: &PgPool, owner: Option<Uuid>) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO notification_targets (id, owner_id, name, channel, address_hint, events) \
         VALUES ($1, $2, 'hook', 'webhook', 'hint', '{disk.low}')",
    )
    .bind(id)
    .bind(owner)
    .execute(pool)
    .await
    .expect("insert target");
    id
}

#[expect(clippy::too_many_lines, reason = "one row for each operation")]
fn table(ids: &Ids) -> Vec<Op> {
    use Body::{Bytes, Json, None};
    use Need::{
        Account, Admin, AdminOnly, BudgetOwner, Create, Networks, NewNetwork, People, Public, See,
        Server, SftpPassword, SignedIn,
    };

    let get = |spec, need, path: String| op(Method::GET, spec, need, path, None, &[200]);
    let no_backup = |rest: &str| format!("/servers/{}/backups/{}{rest}", ids.server, Uuid::nil());
    let server = |rest: &str| format!("/servers/{}{rest}", ids.server);
    let nodes = |rest: &str| format!("/admin/nodes{rest}");
    let node = format!("/admin/nodes/{}", ids.node);
    let spare = format!("/admin/nodes/{}", ids.spare_node);
    let template = |id: Uuid| format!("/admin/templates/{id}");
    // None where the table is only read for its operations.
    let group = ids.groups.first().copied().unwrap_or_default();
    let victim = format!("/admin/users/{}", ids.victim);
    let link = || json!({ "token": "A".repeat(43) });
    let new_server = json!({
        "name": "another",
        "template_id": ids.latest,
        "node_id": ids.node,
        "limits": { "memory_bytes": GIB, "cpu_percent": 100, "disk_bytes": GIB },
        "variables": {}
    });
    let nameless = {
        let mut body = new_server.clone();
        body["name"] = json!("");
        body
    };
    let mut saved = templates::tiny();
    saved["description"] = json!("saved by the matrix");
    let power = |permission: &'static [&'static str], action: &str| {
        op(
            Method::POST,
            "/servers/{id}/power",
            Server(permission),
            server("/power"),
            Json(json!({ "action": action })),
            &[202, 409],
        )
    };
    let change = |rest: &str, spec, body: Value| {
        op(
            Method::POST,
            spec,
            Server(&["files.write"]),
            server(rest),
            Json(body),
            &[204],
        )
    };

    vec![
        // Databases and their hosts.
        get(
            "/servers/{id}/databases",
            Server(&["databases.read"]),
            server("/databases"),
        ),
        op(
            Method::POST,
            "/servers/{id}/databases",
            Server(&["databases.write"]),
            server("/databases"),
            Json(json!({ "name": "more", "connect_from": "%" })),
            &[422],
        )
        .harmless(
            server("/databases"),
            Json(json!({ "name": "", "connect_from": "%" })),
        ),
        op(
            Method::DELETE,
            "/servers/{id}/databases/{database}",
            Server(&["databases.write"]),
            server(&format!("/databases/{}", ids.database)),
            Json(json!({ "name": "d" })),
            &[404],
        )
        .harmless(
            server(&format!("/databases/{}", Uuid::nil())),
            Json(json!({ "name": "d" })),
        ),
        op(
            Method::GET,
            "/servers/{id}/databases/{database}/export",
            Server(&["databases.password"]),
            server(&format!("/databases/{}/export", ids.database)),
            None,
            &[404],
        )
        .harmless(server(&format!("/databases/{}/export", Uuid::nil())), None),
        op(
            Method::POST,
            "/servers/{id}/databases/{database}/import",
            Server(&["databases.password"]),
            server(&format!("/databases/{}/import", ids.database)),
            None,
            &[404],
        )
        .harmless(server(&format!("/databases/{}/import", Uuid::nil())), None),
        op(
            Method::GET,
            "/servers/{id}/databases/{database}/password",
            Server(&["databases.password"]),
            server(&format!("/databases/{}/password", ids.database)),
            None,
            &[404],
        )
        .harmless(
            server(&format!("/databases/{}/password", Uuid::nil())),
            None,
        ),
        op(
            Method::POST,
            "/servers/{id}/databases/{database}/password",
            Server(&["databases.password"]),
            server(&format!("/databases/{}/password", ids.database)),
            None,
            &[404],
        )
        .harmless(
            server(&format!("/databases/{}/password", Uuid::nil())),
            None,
        ),
        op(
            Method::PATCH,
            "/servers/{id}/database-settings",
            AdminOnly(&["databases.write"]),
            server("/database-settings"),
            Json(json!({ "limit": 3 })),
            &[422],
        )
        .harmless(server("/database-settings"), Json(json!({ "limit": 101 }))),
        get(
            "/admin/database-hosts",
            Admin,
            "/admin/database-hosts".into(),
        ),
        op(
            Method::POST,
            "/admin/database-hosts",
            Admin,
            "/admin/database-hosts",
            Json(json!({
                "name": "", "address": "127.0.0.1", "port": 1, "tls": "off",
                "username": "a", "password": "b"
            })),
            &[422],
        ),
        op(
            Method::PATCH,
            "/admin/database-hosts/{id}",
            Admin,
            format!("/admin/database-hosts/{}", Uuid::nil()),
            Json(json!({})),
            &[404],
        ),
        op(
            Method::DELETE,
            "/admin/database-hosts/{id}",
            Admin,
            format!("/admin/database-hosts/{}", Uuid::nil()),
            None,
            &[404],
        ),
        op(
            Method::POST,
            "/admin/database-hosts/{id}/test",
            Admin,
            format!("/admin/database-hosts/{}/test", Uuid::nil()),
            None,
            &[404],
        ),
        get("/branding", Public, "/branding".into()),
        op(
            Method::GET,
            "/branding/logo",
            Public,
            "/branding/logo",
            None,
            &[404],
        ),
        op(
            Method::GET,
            "/branding/icon",
            Public,
            "/branding/icon",
            None,
            &[404],
        ),
        op(
            Method::PATCH,
            "/admin/branding",
            Admin,
            "/admin/branding",
            Json(json!({ "name": "Taken over" })),
            &[200],
        )
        .harmless("/admin/branding".into(), Json(json!({}))),
        op(
            Method::PUT,
            "/admin/branding/logo",
            Admin,
            "/admin/branding/logo",
            Bytes("a"),
            &[422],
        ),
        op(
            Method::DELETE,
            "/admin/branding/logo",
            Admin,
            "/admin/branding/logo",
            None,
            &[200],
        ),
        op(
            Method::PUT,
            "/admin/branding/icon",
            Admin,
            "/admin/branding/icon",
            Bytes("a"),
            &[422],
        ),
        op(
            Method::DELETE,
            "/admin/branding/icon",
            Admin,
            "/admin/branding/icon",
            None,
            &[200],
        ),
        // Without signing in.
        get("/health", Public, "/health".into()),
        // The public status page, which this panel does not have.
        op(
            Method::GET,
            "/status",
            Public,
            "/status",
            Body::None,
            &[404],
        ),
        // A push is judged by its signature alone, and this one has none.
        op(
            Method::POST,
            "/hooks/git/{link}",
            Public,
            "/hooks/git/x",
            Bytes("{}"),
            &[404],
        ),
        op(
            Method::POST,
            "/auth/login",
            Public,
            "/auth/login",
            Json(json!({ "login": "", "password": "" })),
            &[422],
        ),
        op(
            Method::POST,
            "/auth/logout",
            Public,
            "/auth/logout",
            None,
            &[204],
        ),
        op(
            Method::POST,
            "/auth/invite",
            Public,
            "/auth/invite",
            Json(link()),
            &[404],
        ),
        op(
            Method::POST,
            "/auth/invite/accept",
            Public,
            "/auth/invite/accept",
            Json(json!({ "token": "A".repeat(43), "username": "x", "password": PASSWORD })),
            &[404],
        ),
        op(
            Method::POST,
            "/auth/password-reset",
            Public,
            "/auth/password-reset",
            Json(link()),
            &[404],
        ),
        op(
            Method::POST,
            "/auth/password-reset/accept",
            Public,
            "/auth/password-reset/accept",
            Json(json!({ "token": "A".repeat(43), "password": PASSWORD })),
            &[404],
        ),
        op(
            Method::POST,
            "/auth/password-reset/request",
            Public,
            "/auth/password-reset/request",
            Json(json!({ "email": "owner@example.test" })),
            &[409],
        ),
        op(
            Method::POST,
            "/auth/email",
            Public,
            "/auth/email",
            Json(link()),
            &[404],
        ),
        op(
            Method::POST,
            "/auth/email/confirm",
            Public,
            "/auth/email/confirm",
            Json(link()),
            &[404],
        ),
        // Email.
        get("/admin/email", People, "/admin/email".into()),
        op(
            Method::PUT,
            "/admin/email",
            People,
            "/admin/email",
            Json(email::settings_body(25)),
            &[422],
        )
        .harmless("/admin/email".into(), Json(email::settings_body(0))),
        op(
            Method::DELETE,
            "/admin/email",
            People,
            "/admin/email",
            None,
            &[204],
        ),
        op(
            Method::POST,
            "/admin/email/test",
            People,
            "/admin/email/test",
            None,
            &[409],
        ),
        // Migrating from another panel. Nothing listens on the address, so nothing is stored.
        get("/admin/migrations", People, "/admin/migrations".into()),
        op(
            Method::POST,
            "/admin/migrations",
            People,
            "/admin/migrations",
            Json(json!({ "url": "http://127.0.0.1:1", "api_key": "ptlc_x", "password": "x" })),
            &[422],
        ),
        op(
            Method::GET,
            "/admin/migrations/{id}",
            People,
            format!("/admin/migrations/{}", Uuid::nil()),
            None,
            &[404],
        ),
        op(
            Method::DELETE,
            "/admin/migrations/{id}",
            People,
            format!("/admin/migrations/{}", Uuid::nil()),
            None,
            &[404],
        ),
        op(
            Method::POST,
            "/admin/migrations/{id}/host-key",
            People,
            format!("/admin/migrations/{}/host-key", Uuid::nil()),
            Json(json!({ "source_node_id": 1, "node_id": Uuid::nil() })),
            &[404],
        ),
        op(
            Method::POST,
            "/admin/migrations/{id}/servers",
            People,
            format!("/admin/migrations/{}/servers", Uuid::nil()),
            Json(json!({
                "node_id": Uuid::nil(), "fingerprint": "x", "servers": [], "time_zone": "UTC"
            })),
            &[404],
        ),
        op(
            Method::POST,
            "/admin/migrations/{id}/servers/{item}/cancel",
            People,
            format!(
                "/admin/migrations/{}/servers/{}/cancel",
                Uuid::nil(),
                Uuid::nil()
            ),
            None,
            &[404],
        ),
        // SSH keys and one's own activity.
        get("/account/ssh-keys", Account, "/account/ssh-keys".into()),
        op(
            Method::POST,
            "/account/ssh-keys",
            Account,
            "/account/ssh-keys",
            Json(ssh_keys::key_request("laptop", &ssh_keys::line(1))),
            &[422],
        )
        .harmless(
            "/account/ssh-keys".into(),
            Json(ssh_keys::key_request("", &ssh_keys::line(1))),
        ),
        op(
            Method::DELETE,
            "/account/ssh-keys/{id}",
            Account,
            format!("/account/ssh-keys/{}", Uuid::nil()),
            None,
            &[404],
        ),
        get("/account/activity", Account, "/account/activity".into()),
        // One's own account.
        op(
            Method::PUT,
            "/account/avatar",
            Account,
            "/account/avatar",
            Bytes("a"),
            &[422],
        ),
        op(
            Method::DELETE,
            "/account/avatar",
            Account,
            "/account/avatar",
            None,
            &[200],
        ),
        op(
            Method::GET,
            "/users/{id}/avatar",
            SignedIn,
            format!("/users/{}/avatar", Uuid::nil()),
            None,
            &[404],
        ),
        get("/auth/session", Account, "/auth/session".into()),
        get("/account", Account, "/account".into()),
        get("/account/sessions", Account, "/account/sessions".into()),
        get("/account/api-keys", Account, "/account/api-keys".into()),
        op(
            Method::POST,
            "/account/api-keys",
            Account,
            "/account/api-keys",
            Json(key_body(&["console.read"])),
            &[422],
        )
        .harmless("/account/api-keys".into(), {
            let mut body = key_body(&["console.read"]);
            body["name"] = json!("");
            Json(body)
        }),
        op(
            Method::DELETE,
            "/account/api-keys/{id}",
            Account,
            format!("/account/api-keys/{}", ids.key),
            None,
            &[404],
        )
        .harmless(format!("/account/api-keys/{}", Uuid::nil()), None),
        op(
            Method::PUT,
            "/account/email",
            Account,
            "/account/email",
            Json(json!({ "email": "other@example.test", "password": PASSWORD })),
            &[409],
        ),
        op(
            Method::POST,
            "/account/email/confirm",
            Account,
            "/account/email/confirm",
            None,
            &[409],
        ),
        op(
            Method::DELETE,
            "/account/email/pending",
            Account,
            "/account/email/pending",
            None,
            &[204],
        ),
        op(
            Method::PUT,
            "/account/password",
            Account,
            "/account/password",
            Json(json!({ "password": PASSWORD, "new_password": NEW_PASSWORD })),
            &[422],
        )
        .harmless(
            "/account/password".into(),
            Json(json!({ "password": PASSWORD, "new_password": "short" })),
        ),
        op(
            Method::DELETE,
            "/account/sessions/{id}",
            Account,
            format!("/account/sessions/{}", ids.session),
            None,
            &[404],
        )
        .harmless(format!("/account/sessions/{}", Uuid::nil()), None),
        op(
            Method::DELETE,
            "/account/sessions",
            Account,
            "/account/sessions",
            None,
            &[204],
        ),
        op(
            Method::POST,
            "/account/two-factor/disable",
            Account,
            "/account/two-factor/disable",
            Json(json!({ "password": PASSWORD })),
            &[409],
        ),
        op(
            Method::POST,
            "/account/two-factor/recovery-codes",
            Account,
            "/account/two-factor/recovery-codes",
            Json(json!({ "password": PASSWORD })),
            &[409],
        ),
        op(
            Method::POST,
            "/account/two-factor/enable",
            Account,
            "/account/two-factor/enable",
            Json(json!({ "code": "000000" })),
            &[409, 422],
        ),
        op(
            Method::POST,
            "/account/two-factor/setup",
            Account,
            "/account/two-factor/setup",
            Json(json!({ "password": PASSWORD })),
            &[200],
        ),
        // Users, invites and the sign-in rules.
        get("/admin/users", People, "/admin/users".into()),
        op(
            Method::PATCH,
            "/admin/users/{id}",
            People,
            victim.clone(),
            Json(json!({ "is_admin": true })),
            &[200],
        )
        .harmless(victim.clone(), Json(json!({ "is_admin": false }))),
        op(
            Method::DELETE,
            "/admin/users/{id}",
            People,
            victim.clone(),
            None,
            &[409],
        )
        .harmless(format!("/admin/users/{}", ids.owner), None),
        op(
            Method::POST,
            "/admin/users/{id}/password-reset",
            People,
            format!("{victim}/password-reset"),
            None,
            &[201],
        ),
        op(
            Method::DELETE,
            "/admin/users/{id}/two-factor",
            People,
            format!("{victim}/two-factor"),
            None,
            &[204],
        ),
        op(
            Method::DELETE,
            "/admin/users/{id}/sessions",
            People,
            format!("{victim}/sessions"),
            None,
            &[204],
        ),
        get("/admin/invites", People, "/admin/invites".into()),
        op(
            Method::POST,
            "/admin/invites",
            People,
            "/admin/invites",
            Json(json!({ "email": "new@example.test", "is_admin": true })),
            &[409],
        )
        .harmless(
            "/admin/invites".into(),
            Json(json!({ "email": "owner@example.test", "is_admin": false })),
        ),
        op(
            Method::DELETE,
            "/admin/invites/{id}",
            People,
            format!("/admin/invites/{}", ids.invite),
            None,
            &[204],
        )
        .harmless(format!("/admin/invites/{}", ids.fresh_invite), None),
        get(
            "/admin/sign-in-rules",
            People,
            "/admin/sign-in-rules".into(),
        ),
        op(
            Method::PUT,
            "/admin/sign-in-rules",
            People,
            "/admin/sign-in-rules",
            Json(json!({ "require_two_factor": "everyone", "invite_days": 7 })),
            &[422],
        )
        .harmless(
            "/admin/sign-in-rules".into(),
            Json(json!({ "require_two_factor": "nobody", "invite_days": 5 })),
        ),
        // The audit log.
        get("/admin/audit-log", Admin, "/admin/audit-log".into()),
        get(
            "/admin/audit-log/export",
            Admin,
            "/admin/audit-log/export".into(),
        ),
        get("/about", SignedIn, "/about".into()),
        // Nodes.
        get("/admin/overview", Admin, "/admin/overview".into()),
        // No server is named, which anyone signed in is told.
        op(
            Method::POST,
            "/servers/bulk",
            SignedIn,
            String::from("/servers/bulk"),
            Json(json!({ "server_ids": [], "action": "start" })),
            &[422],
        ),
        get("/admin/nodes", Admin, nodes("")),
        op(
            Method::POST,
            "/admin/nodes",
            Admin,
            nodes(""),
            Json(json!({ "name": "x", "public_address": "203.0.113.12" })),
            &[409],
        )
        .harmless(
            nodes(""),
            Json(json!({ "name": "london-01", "public_address": "203.0.113.12" })),
        ),
        get("/admin/nodes/{id}", Admin, node.clone()),
        op(
            Method::PATCH,
            "/admin/nodes/{id}",
            People,
            node.clone(),
            Json(json!({ "name": "renamed" })),
            &[200],
        )
        .harmless(node.clone(), Json(json!({}))),
        op(
            Method::DELETE,
            "/admin/nodes/{id}",
            Admin,
            spare.clone(),
            None,
            &[409],
        )
        .harmless(node.clone(), None),
        op(
            Method::POST,
            "/admin/nodes/{id}/enrollment",
            Admin,
            format!("{spare}/enrollment"),
            None,
            &[409],
        )
        .harmless(format!("{node}/enrollment"), None),
        op(
            Method::POST,
            "/admin/nodes/{id}/revoke",
            Admin,
            format!("{node}/revoke"),
            None,
            &[204, 409],
        )
        .harmless(format!("{spare}/revoke"), None),
        get(
            "/admin/nodes/{id}/allocations",
            Admin,
            format!("{node}/allocations"),
        ),
        op(
            Method::POST,
            "/admin/nodes/{id}/allocations",
            Admin,
            format!("{node}/allocations"),
            Json(json!({ "ip": "127.0.0.1", "ports": "25660" })),
            &[422],
        )
        .harmless(
            format!("{node}/allocations"),
            Json(json!({ "ip": "nowhere", "ports": "25660" })),
        ),
        // Templates.
        get("/admin/templates", Admin, "/admin/templates".into()),
        get("/admin/templates/{id}", Admin, template(ids.latest)),
        op(
            Method::POST,
            "/admin/templates",
            Admin,
            "/admin/templates",
            Json(json!({ "yaml": templates::tiny().to_string(), "source": "custom" })),
            &[422],
        )
        .harmless(
            "/admin/templates".into(),
            Json(json!({ "yaml": "x", "source": "custom" })),
        ),
        op(
            Method::POST,
            "/admin/templates/import-egg",
            Admin,
            "/admin/templates/import-egg",
            Json(json!({ "egg": eggs::egg().to_string() })),
            &[422],
        )
        .harmless(
            "/admin/templates/import-egg".into(),
            Json(json!({ "egg": "x" })),
        ),
        op(
            Method::PUT,
            "/admin/templates/{id}",
            Admin,
            template(ids.spare_template),
            Json(json!({ "yaml": saved.to_string() })),
            &[422],
        )
        .harmless(template(ids.spare_template), Json(json!({ "yaml": "x" }))),
        op(
            Method::DELETE,
            "/admin/templates/{id}",
            Admin,
            template(ids.doomed_template),
            None,
            &[409],
        )
        .harmless(template(ids.latest), None),
        get(
            "/admin/template-groups",
            Admin,
            "/admin/template-groups".into(),
        ),
        op(
            Method::POST,
            "/admin/template-groups",
            Admin,
            "/admin/template-groups",
            Json(json!({ "name": "Bots" })),
            &[422],
        )
        .harmless("/admin/template-groups".into(), Json(json!({ "name": "" }))),
        op(
            Method::PATCH,
            "/admin/template-groups/{id}",
            Admin,
            format!("/admin/template-groups/{}", group),
            Json(json!({ "name": "Renamed" })),
            &[422],
        )
        .harmless(
            format!("/admin/template-groups/{}", group),
            Json(json!({ "name": "" })),
        ),
        op(
            Method::PUT,
            "/admin/template-groups/order",
            Admin,
            "/admin/template-groups/order",
            Json(json!({ "ids": ids.groups })),
            &[409],
        )
        .harmless(
            "/admin/template-groups/order".into(),
            Json(json!({ "ids": [] })),
        ),
        op(
            Method::DELETE,
            "/admin/template-groups/{id}",
            Admin,
            format!("/admin/template-groups/{}", group),
            None,
            &[404],
        )
        .harmless(format!("/admin/template-groups/{}", Uuid::nil()), None),
        op(
            Method::PUT,
            "/admin/templates/{id}/group",
            Admin,
            format!("{}/group", template(ids.spare_template)),
            Json(json!({ "group_id": group })),
            &[422],
        )
        .harmless(
            format!("{}/group", template(ids.spare_template)),
            Json(json!({ "group_id": Uuid::nil() })),
        ),
        // The catalogue.
        get("/admin/catalogue", Admin, "/admin/catalogue".into()),
        op(
            Method::POST,
            "/admin/catalogue/{id}",
            Admin,
            "/admin/catalogue/vanilla",
            Json(json!({})),
            &[400],
        )
        .harmless(
            "/admin/catalogue/vanilla".into(),
            Json(json!({ "accept_root": "x" })),
        ),
        // Budgets and self-service.
        get("/admin/budgets", People, "/admin/budgets".into()),
        op(
            Method::PUT,
            "/admin/users/{id}/budget",
            People,
            format!("{victim}/budget"),
            Json(crate::budgets::budget(ids.node, 2)),
            &[404],
        )
        .harmless(
            format!("/admin/users/{}/budget", Uuid::nil()),
            Json(crate::budgets::budget(ids.node, 2)),
        ),
        op(
            Method::DELETE,
            "/admin/users/{id}/budget",
            People,
            format!("{victim}/budget"),
            None,
            &[404],
        )
        .harmless(format!("/admin/users/{}/budget", Uuid::nil()), None),
        get("/account/budget", Account, "/account/budget".into()),
        // Past the sign-in, one without a budget is told so.
        op(
            Method::GET,
            "/account/server-options",
            Account,
            "/account/server-options",
            None,
            &[403],
        ),
        op(
            Method::PATCH,
            "/servers/{id}/limits",
            BudgetOwner,
            server("/limits"),
            Json(json!({ "cpu_percent": 50 })),
            &[],
        ),
        get("/extensions", SignedIn, "/extensions".into()),
        op(
            Method::POST,
            "/extensions/{ext}/call",
            SignedIn,
            "/extensions/none/call",
            Json(json!({ "method": "x" })),
            &[404],
        ),
        // Servers.
        get("/servers", SignedIn, "/servers".into()),
        op(
            Method::POST,
            "/servers",
            Create,
            "/servers",
            Json(new_server),
            &[422],
        )
        .harmless("/servers".into(), Json(nameless)),
        get("/servers/{id}", See, server("")),
        get("/jobs/{id}", See, format!("/jobs/{}", ids.job)),
        op(
            Method::DELETE,
            "/servers/{id}",
            AdminOnly(&["server.delete"]),
            server(""),
            Json(json!({ "name": "smp" })),
            &[422],
        )
        .harmless(server(""), Json(json!({ "name": "not its name" }))),
        op(
            Method::POST,
            "/servers/{id}/clone",
            Admin,
            server("/clone"),
            Json(json!({ "name": "copy", "node_id": ids.node })),
            &[422],
        )
        .harmless(server("/clone"), Json(json!({ "name": "" }))),
        op(
            Method::POST,
            "/servers/{id}/move",
            AdminOnly(&["server.delete"]),
            server("/move"),
            Json(json!({ "node_id": ids.spare_node })),
            &[422],
        )
        .harmless(server("/move"), Json(json!({ "node_id": ids.node }))),
        op(
            Method::POST,
            "/servers/{id}/move/cancel",
            AdminOnly(&["server.delete"]),
            server("/move/cancel"),
            None,
            &[409],
        ),
        power(&["power.start"], "start"),
        power(&["power.stop"], "stop"),
        power(&["power.restart"], "restart"),
        power(&["power.kill"], "kill"),
        op(
            Method::POST,
            "/servers/{id}/reinstall",
            Server(&["server.reinstall"]),
            server("/reinstall"),
            Json(json!({ "name": "smp" })),
            &[422],
        )
        .harmless(
            server("/reinstall"),
            Json(json!({ "name": "not its name" })),
        ),
        // Sleep. The server's kind can sleep, and the number is out of range.
        get(
            "/servers/{id}/sleep",
            Server(&["network.read"]),
            server("/sleep"),
        ),
        op(
            Method::PUT,
            "/servers/{id}/sleep",
            Server(&["network.write"]),
            server("/sleep"),
            Json(json!({ "after_minutes": 30 })),
            &[422],
        )
        .harmless(server("/sleep"), Json(json!({ "after_minutes": 1 }))),
        // Importing from another host. The port is none, the name wrong.
        op(
            Method::POST,
            "/servers/{id}/import/check",
            Server(&["backups.restore"]),
            server("/import/check"),
            Json(json!({ "host": "example.com", "port": 0 })),
            &[422],
        ),
        op(
            Method::POST,
            "/servers/{id}/import",
            Server(&["backups.restore"]),
            server("/import"),
            Json(
                json!({ "host": "example.com", "port": 22, "username": "a", "password": "b",
                         "fingerprint": "c", "name": "not its name" }),
            ),
            &[422],
        ),
        op(
            Method::POST,
            "/servers/{id}/import/cancel",
            Server(&["backups.restore"]),
            server("/import/cancel"),
            None,
            &[409],
        ),
        // The trash.
        get(
            "/servers/{id}/trash",
            Server(&["files.read"]),
            server("/trash"),
        ),
        op(
            Method::POST,
            "/servers/{id}/trash/restore",
            Server(&["files.write"]),
            server("/trash/restore"),
            Json(json!({ "ids": [] })),
            &[422],
        ),
        op(
            Method::POST,
            "/servers/{id}/trash/empty",
            Server(&["files.write"]),
            server("/trash/empty"),
            Json(json!({ "ids": [] })),
            &[422],
        ),
        // Files.
        get(
            "/servers/{id}/files",
            Server(&["files.read"]),
            server("/files?path=/"),
        ),
        get(
            "/servers/{id}/files/content",
            Server(&["files.read"]),
            server("/files/content?path=/a.txt"),
        ),
        op(
            Method::PUT,
            "/servers/{id}/files/content",
            Server(&["files.write"]),
            server("/files/content?path=/written.txt"),
            Bytes("written"),
            &[204],
        ),
        change(
            "/files/directories",
            "/servers/{id}/files/directories",
            json!({ "path": "/dir" }),
        ),
        change(
            "/files/rename",
            "/servers/{id}/files/rename",
            json!({ "from": "/b.txt", "to": "/c.txt" }),
        ),
        change(
            "/files/delete",
            "/servers/{id}/files/delete",
            json!({ "paths": ["/gone"] }),
        ),
        op(
            Method::POST,
            "/servers/{id}/files/compress",
            Server(&["files.write"]),
            server("/files/compress"),
            Json(json!({ "paths": ["/a.txt"], "destination": "/a.zip" })),
            &[202, 409],
        ),
        op(
            Method::POST,
            "/servers/{id}/files/extract",
            Server(&["files.write"]),
            server("/files/extract"),
            Json(json!({ "path": "/b.zip", "destination": "/" })),
            &[202, 409],
        ),
        // SFTP.
        get(
            "/servers/{id}/sftp",
            Server(&["files.sftp"]),
            server("/sftp"),
        ),
        op(
            Method::POST,
            "/servers/{id}/sftp/password",
            SftpPassword,
            server("/sftp/password"),
            None,
            &[201],
        ),
        op(
            Method::PUT,
            "/servers/{id}/sftp/password",
            SftpPassword,
            server("/sftp/password"),
            Json(json!({ "password": "a chosen password 1" })),
            &[422],
        )
        .harmless(
            server("/sftp/password"),
            Json(json!({ "password": "short" })),
        ),
        op(
            Method::DELETE,
            "/servers/{id}/sftp/password",
            SftpPassword,
            server("/sftp/password"),
            None,
            &[204],
        ),
        // Backups.
        get(
            "/servers/{id}/backups",
            Server(&["backups.read"]),
            server("/backups"),
        ),
        op(
            Method::POST,
            "/servers/{id}/backups",
            Server(&["backups.create"]),
            server("/backups"),
            Json(json!({ "name": "one" })),
            &[422],
        )
        .harmless(server("/backups"), Json(json!({ "name": "" }))),
        op(
            Method::PATCH,
            "/servers/{id}/backups/{backup}",
            Server(&["backups.delete"]),
            server(&format!("/backups/{}", ids.backup)),
            Json(json!({ "locked": true })),
            &[404],
        )
        .harmless(no_backup(""), Json(json!({ "locked": true }))),
        op(
            Method::DELETE,
            "/servers/{id}/backups/{backup}",
            Server(&["backups.delete"]),
            server(&format!("/backups/{}", ids.backup)),
            None,
            &[404],
        )
        .harmless(no_backup(""), None),
        op(
            Method::POST,
            "/servers/{id}/backups/{backup}/cancel",
            Server(&["backups.create"]),
            server(&format!("/backups/{}/cancel", ids.backup)),
            None,
            &[409],
        ),
        op(
            Method::POST,
            "/servers/{id}/backups/{backup}/restore",
            Server(&["backups.restore"]),
            server(&format!("/backups/{}/restore", ids.backup)),
            Json(json!({ "name": "smp" })),
            &[422],
        )
        .harmless(
            server(&format!("/backups/{}/restore", ids.backup)),
            Json(json!({ "name": "another" })),
        ),
        op(
            Method::GET,
            "/servers/{id}/backups/{backup}/content",
            Server(&["backups.download"]),
            server(&format!("/backups/{}/content", ids.backup)),
            None,
            &[404],
        )
        .harmless(no_backup("/content"), None),
        // The matrix's server is not a Minecraft one, which the software pages say with a 409.
        op(
            Method::GET,
            "/servers/{id}/software",
            Server(&["startup.read"]),
            server("/software"),
            None,
            &[409],
        ),
        op(
            Method::GET,
            "/servers/{id}/software/{kind}/versions",
            Server(&["startup.read"]),
            server("/software/paper/versions"),
            None,
            &[409],
        ),
        op(
            Method::POST,
            "/servers/{id}/software",
            Server(&["server.reinstall"]),
            server("/software"),
            Json(json!({ "kind": "paper", "version": "1.21.1" })),
            &[409],
        ),
        get(
            "/servers/{id}/changes",
            Server(&["startup.read"]),
            server("/changes"),
        ),
        op(
            Method::POST,
            "/servers/{id}/changes/{change}/rollback",
            Server(&["server.reinstall"]),
            server(&format!("/changes/{}/rollback", Uuid::nil())),
            None,
            &[404],
        ),
        op(
            Method::POST,
            "/servers/{id}/changes/{change}/cancel",
            Server(&["server.reinstall"]),
            server(&format!("/changes/{}/cancel", Uuid::nil())),
            None,
            &[404],
        ),
        get(
            "/servers/{id}/backup-settings",
            Server(&["backups.read"]),
            server("/backup-settings"),
        ),
        op(
            Method::PATCH,
            "/servers/{id}/backup-settings",
            Server(&["backups.settings"]),
            server("/backup-settings"),
            Json(json!({ "storage_id": ids.storage })),
            &[422],
        )
        .harmless(
            server("/backup-settings"),
            Json(json!({ "storage_id": Uuid::nil() })),
        ),
        op(
            Method::PATCH,
            "/servers/{id}/backup-settings",
            AdminOnly(&["backups.settings"]),
            server("/backup-settings"),
            Json(json!({ "limit": 3 })),
            &[422],
        )
        .harmless(server("/backup-settings"), Json(json!({ "limit": 101 }))),
        get(
            "/admin/backup-storage",
            Admin,
            "/admin/backup-storage".into(),
        ),
        op(
            Method::POST,
            "/admin/backup-storage",
            Admin,
            "/admin/backup-storage",
            Json(json!({
                "name": "x", "endpoint": "https://s3.invalid", "region": "auto", "bucket": "bucket",
                "access_key_id": "key", "secret_access_key": "secret"
            })),
            &[422],
        )
        .harmless(
            "/admin/backup-storage".into(),
            Json(json!({
                "name": "", "endpoint": "nowhere", "region": "auto", "bucket": "bucket",
                "access_key_id": "key", "secret_access_key": "secret"
            })),
        ),
        op(
            Method::PATCH,
            "/admin/backup-storage/{id}",
            Admin,
            format!("/admin/backup-storage/{}", ids.storage),
            Json(json!({ "name": "renamed" })),
            &[404],
        )
        .harmless(
            format!("/admin/backup-storage/{}", Uuid::nil()),
            Json(json!({ "name": "renamed" })),
        ),
        op(
            Method::DELETE,
            "/admin/backup-storage/{id}",
            Admin,
            format!("/admin/backup-storage/{}", ids.storage),
            None,
            &[404],
        )
        .harmless(format!("/admin/backup-storage/{}", Uuid::nil()), None),
        op(
            Method::POST,
            "/admin/backup-storage/{id}/test",
            Admin,
            format!("/admin/backup-storage/{}/test", ids.storage),
            None,
            &[404],
        )
        .harmless(format!("/admin/backup-storage/{}/test", Uuid::nil()), None),
        get(
            "/account/backup-storage",
            Account,
            "/account/backup-storage".into(),
        ),
        op(
            Method::POST,
            "/account/backup-storage",
            Account,
            "/account/backup-storage",
            Json(json!({
                "name": "x", "endpoint": "https://s3.invalid", "region": "auto", "bucket": "bucket",
                "access_key_id": "key", "secret_access_key": "secret"
            })),
            &[422],
        )
        .harmless(
            "/account/backup-storage".into(),
            Json(json!({
                "name": "", "endpoint": "nowhere", "region": "auto", "bucket": "bucket",
                "access_key_id": "key", "secret_access_key": "secret"
            })),
        ),
        op(
            Method::PATCH,
            "/account/backup-storage/{id}",
            Account,
            format!("/account/backup-storage/{}", ids.own_storage),
            Json(json!({ "name": "renamed" })),
            &[404],
        )
        .harmless(
            format!("/account/backup-storage/{}", Uuid::nil()),
            Json(json!({ "name": "renamed" })),
        ),
        op(
            Method::DELETE,
            "/account/backup-storage/{id}",
            Account,
            format!("/account/backup-storage/{}", ids.own_storage),
            None,
            &[404],
        )
        .harmless(format!("/account/backup-storage/{}", Uuid::nil()), None),
        op(
            Method::POST,
            "/account/backup-storage/{id}/test",
            Account,
            format!("/account/backup-storage/{}/test", ids.own_storage),
            None,
            &[404],
        )
        .harmless(
            format!("/account/backup-storage/{}/test", Uuid::nil()),
            None,
        ),
        // Cloudflare tokens, shared domains and addresses.
        get(
            "/admin/dns-credentials",
            Admin,
            "/admin/dns-credentials".into(),
        ),
        op(
            Method::POST,
            "/admin/dns-credentials",
            Admin,
            "/admin/dns-credentials",
            Json(json!({ "name": "x", "token": "a-token-that-nothing-knows" })),
            &[422],
        )
        .harmless(
            "/admin/dns-credentials".into(),
            Json(json!({ "name": "", "token": "x" })),
        ),
        op(
            Method::PATCH,
            "/admin/dns-credentials/{id}",
            Admin,
            format!("/admin/dns-credentials/{}", ids.token),
            Json(json!({ "name": "renamed" })),
            &[404],
        )
        .harmless(
            format!("/admin/dns-credentials/{}", Uuid::nil()),
            Json(json!({ "name": "renamed" })),
        ),
        op(
            Method::DELETE,
            "/admin/dns-credentials/{id}",
            Admin,
            format!("/admin/dns-credentials/{}", ids.token),
            None,
            &[404],
        )
        .harmless(format!("/admin/dns-credentials/{}", Uuid::nil()), None),
        op(
            Method::POST,
            "/admin/dns-credentials/{id}/test",
            Admin,
            format!("/admin/dns-credentials/{}/test", ids.token),
            None,
            &[404],
        )
        .harmless(format!("/admin/dns-credentials/{}/test", Uuid::nil()), None),
        op(
            Method::GET,
            "/admin/dns-credentials/{id}/zones",
            Admin,
            format!("/admin/dns-credentials/{}/zones", ids.token),
            None,
            &[404],
        )
        .harmless(
            format!("/admin/dns-credentials/{}/zones", Uuid::nil()),
            None,
        ),
        get(
            "/account/dns-credentials",
            Account,
            "/account/dns-credentials".into(),
        ),
        op(
            Method::POST,
            "/account/dns-credentials",
            Account,
            "/account/dns-credentials",
            Json(json!({ "name": "x", "token": "a-token-that-nothing-knows" })),
            &[422],
        )
        .harmless(
            "/account/dns-credentials".into(),
            Json(json!({ "name": "", "token": "x" })),
        ),
        op(
            Method::PATCH,
            "/account/dns-credentials/{id}",
            Account,
            format!("/account/dns-credentials/{}", ids.own_token),
            Json(json!({ "name": "renamed" })),
            &[404],
        )
        .harmless(
            format!("/account/dns-credentials/{}", Uuid::nil()),
            Json(json!({ "name": "renamed" })),
        ),
        op(
            Method::DELETE,
            "/account/dns-credentials/{id}",
            Account,
            format!("/account/dns-credentials/{}", ids.own_token),
            None,
            &[404],
        )
        .harmless(format!("/account/dns-credentials/{}", Uuid::nil()), None),
        op(
            Method::POST,
            "/account/dns-credentials/{id}/test",
            Account,
            format!("/account/dns-credentials/{}/test", ids.own_token),
            None,
            &[404],
        )
        .harmless(
            format!("/account/dns-credentials/{}/test", Uuid::nil()),
            None,
        ),
        op(
            Method::GET,
            "/account/dns-credentials/{id}/zones",
            Account,
            format!("/account/dns-credentials/{}/zones", ids.own_token),
            None,
            &[404],
        )
        .harmless(
            format!("/account/dns-credentials/{}/zones", Uuid::nil()),
            None,
        ),
        get("/admin/domains", Admin, "/admin/domains".into()),
        op(
            Method::POST,
            "/admin/domains",
            Admin,
            "/admin/domains",
            Json(json!({ "credential_id": ids.token, "zone_id": "another" })),
            &[422],
        )
        .harmless(
            "/admin/domains".into(),
            Json(json!({ "credential_id": Uuid::nil(), "zone_id": "another" })),
        ),
        op(
            Method::PATCH,
            "/admin/domains/{id}",
            Admin,
            format!("/admin/domains/{}", ids.shared),
            Json(json!({ "per_server": 7 })),
            &[404],
        )
        .harmless(
            format!("/admin/domains/{}", Uuid::nil()),
            Json(json!({ "per_server": 7 })),
        ),
        op(
            Method::DELETE,
            "/admin/domains/{id}",
            Admin,
            format!("/admin/domains/{}", ids.shared),
            None,
            &[404],
        )
        .harmless(format!("/admin/domains/{}", Uuid::nil()), None),
        get(
            "/servers/{id}/domains",
            Server(&["network.read"]),
            server("/domains"),
        ),
        op(
            Method::POST,
            "/servers/{id}/domains",
            Server(&["network.write"]),
            server("/domains"),
            Json(json!({ "domain_id": ids.shared, "name": "new", "kind": "address" })),
            &[422],
        )
        .harmless(
            server("/domains"),
            Json(json!({ "name": "a b", "kind": "address" })),
        ),
        op(
            Method::DELETE,
            "/servers/{id}/domains/{domain}",
            Server(&["network.write"]),
            server(&format!("/domains/{}", ids.name)),
            None,
            &[404],
        )
        .harmless(server(&format!("/domains/{}", Uuid::nil())), None),
        // Players, worlds, config, crashes, logs and the icon. The server's template is not
        // Minecraft's, so those that need it stop at that.
        op(
            Method::GET,
            "/servers/{id}/players",
            Server(&["files.read"]),
            server("/players"),
            None,
            &[409],
        ),
        op(
            Method::GET,
            "/servers/{id}/players/{uuid}",
            Server(&["files.read"]),
            server(&format!("/players/{}", Uuid::nil())),
            None,
            &[409],
        ),
        op(
            Method::POST,
            "/servers/{id}/players/actions",
            Server(&["console.write"]),
            server("/players/actions"),
            Json(json!({ "action": "op", "player": "Steve" })),
            &[409],
        ),
        op(
            Method::PATCH,
            "/servers/{id}/players/whitelist",
            Server(&["console.write"]),
            server("/players/whitelist"),
            Json(json!({ "enabled": true })),
            &[409],
        ),
        op(
            Method::GET,
            "/servers/{id}/worlds",
            Server(&["files.read"]),
            server("/worlds"),
            None,
            &[409],
        ),
        op(
            Method::POST,
            "/servers/{id}/worlds/reset",
            Server(&["files.write"]),
            server("/worlds/reset"),
            Json(json!({ "path": "/world", "name": "world" })),
            &[409],
        ),
        op(
            Method::POST,
            "/servers/{id}/worlds/import",
            Server(&["files.write"]),
            server("/worlds/import"),
            Json(json!({ "path": "/b.zip", "name": "new" })),
            &[409],
        ),
        op(
            Method::POST,
            "/servers/{id}/worlds/use",
            Server(&["files.write"]),
            server("/worlds/use"),
            Json(json!({ "name": "world" })),
            &[409],
        ),
        get(
            "/servers/{id}/config",
            Server(&["files.read"]),
            server("/config"),
        ),
        op(
            Method::GET,
            "/servers/{id}/config/file",
            Server(&["files.read"]),
            server("/config/file?path=/gone.ini"),
            None,
            &[404],
        ),
        // No `If-Match`, so nothing can be written.
        op(
            Method::PATCH,
            "/servers/{id}/config/file",
            Server(&["files.write"]),
            server("/config/file?path=/gone.ini"),
            Json(json!({ "changes": [{ "key": ["a"], "value": "b" }] })),
            &[400],
        ),
        op(
            Method::GET,
            "/servers/{id}/crashes",
            Server(&["files.read"]),
            server("/crashes"),
            None,
            &[409],
        ),
        op(
            Method::GET,
            "/servers/{id}/crashes/report",
            Server(&["files.read"]),
            server("/crashes/report?path=/hs_err_pid1.log"),
            None,
            &[409],
        ),
        get(
            "/servers/{id}/redacted/console",
            Server(&["console.read"]),
            server("/redacted/console"),
        ),
        op(
            Method::GET,
            "/servers/{id}/redacted/file",
            Server(&["files.read"]),
            server("/redacted/file?path=/gone.txt"),
            None,
            &[404],
        ),
        get(
            "/servers/{id}/logs",
            Server(&["files.read"]),
            server("/logs"),
        ),
        // Not a log, so none of a person's ten an hour is spent.
        op(
            Method::POST,
            "/servers/{id}/logs/share",
            Server(&["files.read"]),
            server("/logs/share"),
            Json(json!({ "path": "/logs/latest.log" })),
            &[422],
        )
        .harmless(server("/logs/share"), Json(json!({ "path": "/a.txt" }))),
        op(
            Method::GET,
            "/servers/{id}/icon",
            Server(&["files.read"]),
            server("/icon"),
            None,
            &[409],
        ),
        op(
            Method::PUT,
            "/servers/{id}/icon",
            Server(&["files.write"]),
            server("/icon"),
            Bytes("not a picture"),
            &[409],
        ),
        op(
            Method::DELETE,
            "/servers/{id}/icon",
            Server(&["files.write"]),
            server("/icon"),
            None,
            &[409],
        ),
        // Notifications.
        get("/admin/notifications", Admin, "/admin/notifications".into()),
        op(
            Method::POST,
            "/admin/notifications",
            Admin,
            "/admin/notifications",
            Json(hook("x")),
            &[422],
        )
        .harmless("/admin/notifications".into(), Json(hook(""))),
        op(
            Method::PATCH,
            "/admin/notifications/{id}",
            Admin,
            format!("/admin/notifications/{}", ids.target_hook),
            Json(json!({ "name": "renamed" })),
            &[404],
        )
        .harmless(
            format!("/admin/notifications/{}", Uuid::nil()),
            Json(json!({ "name": "renamed" })),
        ),
        op(
            Method::DELETE,
            "/admin/notifications/{id}",
            Admin,
            format!("/admin/notifications/{}", ids.target_hook),
            None,
            &[404],
        )
        .harmless(format!("/admin/notifications/{}", Uuid::nil()), None),
        op(
            Method::POST,
            "/admin/notifications/{id}/test",
            Admin,
            format!("/admin/notifications/{}/test", ids.target_hook),
            None,
            &[404],
        )
        .harmless(format!("/admin/notifications/{}/test", Uuid::nil()), None),
        get(
            "/account/notifications",
            Account,
            "/account/notifications".into(),
        ),
        op(
            Method::POST,
            "/account/notifications",
            Account,
            "/account/notifications",
            Json(hook("x")),
            &[422],
        )
        .harmless("/account/notifications".into(), Json(hook(""))),
        op(
            Method::PATCH,
            "/account/notifications/{id}",
            Account,
            format!("/account/notifications/{}", ids.own_hook),
            Json(json!({ "name": "renamed" })),
            &[404],
        )
        .harmless(
            format!("/account/notifications/{}", Uuid::nil()),
            Json(json!({ "name": "renamed" })),
        ),
        op(
            Method::DELETE,
            "/account/notifications/{id}",
            Account,
            format!("/account/notifications/{}", ids.own_hook),
            None,
            &[404],
        )
        .harmless(format!("/account/notifications/{}", Uuid::nil()), None),
        op(
            Method::POST,
            "/account/notifications/{id}/test",
            Account,
            format!("/account/notifications/{}/test", ids.own_hook),
            None,
            &[404],
        )
        .harmless(format!("/account/notifications/{}/test", Uuid::nil()), None),
        // Startup settings and the template.
        get(
            "/servers/{id}/startup",
            Server(&["startup.read"]),
            server("/startup"),
        ),
        op(
            Method::PATCH,
            "/servers/{id}/startup",
            Server(&["startup.write"]),
            server("/startup"),
            Json(json!({ "variables": { "NAME": "changed" } })),
            &[422],
        )
        .harmless(
            server("/startup"),
            Json(json!({ "variables": { "NO_SUCH": "x" } })),
        ),
        op(
            Method::PATCH,
            "/servers/{id}/startup",
            Server(&["startup.write", "startup.command"]),
            server("/startup"),
            Json(json!({ "command": "run {{NAME}}" })),
            &[422],
        )
        .harmless(
            server("/startup"),
            Json(json!({ "command": "run {{NO_SUCH}}" })),
        ),
        op(
            Method::POST,
            "/servers/{id}/upgrade",
            AdminOnly(&["startup.write"]),
            server("/upgrade"),
            Json(json!({ "template_id": ids.latest })),
            &[422],
        )
        .harmless(
            server("/upgrade"),
            Json(json!({ "template_id": Uuid::nil() })),
        ),
        // People of a server.
        get(
            "/servers/{id}/members",
            Server(&["members.manage"]),
            server("/members"),
        ),
        op(
            Method::POST,
            "/servers/{id}/members",
            Server(&["members.manage"]),
            server("/members"),
            Json(json!({ "login": "victim", "permissions": ["members.manage"] })),
            &[409],
        )
        .harmless(
            server("/members"),
            Json(json!({ "login": "owner", "permissions": ["members.manage"] })),
        ),
        op(
            Method::PATCH,
            "/servers/{id}/members/{user_id}",
            Server(&["members.manage"]),
            server(&format!("/members/{}", ids.target)),
            Json(json!({ "permissions": ["members.manage"] })),
            &[404],
        )
        .harmless(
            server(&format!("/members/{}", Uuid::nil())),
            Json(json!({ "permissions": ["members.manage"] })),
        ),
        op(
            Method::DELETE,
            "/servers/{id}/members/{user_id}",
            Server(&["members.manage"]),
            server(&format!("/members/{}", ids.target)),
            None,
            &[404],
        )
        .harmless(server(&format!("/members/{}", Uuid::nil())), None),
        get(
            "/servers/{id}/member-invites",
            Server(&["members.manage"]),
            server("/member-invites"),
        ),
        op(
            Method::POST,
            "/servers/{id}/member-invites",
            Server(&["members.manage"]),
            server("/member-invites"),
            Json(json!({ "email": "guest@example.test", "permissions": ["members.manage"] })),
            &[409],
        ),
        op(
            Method::DELETE,
            "/servers/{id}/member-invites/{invite}",
            Server(&["members.manage"]),
            server(&format!("/member-invites/{}", Uuid::nil())),
            None,
            &[404],
        ),
        // What was done on the server.
        get(
            "/servers/{id}/activity",
            Server(&["activity.read"]),
            server("/activity"),
        ),
        get(
            "/servers/{id}/activity/export",
            Server(&["activity.read"]),
            server("/activity/export"),
        ),
        // Schedules.
        get(
            "/servers/{id}/schedules",
            Server(&["schedules.read"]),
            server("/schedules"),
        ),
        op(
            Method::POST,
            "/servers/{id}/schedules",
            Server(&["schedules.write"]),
            server("/schedules"),
            Json(schedule("matrix")),
            &[422],
        )
        .harmless(server("/schedules"), Json(schedule(""))),
        op(
            Method::PATCH,
            "/servers/{id}/schedules/{schedule}",
            Server(&["schedules.write"]),
            server(&format!("/schedules/{}", ids.schedule)),
            Json(json!({ "name": "changed" })),
            &[404],
        )
        .harmless(
            server(&format!("/schedules/{}", Uuid::nil())),
            Json(json!({ "name": "changed" })),
        ),
        op(
            Method::DELETE,
            "/servers/{id}/schedules/{schedule}",
            Server(&["schedules.write"]),
            server(&format!("/schedules/{}", ids.schedule)),
            None,
            &[404],
        )
        .harmless(server(&format!("/schedules/{}", Uuid::nil())), None),
        op(
            Method::POST,
            "/servers/{id}/schedules/{schedule}/run",
            Server(&["schedules.write"]),
            server(&format!("/schedules/{}/run", ids.schedule)),
            None,
            &[404],
        )
        .harmless(server(&format!("/schedules/{}/run", Uuid::nil())), None),
        get(
            "/servers/{id}/schedules/{schedule}/runs",
            Server(&["schedules.read"]),
            server(&format!("/schedules/{}/runs", ids.schedule)),
        ),
        // Extensions.
        get("/servers/{id}/extensions", See, server("/extensions")),
        op(
            Method::POST,
            "/servers/{id}/extensions/{ext}/call",
            See,
            server("/extensions/none/call"),
            Json(json!({ "method": "x" })),
            &[404],
        ),
        get("/admin/extensions", Admin, "/admin/extensions".into()),
        op(
            Method::POST,
            "/admin/extensions/inspect",
            People,
            "/admin/extensions/inspect",
            Bytes("not a zip"),
            &[422],
        ),
        op(
            Method::POST,
            "/admin/extensions/bundled/{id}/inspect",
            People,
            "/admin/extensions/bundled/none/inspect",
            None,
            &[404],
        ),
        op(
            Method::POST,
            "/admin/extensions",
            People,
            "/admin/extensions",
            Json(json!({ "inspection": Uuid::nil(), "grants": [] })),
            &[404],
        ),
        op(
            Method::PATCH,
            "/admin/extensions/{ext}",
            People,
            "/admin/extensions/none",
            Json(json!({ "enabled": false })),
            &[404],
        ),
        op(
            Method::DELETE,
            "/admin/extensions/{ext}",
            People,
            "/admin/extensions/none",
            None,
            &[404],
        ),
        op(
            Method::POST,
            "/admin/extensions/{ext}/call",
            Admin,
            "/admin/extensions/none/call",
            Json(json!({ "method": "x" })),
            &[404],
        ),
        // Resource history and alerts.
        get(
            "/servers/{id}/history",
            Server(&["console.read"]),
            server("/history?range=day"),
        ),
        get(
            "/servers/{id}/alerts",
            Server(&["console.read"]),
            server("/alerts"),
        ),
        op(
            Method::POST,
            "/servers/{id}/alerts",
            Server(&["alerts.write"]),
            server("/alerts"),
            Json(json!({ "metric": "cpu", "percent": 0, "minutes": 5, "enabled": true })),
            &[422],
        ),
        op(
            Method::PATCH,
            "/servers/{id}/alerts/{alert}",
            Server(&["alerts.write"]),
            server(&format!("/alerts/{}", Uuid::nil())),
            Json(json!({ "enabled": false })),
            &[404],
        ),
        op(
            Method::DELETE,
            "/servers/{id}/alerts/{alert}",
            Server(&["alerts.write"]),
            server(&format!("/alerts/{}", Uuid::nil())),
            None,
            &[404],
        ),
        // Banners.
        op(
            Method::GET,
            "/banners",
            Account,
            "/banners",
            Body::None,
            &[200],
        ),
        op(
            Method::POST,
            "/banners/{id}/dismiss",
            Account,
            format!("/banners/{}/dismiss", Uuid::nil()),
            Body::None,
            &[404],
        ),
        // Ports, settings and suspension.
        get(
            "/servers/{id}/ports",
            Server(&["network.read"]),
            server("/ports"),
        ),
        op(
            Method::POST,
            "/servers/{id}/ports",
            Server(&["network.write"]),
            server("/ports"),
            Json(json!({})),
            &[422],
        )
        .harmless(server("/ports"), Json(json!({ "note": "a\nb" }))),
        op(
            Method::PATCH,
            "/servers/{id}/ports/{port}",
            Server(&["network.write"]),
            server(&format!("/ports/{}", ids.port)),
            Json(json!({ "note": "changed" })),
            &[404],
        )
        .harmless(
            server(&format!("/ports/{}", Uuid::nil())),
            Json(json!({ "note": "changed" })),
        ),
        op(
            Method::DELETE,
            "/servers/{id}/ports/{port}",
            Server(&["network.write"]),
            server(&format!("/ports/{}", ids.port)),
            None,
            &[404],
        )
        .harmless(server(&format!("/ports/{}", Uuid::nil())), None),
        op(
            Method::PATCH,
            "/servers/{id}/network-settings",
            AdminOnly(&["network.write"]),
            server("/network-settings"),
            Json(json!({ "limit": 5 })),
            &[422],
        )
        .harmless(server("/network-settings"), Json(json!({ "limit": 101 }))),
        op(
            Method::PATCH,
            "/servers/{id}",
            Server(&["server.rename"]),
            server(""),
            Json(json!({ "name": "renamed" })),
            &[422],
        )
        .harmless(server(""), Json(json!({ "name": "" }))),
        op(
            Method::PATCH,
            "/admin/servers/{id}",
            Admin,
            format!("/admin/servers/{}", ids.server),
            Json(json!({ "tags": ["changed"] })),
            &[404],
        )
        .harmless(
            format!("/admin/servers/{}", Uuid::nil()),
            Json(json!({ "tags": ["changed"] })),
        ),
        op(
            Method::POST,
            "/admin/servers/{id}/suspend",
            Admin,
            format!("/admin/servers/{}/suspend", ids.server),
            None,
            &[404],
        )
        .harmless(format!("/admin/servers/{}/suspend", Uuid::nil()), None),
        op(
            Method::POST,
            "/admin/servers/{id}/unsuspend",
            Admin,
            format!("/admin/servers/{}/unsuspend", ids.server),
            None,
            &[404],
        )
        .harmless(format!("/admin/servers/{}/unsuspend", Uuid::nil()), None),
        // Mounts.
        get("/admin/mounts", Admin, "/admin/mounts".into()),
        get("/private-networks", Networks, "/private-networks".into()),
        op(
            Method::POST,
            "/private-networks",
            NewNetwork,
            "/private-networks",
            Json(json!({ "name": "more", "node_id": ids.node })),
            &[422],
        )
        .harmless(
            "/private-networks".into(),
            Json(json!({ "name": "", "node_id": ids.node })),
        ),
        op(
            Method::PATCH,
            "/private-networks/{id}",
            Networks,
            format!("/private-networks/{}", Uuid::nil()),
            Json(json!({ "name": "changed" })),
            &[404],
        ),
        op(
            Method::DELETE,
            "/private-networks/{id}",
            Networks,
            format!("/private-networks/{}", Uuid::nil()),
            None,
            &[404],
        ),
        op(
            Method::PUT,
            "/private-networks/{id}/servers/{server}",
            Networks,
            format!("/private-networks/{}/servers/{}", Uuid::nil(), ids.server),
            Json(json!({ "alias": "lobby" })),
            &[404],
        ),
        op(
            Method::DELETE,
            "/private-networks/{id}/servers/{server}",
            Networks,
            format!("/private-networks/{}/servers/{}", Uuid::nil(), ids.server),
            None,
            &[404],
        ),
        op(
            Method::POST,
            "/admin/mounts",
            Admin,
            "/admin/mounts",
            Json(json!({ "name": "more", "source": "/srv/x", "target": "/x", "node_ids": [] })),
            &[422],
        )
        .harmless(
            "/admin/mounts".into(),
            Json(json!({ "name": "", "source": "/srv/x", "target": "/x", "node_ids": [] })),
        ),
        op(
            Method::PATCH,
            "/admin/mounts/{id}",
            Admin,
            format!("/admin/mounts/{}", ids.mount),
            Json(json!({ "name": "changed" })),
            &[404],
        )
        .harmless(
            format!("/admin/mounts/{}", Uuid::nil()),
            Json(json!({ "name": "changed" })),
        ),
        op(
            Method::DELETE,
            "/admin/mounts/{id}",
            Admin,
            format!("/admin/mounts/{}", ids.mount),
            None,
            &[404],
        )
        .harmless(format!("/admin/mounts/{}", Uuid::nil()), None),
        get(
            "/admin/servers/{id}/mounts",
            Admin,
            format!("/admin/servers/{}/mounts", ids.server),
        ),
        op(
            Method::PUT,
            "/admin/servers/{id}/mounts",
            Admin,
            format!("/admin/servers/{}/mounts", ids.server),
            Json(json!({ "mount_ids": [ids.mount] })),
            &[404],
        )
        .harmless(
            format!("/admin/servers/{}/mounts", Uuid::nil()),
            Json(json!({ "mount_ids": [] })),
        ),
        // Mod sources.
        get("/admin/integrations", Admin, "/admin/integrations".into()),
        op(
            Method::PATCH,
            "/admin/integrations",
            Admin,
            "/admin/integrations",
            Json(json!({ "members_may_install": false })),
            &[200],
        )
        .harmless("/admin/integrations".into(), Json(json!({}))),
        op(
            Method::PATCH,
            "/admin/integrations/{source}",
            Admin,
            "/admin/integrations/modrinth",
            Json(json!({ "enabled": false })),
            &[404],
        )
        .harmless(
            "/admin/integrations/nothing".into(),
            Json(json!({ "enabled": false })),
        ),
        op(
            Method::POST,
            "/admin/integrations/{source}/test",
            Admin,
            "/admin/integrations/modrinth/test",
            None,
            &[404],
        )
        .harmless("/admin/integrations/nothing/test".into(), None),
        // The server's template takes no mods, which is what is said once past the permission.
        op(
            Method::GET,
            "/servers/{id}/content/search",
            Server(&["files.read"]),
            server("/content/search"),
            None,
            &[409],
        ),
        op(
            Method::GET,
            "/servers/{id}/content/icon",
            Server(&["files.read"]),
            server("/content/icon?url=x"),
            None,
            &[409],
        ),
        op(
            Method::GET,
            "/servers/{id}/content/projects/{source}/{project}/versions",
            Server(&["files.read"]),
            server("/content/projects/modrinth/x/versions"),
            None,
            &[409],
        ),
        op(
            Method::GET,
            "/servers/{id}/modpacks/search",
            Server(&["files.read"]),
            server("/modpacks/search"),
            None,
            &[409],
        ),
        op(
            Method::GET,
            "/servers/{id}/modpacks/{source}/{project}",
            Server(&["files.read"]),
            server("/modpacks/modrinth/x"),
            None,
            &[409],
        ),
        op(
            Method::GET,
            "/servers/{id}/content",
            Server(&["files.read"]),
            server("/content"),
            None,
            &[409],
        ),
        op(
            Method::POST,
            "/servers/{id}/content/plan",
            Server(&["files.read"]),
            server("/content/plan"),
            Json(json!({ "items": [{ "source": "modrinth", "project_id": "x" }] })),
            &[409],
        ),
        op(
            Method::POST,
            "/servers/{id}/content/install",
            Server(&["mods.install"]),
            server("/content/install"),
            Json(json!({ "items": [{ "source": "modrinth", "project_id": "x" }] })),
            &[409],
        ),
        op(
            Method::POST,
            "/servers/{id}/content/update",
            Server(&["mods.install"]),
            server("/content/update"),
            Json(json!({})),
            &[409],
        ),
        op(
            Method::PATCH,
            "/servers/{id}/content/{item}",
            Server(&["mods.install"]),
            server(&format!("/content/{}", Uuid::nil())),
            Json(json!({ "pinned": true })),
            &[409],
        ),
        op(
            Method::DELETE,
            "/servers/{id}/content/{item}",
            Server(&["mods.install"]),
            server(&format!("/content/{}", Uuid::nil())),
            None,
            &[409],
        ),
        op(
            Method::POST,
            "/servers/{id}/modpacks",
            Server(&["mods.install"]),
            server("/modpacks"),
            Json(json!({ "source": "modrinth", "project_id": "x", "version_id": "y" })),
            &[409],
        ),
        op(
            Method::POST,
            "/servers/{id}/modpacks/upload",
            Server(&["mods.install"]),
            server("/modpacks/upload"),
            Json(json!({ "path": "/pack.mrpack" })),
            &[409],
        ),
        op(
            Method::GET,
            "/servers/{id}/modpacks/current",
            Server(&["files.read"]),
            server("/modpacks/current"),
            None,
            &[409],
        ),
        op(
            Method::PUT,
            "/servers/{id}/changes/{change}/files",
            Server(&["mods.install"]),
            server(&format!("/changes/{}/files?name=a.jar", Uuid::nil())),
            Bytes("a"),
            &[409],
        ),
        // The console; the test opens it as a socket and types into it.
        get("/servers/{id}/ws", Server(&["console.read"]), server("/ws")),
    ]
}

/// The operations of an API document as `(method, path without /api/v1)`.
fn operations(document: &str) -> BTreeSet<(String, String)> {
    let document: Value = serde_json::from_str(document).expect("the API document is JSON");
    document["paths"]
        .as_object()
        .expect("paths")
        .iter()
        .flat_map(|(path, item)| {
            let path = path.strip_prefix("/api/v1").expect("under /api/v1");
            item.as_object()
                .expect("a path item")
                .keys()
                .filter(|key| {
                    ["get", "put", "post", "patch", "delete", "head"].contains(&key.as_str())
                })
                .map(move |method| (method.to_uppercase(), path.to_owned()))
        })
        .collect()
}

#[test]
fn every_operation_of_the_api_is_in_the_table() {
    let listed: BTreeSet<(String, String)> = table(&Ids::default())
        .iter()
        .map(|op| (op.method.to_string(), op.spec.to_owned()))
        .collect();

    let served = operations(&kurogane::api::openapi_json().expect("the API document"));
    let missing: Vec<_> = served.difference(&listed).collect();
    assert!(missing.is_empty(), "not in the table: {missing:?}");
    let gone: Vec<_> = listed.difference(&served).collect();
    assert!(gone.is_empty(), "in the table only: {gone:?}");

    let written = operations(include_str!("../../../../docs/api/openapi.json"));
    let missing: Vec<_> = written.difference(&listed).collect();
    assert!(missing.is_empty(), "not in the table: {missing:?}");
}

#[derive(Clone)]
enum Auth {
    Nobody,
    Session(User),
    Key(String),
}

#[derive(Clone)]
struct Actor {
    name: String,
    auth: Auth,
    /// Acts as an admin.
    admin: bool,
    /// What they hold on the server; `None` if they may not know it exists.
    holds: Option<Vec<&'static str>>,
    /// An API key with a list of servers.
    limited: bool,
    /// The server is suspended while they try.
    suspended: bool,
}

impl Actor {
    fn new(name: impl Into<String>, auth: Auth, holds: Option<Vec<&'static str>>) -> Self {
        Self {
            name: name.into(),
            auth,
            admin: false,
            holds,
            limited: false,
            suspended: false,
        }
    }

    fn admin(mut self) -> Self {
        self.admin = true;
        self
    }

    fn suspended(mut self) -> Self {
        self.suspended = true;
        self
    }

    fn is_key(&self) -> bool {
        matches!(self.auth, Auth::Key(_))
    }

    /// What they can do with the server now.
    fn can(&self, permission: &str) -> bool {
        let Some(holds) = &self.holds else {
            return false;
        };
        let session_admin = self.admin && !self.is_key();
        session_admin || ((self.admin || !self.suspended) && holds.contains(&permission))
    }
}

enum Expect {
    Let,
    Refuse(&'static [u16]),
    Skip,
}

fn expect(actor: &Actor, need: Need) -> Expect {
    use Expect::{Let, Refuse, Skip};
    if let Need::Public = need {
        return if matches!(actor.auth, Auth::Nobody) {
            Let
        } else {
            Skip
        };
    }
    if matches!(actor.auth, Auth::Nobody) {
        return Refuse(&[401]);
    }
    let all = |needed: &[&str]| needed.iter().all(|permission| actor.can(permission));
    let sees = actor.holds.is_some();
    // A key for another server, which holds nothing on this one, was made with every permission.
    let no_networks = actor.is_key()
        && actor
            .holds
            .as_ref()
            .is_some_and(|holds| !holds.contains(&"network.write"));
    match need {
        Need::Public => Skip,
        Need::Networks | Need::NewNetwork if no_networks => Refuse(&[403]),
        Need::NewNetwork if actor.limited => Refuse(&[403]),
        Need::Networks | Need::NewNetwork => Let,
        Need::Account if actor.is_key() => Refuse(&[403]),
        Need::Account | Need::SignedIn => Let,
        // A key that acts as an admin, but only for some servers, does so on those alone.
        Need::Admin if actor.admin && actor.limited => Refuse(&[403]),
        Need::Admin if actor.admin => Let,
        Need::Admin => Refuse(&[404]),
        Need::People if actor.is_key() => Refuse(&[403]),
        Need::People if actor.admin => Let,
        Need::People => Refuse(&[404]),
        // Making servers is for admins; a key that acts as one, but only for some, is refused.
        Need::Create if actor.admin && actor.limited => Refuse(&[403]),
        Need::Create if actor.admin => Let,
        Need::Create => Refuse(&[404]),
        Need::SftpPassword if actor.is_key() && !sees => Refuse(&[403, 404]),
        Need::SftpPassword if actor.is_key() => Refuse(&[403]),
        _ if !sees => Refuse(&[404]),
        Need::See => Let,
        Need::BudgetOwner => Refuse(&[403]),
        Need::Server(needed) if all(needed) => Let,
        Need::AdminOnly(needed) if actor.admin && all(needed) => Let,
        Need::SftpPassword if actor.can("files.sftp") => Let,
        Need::Server(_) | Need::AdminOnly(_) | Need::SftpPassword => Refuse(&[403]),
    }
}

struct Matrix {
    fleet: Fleet,
    node: FileNode,
    web: socket::Web,
    ids: Ids,
    owner: User,
    other: Uuid,
}

impl Matrix {
    async fn new(pool: &PgPool) -> Self {
        let (fleet, port) = listening(pool).await;
        // The admin has no two-factor, without which its admin keys would be plain ones.
        require(&fleet, "nobody").await;
        let node = FileNode::join(&fleet, port, "london-01").await;
        fleet.allocate(node.id, "25640-25649").await;
        node.put("a.txt", "a file");

        let version = |reply: Value| uuid(&reply["template"]["id"]);
        let template = version(templates::add(&fleet, &templates::tiny()).await);
        let body = templates::server_of(&fleet, node.id, &json!(template), "smp").await;
        let server = node.server_from(&fleet, &body).await;
        let other = node.server(&fleet, "other").await;
        let mut later = templates::tiny();
        later["description"] = json!("a later version");
        let latest = version(templates::change(&fleet, &json!(template), &later).await);
        let spare_template = version(templates::add(&fleet, &templates::tiny()).await);
        let doomed_template = version(templates::add(&fleet, &templates::tiny()).await);

        let groups = sqlx::query_scalar("SELECT id FROM template_groups ORDER BY position DESC")
            .fetch_all(&fleet.pool)
            .await
            .expect("the template groups");

        let owner = fleet.user("owner").await;
        fleet.set_owner(server, &owner).await;
        fleet.set_owner(other, &owner).await;
        let target = fleet.user("target").await;
        fleet.share(server, &target, &["console.read"]).await;
        let victim = fleet.user("victim").await;
        // So that a refused `DELETE` of a budget would show.
        sqlx::query("INSERT INTO budgets (user_id, servers, node_ids) VALUES ($1, 1, $2)")
            .bind(victim.id)
            .bind(vec![node.id])
            .execute(&fleet.pool)
            .await
            .expect("a budget");
        let spare_node = uuid(&fleet.new_node("spare").await["node"]["id"]);
        let job = sqlx::query_scalar("SELECT id FROM jobs WHERE server_id = $1 LIMIT 1")
            .bind(server)
            .fetch_one(&fleet.pool)
            .await
            .expect("a job");
        let session = sqlx::query_scalar("SELECT id FROM sessions WHERE user_id = $1")
            .bind(owner.id)
            .fetch_one(&fleet.pool)
            .await
            .expect("the owner's session");
        let key = make_key(&fleet, &owner, &key_body(&["console.read"])).await;
        let body = json!({ "email": "pending@example.test", "is_admin": false });
        let reply = fleet.post(&fleet.admin, "/admin/invites", &body).await;
        let invite = uuid(&assert_status(&reply, 201).json()["invite"]["id"]);
        let path = format!("/servers/{server}/schedules");
        let reply = fleet.post(&fleet.admin, &path, &schedule("kept")).await;
        let schedule = uuid(&assert_status(&reply, 201).json()["id"]);
        let web = socket::listen(&fleet).await;
        let database = Uuid::now_v7();
        // As a real one has: without it the redacted endpoints give nothing.
        let password = fleet
            .state
            .secret_key()
            .expect("key")
            .seal(database, b"database-password")
            .expect("sealed");
        sqlx::query(
            "WITH host AS (INSERT INTO database_hosts (id, name, address, port, tls, username) \
                           VALUES ($1, 'db', '127.0.0.1', 1, 'off', 'a') RETURNING id) \
             INSERT INTO databases (id, server_id, host_id, name, username, password, connect_from, \
                                    status) \
             SELECT $1, $2, id, 'd', 'u', $3, '%', 'ready' FROM host",
        )
        .bind(database)
        .bind(server)
        .bind(password)
        .execute(&fleet.pool)
        .await
        .expect("a database");
        let port = sqlx::query_scalar(
            "SELECT id FROM allocations WHERE server_id = $1 AND protocol = 'tcp'",
        )
        .bind(server)
        .fetch_one(&fleet.pool)
        .await
        .expect("the port");
        let mount = sqlx::query_scalar(
            "INSERT INTO mounts (id, name, source, target, read_only) \
             VALUES ($1, 'maps', '/srv/maps', '/data', true) RETURNING id",
        )
        .bind(Uuid::now_v7())
        .fetch_one(&fleet.pool)
        .await
        .expect("a mount");
        let [token, own_token, shared, name] = dns(&fleet.pool, server, owner.id).await;
        let ids = Ids {
            token,
            own_token,
            shared,
            name,
            port,
            mount,
            database,
            server,
            node: node.id,
            spare_node,
            job,
            schedule,
            latest,
            spare_template,
            doomed_template,
            groups,
            owner: owner.id,
            target: target.id,
            victim: victim.id,
            session,
            key: key.id,
            invite,
            fresh_invite: Uuid::nil(),
            backup: backups::insert(&fleet.pool, server, node.id, "kept", None).await,
            storage: backups::insert_storage(&fleet.pool, None, "spare").await,
            own_storage: backups::insert_storage(&fleet.pool, Some(owner.id), "mine").await,
            target_hook: insert_hook(&fleet.pool, None).await,
            own_hook: insert_hook(&fleet.pool, Some(owner.id)).await,
        };
        Self {
            fleet,
            node,
            web,
            ids,
            owner,
            other,
        }
    }

    async fn member(&self, name: &str, permissions: &[&'static str]) -> Actor {
        let user = self.fleet.user(name).await;
        self.fleet.share(self.ids.server, &user, permissions).await;
        let holds = permissions
            .iter()
            .copied()
            .filter(|permission| *permission != "server.delete")
            .collect();
        Actor::new(
            format!("a member with {permissions:?}"),
            Auth::Session(user),
            Some(holds),
        )
    }

    /// A key of `owner`'s with these permissions.
    async fn key(
        &self,
        owner: &User,
        permissions: &[&str],
        admin: bool,
        server: Option<Uuid>,
    ) -> Auth {
        let mut body = key_body(permissions);
        body["admin"] = json!(admin);
        if let Some(server) = server {
            body["server_ids"] = json!([server]);
        }
        Auth::Key(make_key(&self.fleet, owner, &body).await.key)
    }

    /// Everything a refused request could have changed, table by table.
    async fn database(&self) -> BTreeMap<String, Vec<String>> {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT tablename::text FROM pg_tables \
             WHERE schemaname = 'public' AND tablename <> '_sqlx_migrations'",
        )
        .fetch_all(&self.fleet.pool)
        .await
        .expect("tables");
        let mut all = BTreeMap::new();
        for table in tables {
            // What using a session or a key, or a node's heartbeat, moves is left out.
            let query = match table.as_str() {
                "nodes" => "SELECT concat(id, name, certificate_fingerprint) FROM nodes ORDER BY 1"
                    .to_owned(),
                name => {
                    let moving = if name == "sessions" {
                        "last_seen_at,last_used_at,last_ip,user_agent,expires_at"
                    } else {
                        "last_seen_at,last_used_at,last_ip"
                    };
                    format!(
                        "SELECT (to_jsonb(t) - '{{{moving}}}'::text[])::text \
                         FROM \"{name}\" t ORDER BY 1"
                    )
                }
            };
            let rows = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
                .fetch_all(&self.fleet.pool)
                .await
                .expect("read a table");
            all.insert(table, rows);
        }
        all
    }

    /// What the node has been asked to do so far.
    fn asked(&self) -> (usize, usize, usize) {
        let seen = self.node.seen.lock().expect("seen");
        (
            seen.commands.len(),
            seen.requests.len(),
            seen.transfers.len(),
        )
    }

    fn headers(actor: &Actor) -> Vec<(&'static str, String)> {
        match &actor.auth {
            Auth::Nobody => vec![("origin", ORIGIN.to_owned())],
            Auth::Session(user) => vec![
                ("origin", ORIGIN.to_owned()),
                ("cookie", format!("{COOKIE}={}", user.token)),
            ],
            Auth::Key(key) => vec![("authorization", format!("Bearer {key}"))],
        }
    }

    async fn open(&self, actor: &Actor) -> Result<socket::Socket, u16> {
        let headers = Self::headers(actor);
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        self.web.open_with(self.ids.server, &headers).await
    }

    async fn send(&self, actor: &Actor, method: &Method, probe: &Probe) -> Reply {
        let call = match &actor.auth {
            Auth::Nobody => page(method.clone(), &probe.path, None),
            Auth::Session(user) => page(method.clone(), &probe.path, Some(user)),
            Auth::Key(key) => keyed(method.clone(), &probe.path, key),
        };
        let call = match &probe.body {
            Body::None => call,
            Body::Json(body) => call.json(body),
            Body::Bytes(bytes) => call
                .header("content-type", "application/octet-stream")
                .body(*bytes),
        };
        self.fleet.panel.send(call).await
    }

    async fn suspend(&self, suspended: bool) {
        sqlx::query("UPDATE servers SET suspended = $2 WHERE id = $1")
            .bind(self.ids.server)
            .bind(suspended)
            .execute(&self.fleet.pool)
            .await
            .expect("suspend");
    }

    /// Everything each actor must be refused. Nothing may change meanwhile.
    async fn refused(&self, actors: &[Actor], wrong: &mut Vec<String>) {
        let ops = table(&self.ids);
        settle().await;
        let asked = self.asked();
        for actor in actors {
            self.suspend(actor.suspended).await;
            let before = self.database().await;
            for op in &ops {
                let Expect::Refuse(statuses) = expect(actor, op.need) else {
                    continue;
                };
                let what = format!("{}: {} {}", actor.name, op.method, op.real.path);
                if op.spec.ends_with("/ws") {
                    match self.open(actor).await {
                        Err(status) if statuses.contains(&status) => {}
                        Err(status) => {
                            wrong.push(format!("{what}: {status}, expected {statuses:?}"));
                        }
                        Ok(_) => wrong.push(format!("{what}: opened, expected {statuses:?}")),
                    }
                    continue;
                }
                let reply = self.send(actor, &op.method, &op.real).await;
                let status = reply.status.as_u16();
                let code = match status {
                    401 => "unauthenticated",
                    403 => "forbidden",
                    _ => "not_found",
                };
                if !statuses.contains(&status) {
                    wrong.push(format!(
                        "{what}: {status} {}, expected {statuses:?}",
                        reply.text()
                    ));
                } else if reply.json()["code"] != code {
                    wrong.push(format!("{what}: {}, expected {code}", reply.text()));
                }
            }
            let after = self.database().await;
            let changed: Vec<&String> = after
                .iter()
                .filter(|(table, rows)| before.get(*table) != Some(rows))
                .map(|(table, _)| table)
                .collect();
            if !changed.is_empty() {
                wrong.push(format!("{}: refused, yet {changed:?} changed", actor.name));
            }
        }
        self.suspend(false).await;
        settle().await;
        let now = self.asked();
        if now != asked {
            wrong.push(format!(
                "the node was asked for something by refused requests: {asked:?} then {now:?} \
                 (commands, file requests, transfers)"
            ));
        }
    }

    /// Everything each actor may do.
    async fn allowed(&mut self, actors: &[Actor], wrong: &mut Vec<String>) {
        for actor in actors {
            self.suspend(actor.suspended).await;
            let count = table(&self.ids).len();
            for index in 0..count {
                let op = table(&self.ids).swap_remove(index);
                if !matches!(expect(actor, op.need), Expect::Let) {
                    continue;
                }
                if op.spec == "/admin/invites/{id}" {
                    self.ids.fresh_invite = self.insert_invite().await;
                }
                let op = table(&self.ids).swap_remove(index);
                let what = format!("{}: {} {}", actor.name, op.method, op.harmless.path);
                if op.spec.ends_with("/ws") {
                    self.console(actor, &what, wrong).await;
                    continue;
                }
                let reply = self.send(actor, &op.method, &op.harmless).await;
                let status = reply.status.as_u16();
                if !op.passes.contains(&status) {
                    wrong.push(format!(
                        "{what}: {status} {}, expected {:?}",
                        reply.text(),
                        op.passes
                    ));
                    continue;
                }
                if op.method == Method::GET {
                    self.shows(actor, &op, &reply, wrong);
                }
            }
        }
        self.suspend(false).await;
    }

    /// The list and the server itself say what the actor may see and do.
    fn shows(&self, actor: &Actor, op: &Op, reply: &Reply, wrong: &mut Vec<String>) {
        if op.spec == "/servers" {
            let listed = reply.json()["items"]
                .as_array()
                .expect("items")
                .iter()
                .any(|server| server["id"] == json!(self.ids.server));
            if listed != actor.holds.is_some() {
                wrong.push(format!("{}: the server is listed: {listed}", actor.name));
            }
        }
        if op.spec == "/servers/{id}" {
            let mut expected: Vec<&str> = PERMISSIONS
                .into_iter()
                .filter(|permission| actor.can(permission))
                .collect();
            expected.sort_unstable();
            let mut got: Vec<String> =
                serde_json::from_value(reply.json()["permissions"].clone()).expect("permissions");
            got.sort_unstable();
            if got != expected {
                wrong.push(format!(
                    "{}: permissions {got:?}, expected {expected:?}",
                    actor.name
                ));
            }
        }
    }

    /// Opens the console and types a command, which needs `console.write`.
    async fn console(&self, actor: &Actor, what: &str, wrong: &mut Vec<String>) {
        let mut socket = match self.open(actor).await {
            Ok(socket) => socket,
            Err(status) => {
                wrong.push(format!("{what}: {status}, expected a socket"));
                return;
            }
        };
        socket.of_type("state").await;
        let text = format!("say {}", Uuid::now_v7());
        socket.command(&text).await;
        let typed = |seen: &Seen| {
            seen.commands.iter().any(
                |command| matches!(&command.action, Some(Action::Input(input)) if *input == text),
            )
        };
        if actor.can("console.write") {
            self.node
                .until("the command", |seen| typed(seen).then_some(()))
                .await;
        } else {
            let error = socket.of_type("error").await;
            if error["code"] != "forbidden" {
                wrong.push(format!("{what}: a command was answered {error}"));
            }
            if typed(&self.node.seen.lock().expect("seen")) {
                wrong.push(format!("{what}: a command reached the server"));
            }
        }
    }

    async fn insert_invite(&self) -> Uuid {
        let id = Uuid::now_v7();
        let mut hash = [0; 32];
        getrandom::fill(&mut hash).expect("random bytes");
        sqlx::query(
            "INSERT INTO invites (id, email, is_admin, token_hash, expires_at) \
             VALUES ($1, $2, false, $3, now() + interval '1 day')",
        )
        .bind(id)
        .bind(format!("{id}@example.test"))
        .bind(hash.as_slice())
        .execute(&self.fleet.pool)
        .await
        .expect("insert an invite");
        id
    }

    async fn run(mut self, actors: Vec<Actor>) {
        let mut wrong = Vec::new();
        // Refusals first: what is let through changes things.
        self.refused(&actors, &mut wrong).await;
        self.allowed(&actors, &mut wrong).await;
        assert!(
            wrong.is_empty(),
            "{} wrong answers:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }
}

/// One person may have 25 keys, fewer than there are permissions.
fn halves() -> (&'static [&'static str], &'static [&'static str]) {
    const ALL: &[&str] = &PERMISSIONS;
    ALL.split_at(ALL.len() / 2)
}

fn every_permission() -> Vec<&'static str> {
    PERMISSIONS.to_vec()
}

fn all_but(permission: &str) -> Vec<&'static str> {
    PERMISSIONS
        .into_iter()
        .filter(|other| *other != permission)
        .collect()
}

/// What an owner has without being granted anything.
fn owners() -> Vec<&'static str> {
    PERMISSIONS
        .into_iter()
        .filter(|p| !["server.delete", "startup.command"].contains(p))
        .collect()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn everyone_with_a_session_and_nobody(pool: PgPool) {
    let matrix = Matrix::new(&pool).await;
    let stranger = matrix.fleet.user("stranger").await;
    let admin = matrix.fleet.admin.clone();
    let everything = matrix.member("everything", &PERMISSIONS).await;
    let actors = vec![
        Actor::new("nobody", Auth::Nobody, None),
        Actor::new("a stranger", Auth::Session(stranger), None),
        Actor::new(
            "the owner",
            Auth::Session(matrix.owner.clone()),
            Some(owners()),
        ),
        Actor::new(
            "an admin",
            Auth::Session(admin.clone()),
            Some(every_permission()),
        )
        .admin(),
        Actor::new(
            "the owner of a suspended server",
            Auth::Session(matrix.owner.clone()),
            Some(owners()),
        )
        .suspended(),
        everything.suspended(),
        Actor::new(
            "an admin of a suspended server",
            Auth::Session(admin),
            Some(every_permission()),
        )
        .admin()
        .suspended(),
    ];

    matrix.run(actors).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn members_with_each_single_permission(pool: PgPool) {
    let matrix = Matrix::new(&pool).await;
    let mut actors = Vec::new();
    for (n, permission) in PERMISSIONS.into_iter().enumerate() {
        actors.push(matrix.member(&format!("one{n}"), &[permission]).await);
    }

    matrix.run(actors).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn members_with_all_but_one_permission(pool: PgPool) {
    let matrix = Matrix::new(&pool).await;
    let mut actors = Vec::new();
    for (n, permission) in PERMISSIONS.into_iter().enumerate() {
        actors.push(
            matrix
                .member(&format!("but{n}"), &all_but(permission))
                .await,
        );
    }

    matrix.run(actors).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_owners_api_keys_first_half(pool: PgPool) {
    an_owners_api_keys(pool, halves().0).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_owners_api_keys_second_half(pool: PgPool) {
    an_owners_api_keys(pool, halves().1).await;
}

async fn an_owners_api_keys(pool: PgPool, permissions: &[&'static str]) {
    let matrix = Matrix::new(&pool).await;
    let owner = matrix.owner.clone();
    let mut actors = Vec::new();
    for &permission in permissions {
        let auth = matrix.key(&owner, &[permission], false, None).await;
        let holds = owners().into_iter().filter(|p| *p == permission).collect();
        actors.push(Actor::new(
            format!("an owner's key with {permission}"),
            auth,
            Some(holds),
        ));
    }
    let auth = matrix
        .key(&owner, &PERMISSIONS, false, Some(matrix.other))
        .await;
    let mut limited = Actor::new("an owner's key for another server", auth, None);
    limited.limited = true;
    actors.push(limited);
    let auth = matrix.key(&owner, &PERMISSIONS, false, None).await;
    actors.push(Actor::new("an owner's key, server suspended", auth, Some(owners())).suspended());

    matrix.run(actors).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn admin_keys_with_each_single_permission_first_half(pool: PgPool) {
    admin_keys_with_each_single_permission(pool, halves().0).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn admin_keys_with_each_single_permission_second_half(pool: PgPool) {
    admin_keys_with_each_single_permission(pool, halves().1).await;
}

async fn admin_keys_with_each_single_permission(pool: PgPool, permissions: &[&'static str]) {
    let matrix = Matrix::new(&pool).await;
    let admin = matrix.fleet.admin.clone();
    let mut actors = Vec::new();
    for &permission in permissions {
        let auth = matrix.key(&admin, &[permission], true, None).await;
        actors.push(
            Actor::new(
                format!("an admin key with {permission}"),
                auth,
                Some(vec![permission]),
            )
            .admin(),
        );
    }

    matrix.run(actors).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn admin_keys_with_all_but_one_permission_first_half(pool: PgPool) {
    admin_keys_with_all_but_one_permission(pool, halves().0).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn admin_keys_with_all_but_one_permission_second_half(pool: PgPool) {
    admin_keys_with_all_but_one_permission(pool, halves().1).await;
}

async fn admin_keys_with_all_but_one_permission(pool: PgPool, permissions: &[&'static str]) {
    let matrix = Matrix::new(&pool).await;
    let admin = matrix.fleet.admin.clone();
    let mut actors = Vec::new();
    for &permission in permissions {
        let auth = matrix.key(&admin, &all_but(permission), true, None).await;
        actors.push(
            Actor::new(
                format!("an admin key with all but {permission}"),
                auth,
                Some(all_but(permission)),
            )
            .admin(),
        );
    }

    matrix.run(actors).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn admins_keys_without_admin_access_or_for_another_server(pool: PgPool) {
    let matrix = Matrix::new(&pool).await;
    let admin = matrix.fleet.admin.clone();
    let auth = matrix.key(&admin, &PERMISSIONS, false, None).await;
    let plain = Actor::new("an admin's key without admin access", auth, None);
    let auth = matrix
        .key(&admin, &PERMISSIONS, true, Some(matrix.other))
        .await;
    let mut limited = Actor::new("an admin key for another server", auth, None).admin();
    limited.limited = true;
    let auth = matrix
        .key(&admin, &PERMISSIONS, true, Some(matrix.ids.server))
        .await;
    let mut listed = Actor::new(
        "an admin key for this server",
        auth,
        Some(every_permission()),
    )
    .admin()
    .suspended();
    listed.limited = true;
    let auth = matrix.key(&admin, &PERMISSIONS, true, None).await;
    let suspended = Actor::new(
        "an admin key, server suspended",
        auth,
        Some(every_permission()),
    )
    .admin()
    .suspended();

    matrix.run(vec![plain, limited, listed, suspended]).await;
}
