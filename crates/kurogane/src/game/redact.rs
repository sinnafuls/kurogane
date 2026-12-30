//! Takes what should not be public out of a log before it is shared. When in doubt, hidden.

use std::{
    net::{Ipv4Addr, Ipv6Addr},
    ops::Range,
};

const HIDDEN: &str = "[hidden]";
const ADDRESS: &str = "[address]";

/// A value shorter than this is only hidden where it stands alone.
const PART_OF_TEXT: usize = 6;

/// A line longer than this is hidden whole: no log writes one, and it would take long to read.
const LONGEST_LINE: usize = 16 * 1024;

/// Words after which a token or password follows.
const KEYS: &[&str] = &[
    "accesstoken",
    "access_token",
    "access-token",
    "session id",
    "sessionid",
    "session_id",
    "token",
    "authorization",
    "bearer",
    "password",
    "passwd",
    "secret",
    "apikey",
    "api_key",
    "api-key",
];

type Found = Vec<(Range<usize>, &'static str)>;

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn alone(text: &str, at: &Range<usize>) -> bool {
    !text[..at.start].chars().next_back().is_some_and(word)
        && !text[at.end..].chars().next().is_some_and(word)
}

/// The runs of characters that `keep` takes.
fn runs(text: &str, keep: impl Fn(u8) -> bool) -> impl Iterator<Item = Range<usize>> {
    let bytes = text.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || {
        while at < bytes.len() && !keep(bytes[at]) {
            at += 1;
        }
        let start = at;
        while at < bytes.len() && keep(bytes[at]) {
            at += 1;
        }
        (start < at).then_some(start..at)
    })
}

/// Whether what stands around makes dotted numbers a version and not an address.
fn a_version(line: &str, at: &Range<usize>, address: Ipv4Addr) -> bool {
    let before = &line[..at.start];
    let after = &line[at.end..];
    let named = ["version ", "version: ", "version="].iter().any(|mark| {
        let start = before.len().checked_sub(mark.len());
        start.is_some_and(|start| before.as_bytes()[start..].eq_ignore_ascii_case(mark.as_bytes()))
    });
    // `mod@1.2.3.4`, but not `user@10.0.0.1` or `user@1.2.3.4:3306`.
    let of_a_mod = before.ends_with('@') && !address.is_private() && !after.starts_with([':', '/']);
    // `v1.2.3.4`, or a jar's name.
    let marked = before
        .strip_suffix(['v', 'V'])
        .is_some_and(|before| !before.ends_with(|c: char| c.is_alphanumeric()));
    named || of_a_mod || marked || after.starts_with(".jar") || after.starts_with("-SNAPSHOT")
}

fn ipv4(line: &str, found: &mut Found) {
    // A row of a mod list has versions only.
    if line.contains(".jar") && line.matches('|').count() >= 3 {
        return;
    }
    for run in runs(line, |b| b.is_ascii_digit() || b == b'.') {
        // A full stop may end the sentence.
        let text = line[run.clone()].trim_matches('.');
        let start =
            run.start + line[run.clone()].len() - line[run.clone()].trim_start_matches('.').len();
        let at = start..start + text.len();
        let Ok(address) = text.parse::<Ipv4Addr>() else {
            continue;
        };
        if !address.is_loopback() && !address.is_unspecified() && !a_version(line, &at, address) {
            found.push((at, ADDRESS));
        }
    }
}

fn ipv6(line: &str, found: &mut Found) {
    for mut run in runs(line, |b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.')) {
        // `IP:2001:…` and `2001:…: refused`.
        let text = &line[run.clone()];
        if text.starts_with(':') && !text.starts_with("::") {
            run.start += 1;
        }
        let mut end = run.end;
        while end > run.start && line[..end].ends_with('.') {
            end -= 1;
        }
        if line[run.start..end].ends_with(':') && !line[run.start..end].ends_with("::") {
            end -= 1;
        }
        let mut at = run.start..end;
        let text = &line[at.clone()];
        if text.matches(':').count() < 2 || !alone(line, &at) {
            continue;
        }
        let mut address = text.parse::<Ipv6Addr>();
        // Older versions of Java write the port straight after it.
        if address.is_err()
            && let Some((before, port)) = text.rsplit_once(':')
            && port.parse::<u16>().is_ok()
        {
            address = before.parse();
            at.end = at.start + before.len();
        }
        if let Ok(address) = address
            && !address.is_loopback()
            && !address.is_unspecified()
        {
            found.push((at, ADDRESS));
        }
    }
}

