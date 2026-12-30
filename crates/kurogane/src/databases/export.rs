//! Writes a database out as SQL, from one consistent snapshot, a row at a time.

use futures_util::{StreamExt, TryStreamExt};
use sqlx::{AssertSqlSafe, Row, mysql::MySqlConnection, mysql::MySqlRow};
use tokio::sync::mpsc;

use super::{Failure, quote};

/// How long an INSERT is let grow before the next is begun.
const INSERT_BYTES: usize = 1024 * 1024;
const CHUNK_BYTES: usize = 64 * 1024;
/// How much of a value is written at once: a row can be as large as the host lets a packet be.
const PART_BYTES: usize = 32 * 1024;
/// Without `STRICT` or `NO_ZERO_DATE`, so that what is stored can be stored again.
const HEADER: &str = "SET NAMES utf8mb4;\n\
    SET TIME_ZONE='+00:00';\n\
    SET FOREIGN_KEY_CHECKS=0;\n";
const MODE: &str = "SET SQL_MODE='NO_AUTO_VALUE_ON_ZERO';\n";
/// The last line, so that a file that broke off is seen to be one.
pub const FOOTER: &str = "-- Complete\n";

pub enum Error {
    Host(Failure),
    /// Its owner may not see how it is made, so it cannot be written out.
    Hidden(String),
    /// Whoever was downloading is gone.
    Gone,
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Host(error.into())
    }
}

/// Collects what is written and sends it on in pieces, waiting while the reader is slow.
pub struct Out {
    pending: String,
    sent: usize,
    to: mpsc::Sender<String>,
}

impl Out {
    pub fn new(to: mpsc::Sender<String>) -> Self {
        Self {
            pending: String::new(),
            sent: 0,
            to,
        }
    }

    async fn write(&mut self, text: &str) -> Result<(), Error> {
        self.pending.push_str(text);
        if self.pending.len() >= CHUNK_BYTES {
            self.flush().await?;
        }
        Ok(())
    }

    /// How much was written so far.
    fn written(&self) -> usize {
        self.sent + self.pending.len()
    }

    async fn flush(&mut self) -> Result<(), Error> {
        let piece = std::mem::take(&mut self.pending);
        self.sent += piece.len();
        self.to.send(piece).await.map_err(|_| Error::Gone)
    }
}

async fn run(connection: &mut MySqlConnection, statement: &str) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(AssertSqlSafe(statement.to_owned()))
        .execute(connection)
        .await?;
    Ok(())
}

async fn rows(
    connection: &mut MySqlConnection,
    query: String,
) -> Result<Vec<MySqlRow>, sqlx::Error> {
    sqlx::raw_sql(AssertSqlSafe(query))
        .fetch_all(connection)
        .await
}

fn bytes(row: &MySqlRow, column: usize) -> Result<Option<&[u8]>, sqlx::Error> {
    row.try_get_unchecked(column)
}

fn word(row: &MySqlRow, column: usize) -> Result<String, sqlx::Error> {
    Ok(String::from_utf8_lossy(bytes(row, column)?.unwrap_or_default()).into_owned())
}

/// Begins the snapshot that everything is read from.
pub async fn begin(connection: &mut MySqlConnection) -> Result<(), sqlx::Error> {
    // Names come in backticks and strings are written with backslashes.
    run(connection, "SET SESSION sql_mode = ''").await?;
    run(
        connection,
        "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ",
    )
    .await?;
    run(connection, "START TRANSACTION WITH CONSISTENT SNAPSHOT").await
}

/// What a `SHOW CREATE` says, without the user it was made by, who may not be there where it
/// is imported.
async fn creation(
    connection: &mut MySqlConnection,
    kind: &str,
    name: &str,
    column: usize,
) -> Result<String, Error> {
    let query = format!("SHOW CREATE {kind} {}", quote::name(name));
    let found = rows(connection, query).await?;
    let text = match found.first() {
        Some(row) => bytes(row, column)?,
        None => None,
    };
    let text = text
        .and_then(|text| std::str::from_utf8(text).ok())
        .ok_or_else(|| Error::Hidden(format!("{} {name}", kind.to_ascii_lowercase())))?;
    Ok(without_user(kind, text))
}

/// Tables and sequences name no user: what looks like one there is a comment or a default.
fn without_user(kind: &str, statement: &str) -> String {
    match kind {
        "TABLE" | "SEQUENCE" => statement.to_owned(),
        _ => without_definer(statement),
    }
}

