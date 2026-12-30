//! Takes an SQL file apart into statements, as MySQL's own client does, while it arrives.
//!
//! What it refuses is for the sake of a clear answer. What keeps a file to its own database is
//! that it runs as that database's user, which may do nothing elsewhere.

/// How long one statement may be.
pub const MAX_STATEMENT: usize = 64 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    TooLong,
    NotText,
    /// What it does is not done by an import.
    Statement(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum In {
    Code,
    Quote(u8),
    LineComment,
    BlockComment,
}

/// The first words of what is between two `;`.
#[derive(Default)]
struct Head(Vec<Vec<u8>>);

impl Head {
    fn push(&mut self, word: &[u8]) -> Option<&'static str> {
        if self.0.len() >= 4 {
            return None;
        }
        self.0.push(word.to_ascii_uppercase());
        let mut words = self.0.iter().map(Vec::as_slice);
        let first = words.next()?;
        match first {
            b"USE" => Some("USE"),
            b"CREATE" | b"DROP" | b"ALTER" => words
                .find(|word| !matches!(*word, b"OR" | b"REPLACE"))
                .filter(|word| matches!(*word, b"DATABASE" | b"SCHEMA"))
                .map(|_| "CREATE DATABASE, DROP DATABASE and ALTER DATABASE"),
            b"LOAD" => words
                .any(|word| word == b"LOCAL")
                .then_some("LOAD DATA LOCAL"),
            _ => None,
        }
    }
}

pub struct Splitter {
    /// What has arrived of the statement that is being read, and what came after it.
    buffer: Vec<u8>,
    /// How far of `buffer` was looked at.
    at: usize,
    inside: In,
    /// Inside `/*! */`, whose content the server runs.
    executable: bool,
    delimiter: Vec<u8>,
    has_code: bool,
    word: Option<usize>,
    /// With and without what is in `/*! */`: the server may run it or pass over it.
    heads: [Head; 2],
}

impl Default for Splitter {
    fn default() -> Self {
        Self {
            buffer: Vec::new(),
            at: 0,
            inside: In::Code,
            executable: false,
            delimiter: b";".to_vec(),
            has_code: false,
            word: None,
            heads: Default::default(),
        }
    }
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

impl Splitter {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    fn end_word(&mut self) -> Result<(), Refused> {
        let Some(from) = self.word.take() else {
            return Ok(());
        };
        let word = &self.buffer[from..self.at];
        let outside = usize::from(!self.executable);
        for head in self.heads.iter_mut().take(1 + outside) {
            if let Some(what) = head.push(word) {
                return Err(Refused::Statement(what));
            }
        }
        Ok(())
    }

    fn cut(&mut self, end: usize, skip: usize) -> Vec<u8> {
        let rest = self.buffer.split_off(end + skip);
        let mut done = std::mem::replace(&mut self.buffer, rest);
        done.truncate(end);
        self.at = 0;
        self.has_code = false;
        self.executable = false;
        self.inside = In::Code;
        self.heads = Default::default();
        done
    }

    /// A `DELIMITER` line, which the client reads and the server never sees. False when more
    /// has to arrive to tell.
    fn delimiter_line(&mut self, end: bool) -> Option<bool> {
        const COMMAND: &[u8] = b"delimiter";
        let rest = &self.buffer[self.at..];
        let line_start = self.buffer[..self.at]
            .iter()
            .rev()
            .take_while(|byte| **byte != b'\n')
            .all(u8::is_ascii_whitespace);
        let seen = rest.len().min(COMMAND.len());
        if !line_start || !rest[..seen].eq_ignore_ascii_case(&COMMAND[..seen]) {
            return Some(false);
        }
        let line = match rest.iter().position(|byte| *byte == b'\n') {
            Some(line) => line + 1,
            None if end => rest.len(),
            None => return None,
        };
        if rest
            .get(COMMAND.len())
            .is_none_or(|byte| !byte.is_ascii_whitespace())
        {
            return Some(false);
        }
        let new = rest[COMMAND.len()..line]
            .split(u8::is_ascii_whitespace)
            .find(|part| !part.is_empty())?
            .to_vec();
        self.delimiter = new;
        let at = self.at;
        self.cut(at, line);
        Some(true)
    }

