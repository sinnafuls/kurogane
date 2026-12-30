//! One connection to a MySQL or MariaDB host, and what the panel asks of it. Every statement
//! that changes something can be sent again.

use std::time::Duration;

use kurogane_core::databases::DatabaseTls;
use sha2::{Digest, Sha256};
use sqlx::{
    AssertSqlSafe, ConnectOptions, Connection,
    mysql::{MySqlConnectOptions, MySqlConnection, MySqlDatabaseError, MySqlSslMode},
};
use uuid::Uuid;

use super::{quote, random_text};

/// How long signing in may take.
const CONNECT: Duration = Duration::from_secs(5);
/// What a user of a database may have open.
const MAX_CONNECTIONS: u32 = 50;
/// `KILL` of a connection that has ended by itself.
const NO_SUCH_THREAD: u16 = 1094;
/// MySQL does not drop a user that a view, trigger, routine or event runs as.
const IS_DEFINER: u16 = 4006;

/// Why the host did not do what it was asked.
#[derive(Debug)]
pub enum Failure {
    Timeout,
    Sql(sqlx::Error),
    /// Its account may not do what the panel needs.
    Lacks(&'static str),
    /// Something else still works on the database.
    Busy,
}

impl From<sqlx::Error> for Failure {
    fn from(error: sqlx::Error) -> Self {
        Self::Sql(error)
    }
}

impl Failure {
    /// The number of the error that the host answered with.
    pub fn number(&self) -> Option<u16> {
        match self {
            Self::Sql(error) => error
                .as_database_error()
                .and_then(|error| error.try_downcast_ref::<MySqlDatabaseError>())
                .map(MySqlDatabaseError::number),
            _ => None,
        }
    }

    /// For the log and for admins. A host may repeat a statement in its error, and some
    /// statements hold a password, so such a message is left out.
    pub fn describe(&self) -> String {
        match self {
            Self::Timeout => "the host did not answer in time".to_owned(),
            Self::Lacks(what) => format!("the account may not {what}"),
            Self::Busy => "something else still works on the database".to_owned(),
            Self::Sql(error) => match self.number() {
                Some(number) => {
                    let message = error.as_database_error().map_or("", |e| e.message());
                    if number == 1064 || message.to_ascii_uppercase().contains("IDENTIFIED") {
                        format!("error {number}")
                    } else {
                        format!("error {number}: {message}")
                    }
                }
                None => error.to_string(),
            },
        }
    }
}

/// The name of the host's lock on a database. Every user of the host may take any lock, so it is
/// not one that somebody can work out from the database's ID.
fn lock_name(password: &str, id: Uuid) -> String {
    let mut hash = Sha256::new();
    hash.update(id.as_bytes());
    hash.update(password);
    let hash: [u8; 32] = hash.finalize().into();
    let half = hash
        .first_chunk()
        .map_or(0, |half| u128::from_be_bytes(*half));
    format!("kurogane:{half:032x}")
}

/// Runs `work`, and gives up after `limit`.
pub async fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, Failure>>,
) -> Result<T, Failure> {
    tokio::time::timeout(limit, work)
        .await
        .unwrap_or(Err(Failure::Timeout))
}

fn ssl_mode(tls: DatabaseTls) -> MySqlSslMode {
    match tls {
        DatabaseTls::Off => MySqlSslMode::Disabled,
        DatabaseTls::Required => MySqlSslMode::Required,
        DatabaseTls::Verified => MySqlSslMode::VerifyIdentity,
    }
}

/// Signs in as a database's own user, into that database, to read or write what is in it.
/// `exporting` reads times in UTC; an import is left as the host's clients are.
pub(crate) async fn open_as_user(
    login: &Login<'_>,
    database: &str,
    exporting: bool,
) -> Result<MySqlConnection, Failure> {
    let mut options = MySqlConnectOptions::new()
        .host(login.address)
        .port(login.port)
        .username(login.username)
        .password(login.password)
        .database(database)
        .ssl_mode(ssl_mode(login.tls))
        // Or `||` would mean something else than where the file was written.
        .pipes_as_concat(false)
        .no_engine_substitution(false)
        .disable_statement_logging();
    if !exporting {
        options = options.timezone(None);
    }
    within(CONNECT, async { Ok(options.connect().await?) }).await
}

/// How to sign in.
pub struct Login<'a> {
    pub address: &'a str,
    pub port: u16,
    pub tls: DatabaseTls,
    pub username: &'a str,
    pub password: &'a str,
}

pub struct Session {
    connection: MySqlConnection,
    pub version: String,
    mariadb: bool,
    /// The panel's own, which no user of a database knows.
    password: String,
}