/// Removes the first `DEFINER=user@host`, which is in what comes before the body.
fn without_definer(statement: &str) -> String {
    const DEFINER: &str = "DEFINER=";
    let Some(start) = statement.find(DEFINER) else {
        return statement.to_owned();
    };
    let mut quoted = false;
    let rest = &statement[start + DEFINER.len()..];
    let end = rest
        .find(|c: char| {
            quoted ^= c == '`';
            c == ' ' && !quoted
        })
        .map_or(rest.len(), |end| end + 1);
    format!("{}{}", &statement[..start], &rest[end..])
}

/// Something after which `;` does not end a statement, and that the body does not hold.
fn delimiter(body: &str) -> String {
    let mut delimiter = ";;".to_owned();
    while body.contains(&delimiter) {
        delimiter.push('$');
    }
    delimiter
}

#[derive(Clone, Copy)]
enum Written {
    AsItIs,
    /// Read as a double, or only six of its digits arrive.
    Float,
    Quoted,
    Hex,
}

fn written(data_type: &str) -> Written {
    match data_type.to_ascii_lowercase().as_str() {
        "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "decimal" | "double" | "year" => {
            Written::AsItIs
        }
        "float" => Written::Float,
        "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" | "bit"
        | "geometry" | "point" | "linestring" | "polygon" | "multipoint" | "multilinestring"
        | "multipolygon" | "geometrycollection" | "geomcollection" | "vector" => Written::Hex,
        _ => Written::Quoted,
    }
}

async fn value(out: &mut Out, how: Written, value: Option<&[u8]>) -> Result<(), Error> {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let Some(value) = value else {
        return out.write("NULL").await;
    };
    match how {
        Written::Hex => {
            out.write("X'").await?;
            for part in value.chunks(PART_BYTES) {
                let mut digits = String::with_capacity(part.len() * 2);
                for byte in part {
                    digits.push(char::from(DIGITS[usize::from(byte >> 4)]));
                    digits.push(char::from(DIGITS[usize::from(byte & 15)]));
                }
                out.write(&digits).await?;
            }
            out.write("'").await
        }
        Written::AsItIs | Written::Float | Written::Quoted => {
            let text = std::str::from_utf8(value)
                .map_err(|_| Error::Hidden("a value that is not text".to_owned()))?;
            if !matches!(how, Written::Quoted) {
                return out.write(text).await;
            }
            out.write("'").await?;
            let mut rest = text;
            while !rest.is_empty() {
                let mut end = rest.len().min(PART_BYTES);
                while !rest.is_char_boundary(end) {
                    end -= 1;
                }
                let (part, after) = rest.split_at(end);
                // Each character is escaped by itself, so the parts join up.
                let quoted = quote::string(part);
                out.write(&quoted[1..quoted.len() - 1]).await?;
                rest = after;
            }
            out.write("'").await
        }
    }
}

async fn table_rows(
    connection: &mut MySqlConnection,
    out: &mut Out,
    table: &str,
) -> Result<(), Error> {
    let query = format!(
        "SELECT column_name, data_type, extra FROM information_schema.columns \
         WHERE table_schema = DATABASE() AND table_name = {} ORDER BY ordinal_position",
        quote::string(table)
    );
    let mut names = Vec::new();
    let mut selected = Vec::new();
    let mut kinds = Vec::new();
    for row in rows(connection, query).await? {
        // Generated columns make their values themselves. `DEFAULT_GENERATED` is not one.
        let extra = word(&row, 2)?.to_ascii_uppercase();
        if extra.contains("VIRTUAL GENERATED") || extra.contains("STORED GENERATED") {
            continue;
        }
        let name = quote::name(&word(&row, 0)?);
        let how = written(&word(&row, 1)?);
        selected.push(match how {
            Written::Float => format!("{name}*1E0"),
            _ => name.clone(),
        });
        names.push(name);
        kinds.push(how);
    }
    let list = names.join(", ");
    let table = quote::name(table);
    let insert = format!("INSERT INTO {table} ({list}) VALUES\n");
    let query = format!("SELECT {} FROM {table}", selected.join(", "));
    let mut found = sqlx::raw_sql(AssertSqlSafe(query))
        .fetch(connection)
        .map_err(Error::from);
    // Where the statement that is being written began.
    let mut begun = None;
    while let Some(row) = found.next().await {
        let row = row?;
        if begun.is_some() {
            out.write(",\n(").await?;
        } else {
            begun = Some(out.written());
            out.write(&insert).await?;
            out.write("(").await?;
        }
        for (column, how) in kinds.iter().enumerate() {
            if column > 0 {
                out.write(",").await?;
            }
            value(out, *how, bytes(&row, column)?).await?;
        }
        out.write(")").await?;
        if begun.is_some_and(|begun| out.written() - begun >= INSERT_BYTES) {
            out.write(";\n").await?;
            begun = None;
        }
    }
    if begun.is_some() {
        out.write(";\n").await?;
    }
    Ok(())
}