fn email(line: &str, found: &mut Found) {
    for (sign, _) in line.match_indices('@') {
        let local = line[..sign]
            .bytes()
            .rev()
            .take_while(|b| b.is_ascii_alphanumeric() || b"._%+-".contains(b))
            .count();
        let domain = line[sign + 1..]
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
            .count();
        let name = line[sign + 1..sign + 1 + domain].trim_end_matches(['.', '-']);
        let top = name.rsplit_once('.').map(|(_, top)| top);
        if local > 0
            && top.is_some_and(|t| t.len() >= 2 && t.bytes().all(|b| b.is_ascii_alphabetic()))
        {
            found.push((sign - local..sign + 1 + name.len(), "[email]"));
        }
    }
}

/// The user's name in `/home/…`, `/Users/…` and `C:\Users\…`.
fn home(line: &str, found: &mut Found) {
    let lower = line.to_ascii_lowercase();
    for mark in ["/home/", "/users/", "\\users\\", "\\\\users\\\\"] {
        for (at, _) in lower.match_indices(mark) {
            let start = at + mark.len();
            // Only names on Windows have spaces, and signs that end a name elsewhere.
            let windows = mark.starts_with('\\') || lower[..at].ends_with(':');
            let ends: &[char] = if windows {
                &['/', '\\', ':', '*', '?', '"', '<', '>', '|', '\r', '\n']
            } else {
                &['/', '\\', ' ', '"', '\'', ':', ')', ']', ',', '\r', '\n']
            };
            let length = line[start..].find(ends).unwrap_or(line.len() - start);
            // The home of every container is nobody's.
            if length > 0 && &line[start..start + length] != "container" {
                found.push((start..start + length, HIDDEN));
            }
        }
    }
}

/// The user and password in `scheme://user:password@host`, and what lets anyone write to a
/// Discord channel.
fn addresses_with_secrets(line: &str, found: &mut Found) {
    for (at, mark) in line.match_indices("://") {
        let start = at + mark.len();
        let ends = |c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '<' | '>');
        let length = line[start..].find(ends).unwrap_or(line.len() - start);
        if let Some(sign) = line[start..start + length].rfind('@').filter(|at| *at > 0) {
            found.push((start..start + sign, HIDDEN));
        }
    }
    const WEBHOOK: &str = "/api/webhooks/";
    let mut done = 0;
    for (at, _) in line.to_ascii_lowercase().match_indices(WEBHOOK) {
        let start = at + WEBHOOK.len();
        let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-');
        let length = line[start..]
            .find(|c| !part(c))
            .unwrap_or(line.len() - start);
        if at >= done && length > 0 {
            done = start + length;
            found.push((start..done, HIDDEN));
        }
    }
}

fn tokens(line: &str, found: &mut Found) {
    let part =
        |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b'/' | b'=');
    for run in runs(line, part) {
        let text = &line[run.clone()];
        // A signed token, and Discord's of three dotted parts.
        let dots: Vec<&str> = text.split('.').collect();
        let jwt = text.starts_with("eyJ") && dots.len() >= 2 && text.len() >= 20;
        let discord =
            matches!(dots[..], [a, b, c] if a.len() >= 23 && b.len() == 6 && c.len() >= 27);
        if jwt || discord {
            found.push((run, HIDDEN));
        }
    }
    let lower = line.to_ascii_lowercase();
    for key in KEYS {
        let mut done = 0;
        for (at, _) in lower.match_indices(key) {
            // Within a value that is hidden already.
            if at < done {
                continue;
            }
            let mut start = at + key.len();
            let rest = &line[start..];
            // Something has to part the word from its value.
            let gap = rest.len()
                - rest
                    .trim_start_matches([' ', ':', '=', '"', '\'', '(', ')'])
                    .len();
            if gap == 0 {
                continue;
            }
            let mut assigned = rest[..gap].contains([':', '=']);
            start += gap;
            for skip in ["is ", "token:", "bearer "] {
                if lower[start..].starts_with(skip) {
                    start += skip.len();
                    assigned |= skip.ends_with(':');
                }
            }
            let length = line[start..]
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | ']' | '&')
                })
                .unwrap_or(line.len() - start);
            let value = &line[start..start + length];
            // A word of a sentence is not a token, but whatever is assigned is.
            let a_word = length < 6 || value.chars().all(|c| c.is_ascii_lowercase());
            if length > 0 && (assigned || !a_word) {
                done = start + length;
                found.push((start..start + length, HIDDEN));
            }
        }
    }
}

