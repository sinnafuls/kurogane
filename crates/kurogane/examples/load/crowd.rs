//! The people: each has one tab that stays on a page for a while and asks what that page of
//! the web app asks, as often as it does, and one console socket that stays open.
//!
//! Every request has a time at which it is due, set by the clock and not by when the answer
//! before it came. Latency is counted from then, so that a stalled panel shows.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use flate2::read::GzDecoder;
use futures_util::StreamExt;
use serde_json::Value;
use tokio::time::{Instant, sleep, sleep_until};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
use uuid::Uuid;

use crate::{Panel, report::Stats};

pub struct Person {
    pub number: usize,
    pub admin: bool,
    pub cookie: String,
    /// The servers this person may see; for an admin, all of them.
    pub servers: Arc<Vec<Uuid>>,
    pub nodes: Arc<Vec<Uuid>>,
}

#[derive(Default)]
pub struct Sockets {
    pub opened: AtomicU64,
    pub dropped: AtomicU64,
    pub messages: AtomicU64,
}

#[derive(Clone, Copy)]
enum Page {
    Servers,
    Server,
    Console,
    Backups,
    Schedules,
    Activity,
    AccountActivity,
    Nodes,
    Node,
    Overview,
    AuditLog,
}

const MEMBER_PAGES: [Page; 7] = [
    Page::Servers,
    Page::Server,
    Page::Console,
    Page::Backups,
    Page::Schedules,
    Page::Activity,
    Page::AccountActivity,
];

const ADMIN_PAGES: [Page; 11] = [
    Page::Servers,
    Page::Overview,
    Page::Nodes,
    Page::AuditLog,
    Page::Server,
    Page::Node,
    Page::Backups,
    Page::Activity,
    Page::Console,
    Page::Schedules,
    Page::AccountActivity,
];

struct Tab {
    person: Person,
    panel: Arc<Panel>,
    client: reqwest::Client,
    stats: Arc<Stats>,
}

impl Tab {
    /// One read, counted under `label` from the time it was due. It is compressed as for a
    /// browser, and thrown away.
    async fn get(&self, label: &'static str, path: &str, due: Instant) {
        self.ask(label, path, due, "gzip, br").await;
    }

    /// A read whose answer decides what is asked next. There is no Brotli decoder here.
    async fn get_json(&self, label: &'static str, path: &str, due: Instant) -> Option<Value> {
        let (compressed, body) = self.ask(label, path, due, "gzip").await?;
        if compressed {
            serde_json::from_reader(GzDecoder::new(&body[..])).ok()
        } else {
            serde_json::from_slice(&body).ok()
        }
    }

    async fn ask(
        &self,
        label: &'static str,
        path: &str,
        due: Instant,
        encodings: &str,
    ) -> Option<(bool, Vec<u8>)> {
        let asked = async {
            let response = self
                .client
                .get(format!("{}/api/v1{path}", self.panel.url))
                .header("cookie", &self.person.cookie)
                .header("accept-encoding", encodings)
                .send()
                .await?;
            let status = response.status();
            let gzip = response
                .headers()
                .get("content-encoding")
                .is_some_and(|encoding| encoding == "gzip");
            Ok::<_, reqwest::Error>((status, gzip, response.bytes().await?))
        };
        let (answer, error) = match asked.await {
            Ok((status, gzip, body)) if status == 200 => (Some((gzip, body.to_vec())), None),
            // A refusal is too small to be compressed.
            Ok((status, _, body)) => (
                None,
                Some(format!("{status} {}", String::from_utf8_lossy(&body))),
            ),
            Err(error) => (None, Some(error.to_string())),
        };
        self.stats.record(label, due, due.elapsed(), error);
        answer
    }

    /// The whole server list, a page at a time, as the web app walks it.
    async fn server_list(&self, due: Instant) {
        let label = if self.person.admin {
            "GET /servers (admin, one page of 100)"
        } else {
            "GET /servers (member)"
        };
        let mut path = "/servers?limit=100".to_owned();
        let mut page_due = due;
        while let Some(page) = self.get_json(label, &path, page_due).await {
            let Some(cursor) = page["next_cursor"].as_str() else {
                break;
            };
            path = format!("/servers?limit=100&cursor={cursor}");
            page_due = Instant::now();
        }
        if self.person.admin {
            self.stats.record(
                "whole server list (admin, not judged)",
                due,
                due.elapsed(),
                None,
            );
        }
    }

