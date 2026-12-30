//! Takes what should not be public out of a log before it is shared. When in doubt, hidden.

use std::{
    net::{Ipv4Addr, Ipv6Addr},
    ops::Range,
};

const HIDDEN: &str = "[hidden]";
const ADDRESS: &str = "[address]";

/// A value shorter than this is only hidden where it stands alone.
const PART_OF_TEXT: usize = 6;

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
fn a_version(line: &str, at: &Range<usize>) -> bool {
    let before = line[..at.start].to_ascii_lowercase();
    let after = &line[at.end..];
    let named = ["version ", "version: ", "version=", "@"]
        .iter()
        .any(|mark| before.ends_with(mark));
    // `v1.2.3.4`, a jar's name, or a row of a mod list.
    let marked = before.ends_with('v')
        && !before[..before.len() - 1].ends_with(|c: char| c.is_alphanumeric());
    named
        || marked
        || after.starts_with(".jar")
        || after.starts_with("-SNAPSHOT")
        || (line.contains(".jar") && line.matches('|').count() >= 3)
}

fn ipv4(line: &str, found: &mut Found) {
    for run in runs(line, |b| b.is_ascii_digit() || b == b'.') {
        // A full stop may end the sentence.
        let text = line[run.clone()].trim_matches('.');
        let start =
            run.start + line[run.clone()].len() - line[run.clone()].trim_start_matches('.').len();
        let at = start..start + text.len();
        let Ok(address) = text.parse::<Ipv4Addr>() else {
            continue;
        };
        if !address.is_loopback() && !address.is_unspecified() && !a_version(line, &at) {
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
        let at = run.start..end;
        let text = &line[at.clone()];
        if text.matches(':').count() < 2 || !alone(line, &at) {
            continue;
        }
        if let Ok(address) = text.parse::<Ipv6Addr>()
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
            let length = line[start..]
                .find(['/', '\\', ' ', '"', '\'', ':', ')', ']', ','])
                .unwrap_or(line.len() - start);
            // The home of every container is nobody's.
            if length > 0 && &line[start..start + length] != "container" {
                found.push((start..start + length, HIDDEN));
            }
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
        for (at, _) in lower.match_indices(key) {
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
                found.push((start..start + length, HIDDEN));
            }
        }
    }
}

/// The text without what it should not show, and how many things were hidden.
pub fn redact(text: &str, secrets: &[String]) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut hidden = 0;
    for line in text.split_inclusive('\n') {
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
        ] {
            assert_eq!(super::redact(line, &secrets).0, expected);
        }
        assert_eq!(super::redact("1.2.3.4 5.6.7.8\n9.9.9.9", &[]).1, 3);
    }
}