/// The text without what it should not show, and how many things were hidden. Blocks.
pub fn redact(text: &str, secrets: &[String]) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut hidden = 0;
    for line in text.split_inclusive('\n') {
        if line.len() > LONGEST_LINE {
            out.push_str(HIDDEN);
            out.push_str(if line.ends_with('\n') { "\n" } else { "" });
            hidden += 1;
            continue;
        }
        let mut found = Found::new();
        for secret in secrets.iter().filter(|s| !s.trim().is_empty()) {
            for (at, _) in line.match_indices(secret.as_str()) {
                let at = at..at + secret.len();
                if secret.chars().count() >= PART_OF_TEXT || alone(line, &at) {
                    found.push((at, HIDDEN));
                }
            }
        }
        ipv6(line, &mut found);
        ipv4(line, &mut found);
        email(line, &mut found);
        home(line, &mut found);
        addresses_with_secrets(line, &mut found);
        tokens(line, &mut found);
        // What overlaps is hidden together.
        found.sort_by_key(|(at, _)| (at.start, usize::MAX - at.end));
        let mut merged = Found::new();
        for (at, mark) in found {
            match merged.last_mut() {
                Some((last, _)) if at.start < last.end => last.end = last.end.max(at.end),
                _ => merged.push((at, mark)),
            }
        }
        let mut done = 0;
        for (at, mark) in merged {
            out.push_str(&line[done..at.start]);
            out.push_str(mark);
            done = at.end;
            hidden += 1;
        }
        out.push_str(&line[done..]);
    }
    (out, hidden)
}

#[cfg(test)]
mod tests {
    #[test]
    fn hides_what_is_private_and_keeps_the_rest() {
        let secrets = ["hunter22secret".to_owned(), "abc".to_owned()];
        for (line, expected) in [
            (
                "Steve[/84.12.3.4:5555] logged in",
                "Steve[/[address]:5555] logged in",
            ),
            ("from [2001:db8::1]:25565.", "from [[address]]:25565."),
            (
                "IP:fe80::a1%eth0 and ::ffff:10.0.0.1",
                "IP:[address]%eth0 and [address]",
            ),
            (
                "bound 127.0.0.1, 0.0.0.0 and ::1 at 12:34:56",
                "bound 127.0.0.1, 0.0.0.0 and ::1 at 12:34:56",
            ),
            (
                "version 1.21.1.0, neoforge@1.2.3.4, a-1.2.3.4.jar",
                "version 1.21.1.0, neoforge@1.2.3.4, a-1.2.3.4.jar",
            ),
            ("Connecting to 1.21.1.0", "Connecting to [address]"),
            ("Map::add in ArrayList::bad", "Map::add in ArrayList::bad"),
            (
                "at /home/anna/srv and C:\\Users\\Anna\\x",
                "at /home/[hidden]/srv and C:\\Users\\[hidden]\\x",
            ),
            ("/home/container/server.jar", "/home/container/server.jar"),
            (
                "(Session ID is token:abc123DEF:9f)",
                "(Session ID is token:[hidden])",
            ),
            (
                "--accessToken eyJhbGciOiJIUzI1NiJ9.e30.x ok",
                "--accessToken [hidden] ok",
            ),
            ("mail bob.x@example.org.", "mail [email]."),
            (
                "url=jdbc://x?pw=xhunter22secretx abc abcd",
                "url=jdbc://x?pw=x[hidden]x [hidden] abcd",
            ),
            ("The token was refused\r\n", "The token was refused\r\n"),
            ("password=correcthorse, x", "password=[hidden], x"),
            ("rcon.password: abc1", "rcon.password: [hidden]"),
            ("password=", "password="),
            (
                "/2001:db8:0:0:0:0:0:1:54321 and /0:0:0:0:0:0:0:1:54321",
                "/[address]:54321 and /0:0:0:0:0:0:0:1:54321",
            ),
            (
                "jdbc:mysql://root:S3cret@172.18.0.1/db",
                "jdbc:mysql://[hidden]@[address]/db",
            ),
            (
                "root@10.0.0.5, anna@84.1.2.3:3306",
                "root@[address], anna@[address]:3306",
            ),
            ("https://example.org/@anna", "https://example.org/@anna"),
            (
                "in C:\\Users\\John O'Smith (1)\\x and C:/Users/John Smith/x",
                "in C:\\Users\\[hidden]\\x and C:/Users/[hidden]/x",
            ),
            ("/home/anna is full\r\n", "/home/[hidden] is full\r\n"),
            ("C:\\Users\\Anna\r\n", "C:\\Users\\[hidden]\r\n"),
            (
                "https://discord.com/api/webhooks/123/aB-c_d failed",
                "https://discord.com/api/webhooks/[hidden] failed",
            ),
        ] {
            assert_eq!(super::redact(line, &secrets).0, expected);
        }
        assert_eq!(super::redact("1.2.3.4 5.6.7.8\n9.9.9.9", &[]).1, 3);
    }

    #[test]
    fn a_line_too_long_for_a_log_is_hidden_whole() {
        let long = "9.9.9.9 ".repeat(super::LONGEST_LINE);
        let (text, hidden) = super::redact(&format!("a\n{long}\nb"), &[]);
        assert_eq!((text.as_str(), hidden), ("a\n[hidden]\nb", 1));
    }
}