    /// The next statement, or None until more has arrived. `end` says that nothing more will.
    pub fn next(&mut self, end: bool) -> Result<Option<String>, Refused> {
        loop {
            if self.at > MAX_STATEMENT {
                return Err(Refused::TooLong);
            }
            let Some(&byte) = self.buffer.get(self.at) else {
                if !end {
                    return Ok(None);
                }
                self.end_word()?;
                if !self.has_code {
                    return Ok(None);
                }
                let at = self.at;
                return text(self.cut(at, 0)).map(Some);
            };
            // Enough to tell what two or three characters are.
            let wanted = self.delimiter.len().max(4);
            if !end && self.buffer.len() - self.at < wanted {
                return Ok(None);
            }
            let rest = &self.buffer[self.at..];
            let next = rest.get(1).copied();
            let mut step = 1;
            match self.inside {
                In::Quote(quote) => {
                    if byte == b'\\' && quote != b'`' {
                        step = 2.min(rest.len());
                    } else if byte == quote {
                        // Doubled, it is one of its own, and opens again at once.
                        self.inside = In::Code;
                    }
                }
                In::LineComment => {
                    if byte == b'\n' {
                        self.inside = In::Code;
                    }
                }
                In::BlockComment => {
                    if byte == b'*' && next == Some(b'/') {
                        self.inside = In::Code;
                        step = 2;
                    }
                }
                In::Code => {
                    if rest.starts_with(&self.delimiter) {
                        self.end_word()?;
                        let (at, skip) = (self.at, self.delimiter.len());
                        let has_code = self.has_code;
                        let statement = self.cut(at, skip);
                        if has_code {
                            return text(statement).map(Some);
                        }
                        continue;
                    }
                    if !self.has_code && matches!(byte, b'd' | b'D') {
                        match self.delimiter_line(end) {
                            None => return Ok(None),
                            Some(true) => continue,
                            Some(false) => {}
                        }
                    }
                    if is_word(byte) {
                        self.word.get_or_insert(self.at);
                        self.has_code = true;
                        self.at += 1;
                        continue;
                    }
                    self.end_word()?;
                    let rest = &self.buffer[self.at..];
                    let spaced = |at: usize| {
                        rest.get(at).is_none_or(|byte| {
                            byte.is_ascii_whitespace() || byte.is_ascii_control()
                        })
                    };
                    match byte {
                        b'\'' | b'"' | b'`' => {
                            self.inside = In::Quote(byte);
                            self.has_code = true;
                        }
                        b'#' => self.inside = In::LineComment,
                        b'-' if next == Some(b'-') && spaced(2) => self.inside = In::LineComment,
                        b'/' if next == Some(b'*') => {
                            let marker = match rest.get(2..4) {
                                Some([b'!', _]) => Some(3),
                                Some([b'M', b'!']) => Some(4),
                                _ if rest.get(2) == Some(&b'!') => Some(3),
                                _ => None,
                            };
                            if let Some(marker) = marker {
                                // The version it is for.
                                let digits = rest[marker..]
                                    .iter()
                                    .take_while(|byte| byte.is_ascii_digit())
                                    .count();
                                if !end && marker + digits == rest.len() {
                                    return Ok(None);
                                }
                                step = marker + digits;
                                self.executable = true;
                                self.has_code = true;
                            } else {
                                step = 2;
                                self.inside = In::BlockComment;
                            }
                        }
                        b'*' if self.executable && next == Some(b'/') => {
                            self.executable = false;
                            step = 2;
                        }
                        b';' => self.heads = Default::default(),
                        _ => self.has_code |= !byte.is_ascii_whitespace(),
                    }
                }
            }
            self.at += step;
        }
    }
}

fn text(statement: Vec<u8>) -> Result<String, Refused> {
    String::from_utf8(statement).map_err(|_| Refused::NotText)
}

#[cfg(test)]
mod tests {
    use super::{Refused, Splitter};

    /// The statements of a file that arrives `by` bytes at a time.
    fn split(file: &str, by: usize) -> Result<Vec<String>, Refused> {
        let mut splitter = Splitter::default();
        let mut all = Vec::new();
        for chunk in file.as_bytes().chunks(by) {
            splitter.push(chunk);
            while let Some(statement) = splitter.next(false)? {
                all.push(statement.trim().to_owned());
            }
        }
        while let Some(statement) = splitter.next(true)? {
            all.push(statement.trim().to_owned());
        }
        Ok(all)
    }

    #[test]
    fn statements_end_where_the_client_ends_them() {
        let file = "-- a; comment\n# another; one\n/* and; this */\n\
            SELECT ';', \"\\\";\", 'it''s;', `a;``b`, 1--1;\n\
            /*!40101 SET NAMES utf8mb4 */;\n;\n\
            DELIMITER ;;\nCREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END ;;\n\
            delimiter $$\nSELECT ';;'$$\nDELIMITER ;\n\
            INSERT INTO t VALUES ('ü;\\\\');\nSELECT 2 -- the last, without a delimiter";
        let wanted = [
            "-- a; comment\n# another; one\n/* and; this */\n\
             SELECT ';', \"\\\";\", 'it''s;', `a;``b`, 1--1",
            "/*!40101 SET NAMES utf8mb4 */",
            "CREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END",
            "SELECT ';;'",
            "INSERT INTO t VALUES ('ü;\\\\')",
            "SELECT 2 -- the last, without a delimiter",
        ];
        for by in [1, 3, 7, 4096] {
            assert_eq!(split(file, by).expect("a file"), wanted, "by {by}");
        }
        assert!(
            split("-- only\n/* comments */\n", 5)
                .expect("a file")
                .is_empty()
        );
    }

    #[test]
    fn what_reaches_for_other_databases_or_local_files_is_refused() {
        for file in [
            "USE other;",
            "  use`other`;",
            "/*!40101 USE other */;",
            "/*!999999 a b c d */ USE other;",
            "/* */ Create\nDatabase x;",
            "CREATE OR REPLACE SCHEMA x;",
            "DROP DATABASE x;",
            "LOAD DATA LOCAL INFILE '/etc/passwd' INTO TABLE t;",
            "LOAD DATA LOW_PRIORITY LOCAL INFILE 'a' INTO TABLE t;",
            "DELIMITER $$\nSELECT 1; USE other$$",
        ] {
            let refused = split(file, 2);
            assert!(matches!(refused, Err(Refused::Statement(_))), "{file}");
        }
        for file in [
            "SELECT 'USE other';",
            "CREATE TABLE `database` (a int);",
            "INSERT INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = 2;",
            "LOAD DATA INFILE 'x' INTO TABLE t;",
        ] {
            assert!(split(file, 2).is_ok(), "{file}");
        }
    }
}