/// A trigger, routine or event, whose body holds `;`, under the mode it was written in.
async fn program(out: &mut Out, mode: &str, drop: &str, body: &str) -> Result<(), Error> {
    let delimiter = delimiter(body);
    let text = format!(
        "{drop};\nSET SQL_MODE={};\nDELIMITER {delimiter}\n{body}\n{delimiter}\nDELIMITER ;\n\
         {MODE}",
        quote::string(mode)
    );
    out.write(&text).await
}

/// The names that a query finds, with what else it says of each.
async fn listed(
    connection: &mut MySqlConnection,
    query: &str,
) -> Result<Vec<(String, String)>, Error> {
    let mut all = Vec::new();
    for row in rows(connection, query.to_owned()).await? {
        all.push((word(&row, 0)?, word(&row, 1)?));
    }
    Ok(all)
}

async fn stored_mode(
    connection: &mut MySqlConnection,
    kind: &str,
    name: &str,
) -> Result<(String, String), Error> {
    let query = format!("SHOW CREATE {kind} {}", quote::name(name));
    let found = rows(connection, query).await?;
    let row = found
        .first()
        .ok_or_else(|| Error::Hidden(format!("{kind} {name}")))?;
    let time_zone = if kind == "EVENT" {
        word(row, 2)?
    } else {
        String::new()
    };
    Ok((word(row, 1)?, time_zone))
}