impl Session {
    pub async fn open(login: &Login<'_>) -> Result<Self, Failure> {
        let options = MySqlConnectOptions::new()
            .host(login.address)
            .port(login.port)
            .username(login.username)
            .password(login.password)
            .ssl_mode(ssl_mode(login.tls))
            // Statements hold the passwords of users.
            .disable_statement_logging();
        within(CONNECT, async {
            let mut connection = options.connect().await?;
            let version: String = sqlx::query_scalar("SELECT CAST(VERSION() AS CHAR)")
                .fetch_one(&mut connection)
                .await?;
            let mariadb = version.contains("MariaDB");
            let mut session = Self {
                connection,
                version,
                mariadb,
                password: login.password.to_owned(),
            };
            // What quoting relies on, whatever the host's own mode is. On MariaDB a `GRANT`
            // would else make a user that is not there, without a password.
            session
                .run(if mariadb {
                    "SET SESSION sql_mode = 'NO_AUTO_CREATE_USER'".to_owned()
                } else {
                    "SET SESSION sql_mode = ''".to_owned()
                })
                .await?;
            if !mariadb {
                // Or sizes are a day old. An older MySQL has no such setting.
                let _ = session
                    .run("SET SESSION information_schema_stats_expiry = 0".to_owned())
                    .await;
            }
            Ok(session)
        })
        .await
    }

    pub async fn close(self) {
        // What was asked is done; a connection that does not say goodbye ends by itself.
        let _ = tokio::time::timeout(Duration::from_secs(1), self.connection.close()).await;
    }

    /// Only with statements of this module, whose names and values went through [`quote`].
    async fn run(&mut self, statement: String) -> Result<(), Failure> {
        sqlx::raw_sql(AssertSqlSafe(statement))
            .execute(&mut self.connection)
            .await?;
        Ok(())
    }

    /// Whether `_` and `%` are read as they are in the name of a granted database.
    async fn partial_revokes(&mut self) -> Result<bool, Failure> {
        if self.mariadb {
            return Ok(false);
        }
        let on: Result<i64, _> = sqlx::query_scalar("SELECT CAST(@@partial_revokes AS SIGNED)")
            .fetch_one(&mut self.connection)
            .await;
        match on {
            Ok(on) => Ok(on != 0),
            // MySQL before 8.0.16 does not know the setting.
            Err(error) => match Failure::from(error) {
                failure if failure.number() == Some(1193) => Ok(false),
                failure => Err(failure),
            },
        }
    }

    async fn grant(&mut self, database: &str, account: &str) -> Result<(), Failure> {
        let database = quote::granted(database, self.partial_revokes().await?);
        self.run(format!("GRANT ALL PRIVILEGES ON {database}.* TO {account}"))
            .await
    }

    /// Takes the host's lock on a database, which lasts as long as this connection does there,
    /// also when the panel has given up on it. Whoever holds it is ended first.
    async fn hold(&mut self, id: Uuid) -> Result<(), Failure> {
        let lock = lock_name(&self.password, id);
        for attempt in 0..2 {
            let got: Option<i64> = sqlx::query_scalar("SELECT CAST(GET_LOCK(?, 2) AS SIGNED)")
                .bind(&lock)
                .fetch_one(&mut self.connection)
                .await?;
            if got == Some(1) {
                return Ok(());
            }
            if attempt == 0 {
                let holder: Option<i64> =
                    sqlx::query_scalar("SELECT CAST(IS_USED_LOCK(?) AS SIGNED)")
                        .bind(&lock)
                        .fetch_one(&mut self.connection)
                        .await?;
                if let Some(holder) = holder {
                    self.kill(holder).await?;
                }
            }
        }
        Err(Failure::Busy)
    }

    async fn kill(&mut self, thread: i64) -> Result<(), Failure> {
        match self.run(format!("KILL {thread}")).await {
            Err(failure) if failure.number() != Some(NO_SUCH_THREAD) => Err(failure),
            _ => Ok(()),
        }
    }

