//! What must survive a restart of the daemon, in a local SQLite file.

use std::path::Path;

use kurogane_core::lifecycle::State;
use kurogane_proto::v1::{CommandResult, ConsoleLine, FileJobStatus, ServerSpec};
use prost::Message;
use serde::{Deserialize, Serialize};
use sqlx::{
    Row, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use uuid::Uuid;

/// Longer than the hour the panel may repeat a command for.
const COMMANDS_KEPT_MS: i64 = 2 * 60 * 60 * 1000;

/// Everything about a server but its settings and console.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Record {
    pub state: State,
    pub changed_at_ms: i64,
    pub started_at_ms: Option<i64>,
    /// The console's next line number when the server was last started.
    pub first_seq: u64,
    /// The kernel's count of out-of-memory kills when the server was last started.
    pub oom_kills: u64,
    pub exit_code: Option<i64>,
    pub out_of_memory: bool,
    pub problem: String,
    /// Automatic restarts since the server last stayed up.
    pub restarts: usize,
    /// When a crashed server is started again.
    pub restart_at_ms: Option<i64>,
    /// A restart is stopping the server.
    pub then_start: bool,
    pub deleting: bool,
    /// Stopped because nobody played, and listening for someone who joins.
    #[serde(default)]
    pub asleep: bool,
}

impl Record {
    pub fn new() -> Self {
        Self {
            state: State::Created,
            changed_at_ms: crate::console::now_ms(),
            started_at_ms: None,
            first_seq: 1,
            oom_kills: 0,
            exit_code: None,
            out_of_memory: false,
            problem: String::new(),
            restarts: 0,
            restart_at_ms: None,
            then_start: false,
            deleting: false,
            asleep: false,
        }
    }
}

#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
}

pub struct Stored {
    pub id: Uuid,
    pub spec: ServerSpec,
    pub record: Record,
}