    /// Stays on a page until `leave`, asking what it asks.
    async fn visit(&self, page: Page, server: Uuid, node: Uuid, from: Instant, leave: Instant) {
        // A page is opened by going to it, and the layout asks who is signed in.
        // What a page asks as it opens goes out together.
        let session = self.get("GET /auth/session", "/auth/session", from);
        let every = Duration::from_secs(match page {
            Page::Backups => 30,
            Page::Schedules | Page::Overview => 15,
            // The log and the activity are read by hand, a page every few seconds.
            Page::Activity | Page::AccountActivity | Page::AuditLog => 4,
            _ => 5,
        });
        let base = format!("/servers/{server}");
        if matches!(page, Page::Server | Page::Console) {
            let path = format!("{base}/extensions");
            tokio::join!(
                session,
                self.get("GET /servers/{id}/extensions", &path, from),
                self.get("GET /servers/{id}", &base, from),
            );
        } else if matches!(page, Page::Node) {
            let path = format!("/admin/nodes/{node}/allocations?limit=100");
            tokio::join!(
                session,
                self.get("GET /admin/nodes/{id}/allocations", &path, from),
            );
        } else {
            session.await;
        }
        let mut due = from;
        let mut cursor: Option<String> = None;
        let mut turn = 0;
        while due < leave {
            sleep_until(due).await;
            match page {
                Page::Servers => {
                    if self.person.admin {
                        tokio::join!(
                            self.server_list(due),
                            self.get("GET /admin/nodes", "/admin/nodes?limit=100", due),
                        );
                    } else {
                        self.server_list(due).await;
                    }
                }
                Page::Server => {
                    let changes = format!("{base}/changes");
                    tokio::join!(
                        self.get("GET /servers/{id}", &base, due),
                        self.get("GET /servers/{id}/changes", &changes, due),
                    );
                }
                // The console's state comes over its socket.
                Page::Console => {
                    let changes = format!("{base}/changes");
                    self.get("GET /servers/{id}/changes", &changes, due).await;
                }
                Page::Backups => {
                    let list = format!("{base}/backups?limit=100");
                    let settings = format!("{base}/backup-settings");
                    tokio::join!(
                        self.get("GET /servers/{id}/backups", &list, due),
                        self.get("GET /servers/{id}/backup-settings", &settings, due),
                    );
                }
                Page::Schedules => {
                    let path = format!("{base}/schedules");
                    let list = self
                        .get_json("GET /servers/{id}/schedules", &path, due)
                        .await;
                    // Someone opens the runs of the first.
                    if let Some(id) = list.as_ref().and_then(|list| list[0]["id"].as_str()) {
                        let runs = format!("{path}/{id}/runs");
                        self.get(
                            "GET /servers/{id}/schedules/{id}/runs",
                            &runs,
                            Instant::now(),
                        )
                        .await;
                    }
                }
                Page::Activity | Page::AccountActivity | Page::AuditLog => {
                    let (label, path) = match page {
                        Page::Activity => {
                            ("GET /servers/{id}/activity", format!("{base}/activity"))
                        }
                        Page::AccountActivity => {
                            ("GET /account/activity", "/account/activity".to_owned())
                        }
                        // Read through, then filtered, then searched for a word few lines have.
                        _ => match turn % 4 {
                            2 => (
                                "GET /admin/audit-log?category=",
                                "/admin/audit-log?category=admin".to_owned(),
                            ),
                            3 => (
                                "GET /admin/audit-log?q= (search)",
                                "/admin/audit-log?q=rare-needle".to_owned(),
                            ),
                            _ => ("GET /admin/audit-log", "/admin/audit-log".to_owned()),
                        },
                    };
                    let joint = if path.contains('?') { '&' } else { '?' };
                    let mut path = format!("{path}{joint}limit=50");
                    if let Some(cursor) = &cursor
                        && turn % 4 == 1
                    {
                        path = format!("{path}&cursor={cursor}");
                    }
                    let answer = self.get_json(label, &path, due).await;
                    cursor =
                        answer.and_then(|page| page["next_cursor"].as_str().map(str::to_owned));
                }
                Page::Nodes => {
                    self.get("GET /admin/nodes", "/admin/nodes?limit=100", due)
                        .await;
                }
                Page::Node => {
                    let path = format!("/admin/nodes/{node}");
                    self.get("GET /admin/nodes/{id}", &path, due).await;
                }
                Page::Overview => {
                    self.get("GET /admin/overview", "/admin/overview", due)
                        .await;
                }
            }
            turn += 1;
            due += every;
        }
    }
}

/// Goes from page to page for ever.
pub async fn browse(person: Person, panel: Arc<Panel>, stats: Arc<Stats>) {
    let tab = Tab {
        client: reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("an HTTP client"),
        person,
        panel,
        stats,
    };
    let number = tab.person.number;
    // Spread out, so that not everyone asks at the same moment.
    let mut from = Instant::now() + Duration::from_millis(number as u64 * 197);
    for visit in 0..=usize::MAX {
        let pages: &[Page] = if tab.person.admin {
            &ADMIN_PAGES
        } else {
            &MEMBER_PAGES
        };
        let page = pages[(number + visit) % pages.len()];
        let server = tab.person.servers[(number * 31 + visit * 17) % tab.person.servers.len()];
        let node = tab.person.nodes[(number + visit * 7) % tab.person.nodes.len()];
        let leave = from + Duration::from_secs(10 + ((number * 7 + visit * 3) % 11) as u64);
        sleep_until(from).await;
        tab.visit(page, server, node, from, leave).await;
        from = leave;
    }
}

/// Holds one console open, and opens it again when it drops, as the web app does.
pub async fn watch(panel: Arc<Panel>, cookie: String, server: Uuid, sockets: Arc<Sockets>) {
    let mut wait = 1;
    loop {
        let url = format!(
            "{}/api/v1/servers/{server}/ws",
            panel.url.replace("http://", "ws://")
        );
        let mut request = url.into_client_request().expect("a WebSocket request");
        let headers = request.headers_mut();
        headers.insert("cookie", cookie.parse().expect("a header"));
        headers.insert("origin", panel.origin.parse().expect("a header"));
        if let Ok((mut socket, _)) = tokio_tungstenite::connect_async(request).await {
            sockets.opened.fetch_add(1, Relaxed);
            wait = 1;
            while let Some(Ok(message)) = socket.next().await {
                if matches!(message, Message::Text(_)) {
                    sockets.messages.fetch_add(1, Relaxed);
                }
            }
            sockets.dropped.fetch_add(1, Relaxed);
        }
        sleep(Duration::from_secs(wait)).await;
        wait = (wait * 2).min(30);
    }
}