    /// Ends the connections of a user and waits until they are gone.
    async fn disconnect(&mut self, user: &str) -> Result<(), Failure> {
        for _ in 0..50 {
            let open: Vec<i64> = sqlx::query_scalar(
                "SELECT CAST(id AS SIGNED) FROM information_schema.processlist WHERE user = ?",
            )
            .bind(user)
            .fetch_all(&mut self.connection)
            .await?;
            if open.is_empty() {
                return Ok(());
            }
            for thread in open {
                self.kill(thread).await?;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(Failure::Busy)
    }

    /// Makes a database and the one user of it.
    pub async fn create(
        &mut self,
        id: Uuid,
        database: &str,
        user: &str,
        from: &str,
        password: &str,
    ) -> Result<(), Failure> {
        self.hold(id).await?;
        let account = quote::account(user, from);
        self.run(format!(
            "CREATE DATABASE IF NOT EXISTS {} CHARACTER SET utf8mb4",
            quote::name(database)
        ))
        .await?;
        self.run(format!(
            "CREATE USER IF NOT EXISTS {account} IDENTIFIED BY {} \
             WITH MAX_USER_CONNECTIONS {MAX_CONNECTIONS}",
            quote::string(password)
        ))
        .await?;
        self.grant(database, &account).await
    }

    /// Removes the user, its connections and then the database.
    pub async fn remove(
        &mut self,
        id: Uuid,
        database: &str,
        user: &str,
        from: &str,
    ) -> Result<(), Failure> {
        self.hold(id).await?;
        let account = quote::account(user, from);
        let drop_user = format!("DROP USER IF EXISTS {account}");
        let drop_database = format!("DROP DATABASE IF EXISTS {}", quote::name(database));
        // No new connections from here on, also if the user cannot go yet.
        self.run(format!("ALTER USER IF EXISTS {account} ACCOUNT LOCK"))
            .await?;
        self.disconnect(user).await?;
        match self.run(drop_user.clone()).await {
            // What it made is all in its own database, which therefore goes first.
            Err(failure) if failure.number() == Some(IS_DEFINER) => {
                self.run(drop_database).await?;
                self.run(drop_user).await
            }
            Err(failure) => Err(failure),
            Ok(()) => {
                // One that signed in while the account was being locked.
                self.disconnect(user).await?;
                self.run(drop_database).await
            }
        }
    }

    pub async fn set_password(
        &mut self,
        user: &str,
        from: &str,
        password: &str,
    ) -> Result<(), Failure> {
        let account = quote::account(user, from);
        self.run(format!(
            "ALTER USER {account} IDENTIFIED BY {}",
            quote::string(password)
        ))
        .await
    }

    /// The bytes of each of these databases that has tables.
    pub async fn sizes(&mut self, databases: &[&str]) -> Result<Vec<(String, i64)>, Failure> {
        let marks = vec!["?"; databases.len()].join(", ");
        let statement = format!(
            "SELECT CAST(table_schema AS CHAR), \
                    CAST(COALESCE(SUM(data_length + index_length), 0) AS SIGNED) \
             FROM information_schema.tables WHERE table_schema IN ({marks}) GROUP BY table_schema"
        );
        let mut query = sqlx::query_as(AssertSqlSafe(statement));
        for database in databases {
            query = query.bind(*database);
        }
        Ok(query.fetch_all(&mut self.connection).await?)
    }

    /// Whether the account can do all that the panel will ask of it. It makes a user with
    /// rights on a database that is not there, and drops it again.
    pub async fn check(&mut self) -> Result<(), Failure> {
        let current: String = sqlx::query_scalar("SELECT CAST(CURRENT_USER() AS CHAR)")
            .fetch_one(&mut self.connection)
            .await?;
        let (user, from) = current.rsplit_once('@').unwrap_or((&current, ""));
        let held: Vec<String> = sqlx::query_scalar(
            "SELECT CAST(privilege_type AS CHAR) FROM information_schema.user_privileges \
             WHERE grantee = ?",
        )
        .bind(format!("'{user}'@'{from}'"))
        .fetch_all(&mut self.connection)
        .await?;
        let holds = |names: &[&str]| held.iter().any(|held| names.contains(&held.as_str()));
        if !holds(&["PROCESS"]) || !holds(&["SUPER", "CONNECTION ADMIN", "CONNECTION_ADMIN"]) {
            return Err(Failure::Lacks(
                "see and end the connections of others (PROCESS and CONNECTION ADMIN)",
            ));
        }

        let suffix = random_text(b"abcdefghijklmnopqrstuvwxyz", 12)?;
        let database = format!("kg_probe_{suffix}");
        let account = quote::account(&database, "localhost");
        let password = random_text(super::PASSWORD_CHARS, 32)?;
        self.run(format!(
            "CREATE USER {account} IDENTIFIED BY {} WITH MAX_USER_CONNECTIONS {MAX_CONNECTIONS}",
            quote::string(&password)
        ))
        .await?;
        let granted = self.grant(&database, &account).await;
        self.run(format!("DROP USER IF EXISTS {account}")).await?;
        granted
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::lock_name;

    #[test]
    fn a_lock_has_a_name_that_takes_the_password_to_know() {
        let id = Uuid::now_v7();
        let name = lock_name("secret", id);
        assert_eq!(name, lock_name("secret", id));
        assert_ne!(name, lock_name("other", id));
        assert_ne!(name, lock_name("secret", Uuid::now_v7()));
        assert!(!name.contains(&id.simple().to_string()));
        // MySQL takes no longer one.
        assert!(name.len() <= 64, "{name}");
    }
}