impl Store {
    pub async fn open(path: &Path) -> anyhow::Result<Self> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal);
        // One writer: there is nothing to gain from more, and no lock can be busy.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS servers (
                 id TEXT PRIMARY KEY, spec BLOB NOT NULL, record TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS consoles (
                 server TEXT PRIMARY KEY, next_seq INTEGER NOT NULL, checkpoint TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS lines (
                 server TEXT NOT NULL, seq INTEGER NOT NULL, line BLOB NOT NULL,
                 PRIMARY KEY (server, seq));
             CREATE TABLE IF NOT EXISTS commands (
                 id TEXT PRIMARY KEY, result BLOB NOT NULL, at_ms INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS file_jobs (
                 id TEXT PRIMARY KEY, status BLOB NOT NULL, ended_at_ms INTEGER);",
        )
        .execute(&pool)
        .await?;
        Ok(Self { pool })
    }

    /// Every stored server. One that cannot be read is given by its ID, as stored, with why.
    pub async fn servers(&self) -> anyhow::Result<Vec<Result<Stored, (String, anyhow::Error)>>> {
        let rows = sqlx::query("SELECT id, spec, record FROM servers")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let read = || {
                    anyhow::Ok(Stored {
                        id: Uuid::parse_str(row.try_get::<&str, _>(0)?)?,
                        spec: ServerSpec::decode(row.try_get::<&[u8], _>(1)?)?,
                        record: serde_json::from_str(row.try_get::<&str, _>(2)?)?,
                    })
                };
                read().map_err(|error| (row.try_get(0).unwrap_or_default(), error))
            })
            .collect())
    }

    pub async fn save(&self, id: Uuid, spec: &ServerSpec, record: &Record) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO servers (id, spec, record) VALUES (?, ?, ?)
             ON CONFLICT (id) DO UPDATE SET spec = excluded.spec, record = excluded.record",
        )
        .bind(id.to_string())
        .bind(spec.encode_to_vec())
        .bind(serde_json::to_string(record)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn forget(&self, id: Uuid) -> anyhow::Result<()> {
        let id = id.to_string();
        let mut tx = self.pool.begin().await?;
        for statement in [
            "DELETE FROM servers WHERE id = ?",
            "DELETE FROM consoles WHERE server = ?",
            "DELETE FROM lines WHERE server = ?",
        ] {
            sqlx::query(statement).bind(&id).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The next sequence number, the log checkpoint and the lines kept, oldest first.
    pub async fn console(&self, id: Uuid) -> anyhow::Result<(u64, String, Vec<ConsoleLine>)> {
        let id = id.to_string();
        let row = sqlx::query("SELECT next_seq, checkpoint FROM consoles WHERE server = ?")
            .bind(&id)
            .fetch_optional(&self.pool)
            .await?;
        let (next, checkpoint) = match row {
            Some(row) => (row.try_get::<i64, _>(0)?, row.try_get::<String, _>(1)?),
            None => (1, String::new()),
        };
        let lines = sqlx::query("SELECT line FROM lines WHERE server = ? ORDER BY seq")
            .bind(&id)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|row| Ok(ConsoleLine::decode(row.try_get::<&[u8], _>(0)?)?))
            .collect::<anyhow::Result<_>>()?;
        Ok((u64::try_from(next)?, checkpoint, lines))
    }

    /// Stores new lines and how far the log has been read in one step, so that after a
    /// restart no line is lost or numbered twice.
    pub async fn append(
        &self,
        id: Uuid,
        lines: &[ConsoleLine],
        next_seq: u64,
        oldest_kept: u64,
        checkpoint: &str,
    ) -> anyhow::Result<()> {
        let id = id.to_string();
        let mut tx = self.pool.begin().await?;
        for line in lines {
            sqlx::query("INSERT OR REPLACE INTO lines (server, seq, line) VALUES (?, ?, ?)")
                .bind(&id)
                .bind(i64::try_from(line.seq)?)
                .bind(line.encode_to_vec())
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("DELETE FROM lines WHERE server = ? AND seq < ?")
            .bind(&id)
            .bind(i64::try_from(oldest_kept)?)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO consoles (server, next_seq, checkpoint) VALUES (?, ?, ?)
             ON CONFLICT (server) DO UPDATE
             SET next_seq = excluded.next_seq, checkpoint = excluded.checkpoint",
        )
        .bind(&id)
        .bind(i64::try_from(next_seq)?)
        .bind(checkpoint)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// `ended_at_ms` is None while the job runs.
    pub async fn save_job(
        &self,
        status: &FileJobStatus,
        ended_at_ms: Option<i64>,
    ) -> anyhow::Result<()> {
        sqlx::query("INSERT OR REPLACE INTO file_jobs (id, status, ended_at_ms) VALUES (?, ?, ?)")
            .bind(&status.job_id)
            .bind(status.encode_to_vec())
            .bind(ended_at_ms)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Removes the jobs that ended at or before `since`.
    pub async fn forget_jobs(&self, since: i64) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM file_jobs WHERE ended_at_ms <= ?")
            .bind(since)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The jobs that have not ended, and those that ended after `since`, in the order in which
    /// they were last saved. Older ones go.
    pub async fn jobs(&self, since: i64) -> anyhow::Result<Vec<(FileJobStatus, Option<i64>)>> {
        self.forget_jobs(since).await?;
        sqlx::query("SELECT status, ended_at_ms FROM file_jobs ORDER BY rowid")
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|row| {
                let status = FileJobStatus::decode(row.try_get::<&[u8], _>(0)?)?;
                Ok((status, row.try_get(1)?))
            })
            .collect()
    }

    pub async fn result(&self, command_id: &str) -> anyhow::Result<Option<CommandResult>> {
        sqlx::query("SELECT result FROM commands WHERE id = ?")
            .bind(command_id)
            .fetch_optional(&self.pool)
            .await?
            .map(|row| Ok(CommandResult::decode(row.try_get::<&[u8], _>(0)?)?))
            .transpose()
    }

    pub async fn remember(&self, result: &CommandResult) -> anyhow::Result<()> {
        let now = crate::console::now_ms();
        sqlx::query("DELETE FROM commands WHERE at_ms < ?")
            .bind(now - COMMANDS_KEPT_MS)
            .execute(&self.pool)
            .await?;
        sqlx::query("INSERT OR REPLACE INTO commands (id, result, at_ms) VALUES (?, ?, ?)")
            .bind(&result.command_id)
            .bind(result.encode_to_vec())
            .bind(now)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