/// Writes the database that the connection is in, which [`begin`] was called on.
pub async fn write(connection: &mut MySqlConnection, mut out: Out) -> Result<(), Error> {
    out.write(HEADER).await?;
    out.write(MODE).await?;
    let tables = listed(connection, "SHOW FULL TABLES").await?;
    let of = |kind: &'static str| {
        tables
            .iter()
            .filter(move |(_, found)| found == kind)
            .map(|(name, _)| name.as_str())
    };
    // MariaDB's sequences, which tables may take their defaults from.
    for name in of("SEQUENCE") {
        let create = creation(connection, "SEQUENCE", name, 1).await?;
        let quoted = quote::name(name);
        out.write(&format!("DROP SEQUENCE IF EXISTS {quoted};\n{create};\n"))
            .await?;
        let query = format!("SELECT next_not_cached_value FROM {quoted}");
        if let Some(row) = rows(connection, query).await?.first() {
            let next = word(row, 0)?;
            out.write(&format!("SELECT SETVAL({quoted}, {next}, 0);\n"))
                .await?;
        }
    }
    let base = tables
        .iter()
        .filter(|(_, kind)| kind != "VIEW" && kind != "SEQUENCE");
    for (name, _) in base {
        let create = creation(connection, "TABLE", name, 1).await?;
        let drop = format!("DROP TABLE IF EXISTS {};\n", quote::name(name));
        out.write(&format!("{drop}{create};\n")).await?;
        table_rows(connection, &mut out, name).await?;
    }

    // Views that only have their names and columns, so that the real ones can be made in any
    // order, after the functions that they may call.
    let views: Vec<&str> = of("VIEW").collect();
    for name in &views {
        let query = format!(
            "SELECT column_name, '' FROM information_schema.columns \
             WHERE table_schema = DATABASE() AND table_name = {} ORDER BY ordinal_position",
            quote::string(name)
        );
        let columns: Vec<String> = listed(connection, &query)
            .await?
            .iter()
            .map(|(column, _)| format!("1 AS {}", quote::name(column)))
            .collect();
        if columns.is_empty() {
            return Err(Error::Hidden(format!("view {name}")));
        }
        let quoted = quote::name(name);
        let columns = columns.join(", ");
        out.write(&format!(
            "DROP VIEW IF EXISTS {quoted};\nCREATE VIEW {quoted} AS SELECT {columns};\n"
        ))
        .await?;
    }

    let routines = listed(
        connection,
        "SELECT routine_name, routine_type FROM information_schema.routines \
         WHERE routine_schema = DATABASE() ORDER BY routine_type, routine_name",
    )
    .await?;
    for (name, kind) in &routines {
        let kind = if kind == "FUNCTION" {
            "FUNCTION"
        } else if kind == "PROCEDURE" {
            "PROCEDURE"
        } else {
            return Err(Error::Hidden(format!("{kind} {name}")));
        };
        let body = creation(connection, kind, name, 2).await?;
        let (mode, _) = stored_mode(connection, kind, name).await?;
        let drop = format!("DROP {kind} IF EXISTS {}", quote::name(name));
        program(&mut out, &mode, &drop, &body).await?;
    }

    for name in &views {
        let create = creation(connection, "VIEW", name, 1).await?;
        let create = create.replacen("CREATE ", "CREATE OR REPLACE ", 1);
        out.write(&format!("{create};\n")).await?;
    }

    // After the rows, which they must not fire on.
    let triggers = listed(
        connection,
        "SELECT trigger_name, '' FROM information_schema.triggers \
         WHERE trigger_schema = DATABASE() \
         ORDER BY event_object_table, action_timing, event_manipulation, action_order",
    )
    .await?;
    for (name, _) in &triggers {
        let body = creation(connection, "TRIGGER", name, 2).await?;
        let (mode, _) = stored_mode(connection, "TRIGGER", name).await?;
        let drop = format!("DROP TRIGGER IF EXISTS {}", quote::name(name));
        program(&mut out, &mode, &drop, &body).await?;
    }

    let events = listed(
        connection,
        "SELECT event_name, '' FROM information_schema.events \
         WHERE event_schema = DATABASE() ORDER BY event_name",
    )
    .await?;
    for (name, _) in &events {
        let body = creation(connection, "EVENT", name, 3).await?;
        let (mode, time_zone) = stored_mode(connection, "EVENT", name).await?;
        // Its times are written in the zone it was made in.
        out.write(&format!("SET TIME_ZONE={};\n", quote::string(&time_zone)))
            .await?;
        let drop = format!("DROP EVENT IF EXISTS {}", quote::name(name));
        program(&mut out, &mode, &drop, &body).await?;
    }
    out.write(FOOTER).await?;
    out.flush().await
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc;

    use super::{
        CHUNK_BYTES, Out, PART_BYTES, Written, delimiter, quote, value, without_definer,
        without_user,
    };

    #[tokio::test]
    async fn a_large_value_is_sent_in_small_pieces() {
        let text = "é'\\x".repeat(PART_BYTES);
        let (to, mut pieces) = mpsc::channel(1);
        let given = text.clone();
        let writing = tokio::spawn(async move {
            let mut out = Out::new(to);
            for how in [Written::Quoted, Written::Hex] {
                assert!(value(&mut out, how, Some(given.as_bytes())).await.is_ok());
            }
            assert!(out.flush().await.is_ok());
        });
        let mut all = String::new();
        while let Some(piece) = pieces.recv().await {
            assert!(piece.len() <= 3 * CHUNK_BYTES, "{}", piece.len());
            all.push_str(&piece);
        }
        writing.await.expect("written");
        let hex: String = text.bytes().map(|byte| format!("{byte:02X}")).collect();
        assert!(all == format!("{}X'{hex}'", quote::string(&text)));
    }

    #[test]
    fn a_table_keeps_what_only_looks_like_a_definer() {
        let table = "CREATE TABLE `t` (`a` text COMMENT 'DEFINER=x') ENGINE=InnoDB";
        assert_eq!(without_user("TABLE", table), table);
        assert_eq!(
            without_user("VIEW", "CREATE DEFINER=`u`@`h` VIEW v"),
            "CREATE VIEW v"
        );
    }

    #[test]
    fn the_definer_is_taken_out_whatever_its_name() {
        assert_eq!(
            without_definer("CREATE DEFINER=`a b`@`%` PROCEDURE `p`() SELECT 'DEFINER=x'"),
            "CREATE PROCEDURE `p`() SELECT 'DEFINER=x'"
        );
        assert_eq!(
            without_definer(
                "CREATE ALGORITHM=UNDEFINED DEFINER=`u`@`h` SQL SECURITY DEFINER VIEW v"
            ),
            "CREATE ALGORITHM=UNDEFINED SQL SECURITY DEFINER VIEW v"
        );
        assert_eq!(delimiter("a ;; b ;;$ c"), ";;$$");
    }
}
