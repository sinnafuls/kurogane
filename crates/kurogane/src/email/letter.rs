//! What the letters say, and the message that carries them. The names that people chose go into
//! the text as text: encoded in the headers, escaped in the HTML.

use base64::{Engine, prelude::BASE64_STANDARD};
use lettre::Address;
use time::{OffsetDateTime, format_description::well_known::Rfc2822};
use uuid::Uuid;

use crate::supervisor;

/// No `Debug`: a letter holds an address and often a link.
pub(crate) struct Letter {
    /// What the panel's log calls it.
    pub kind: &'static str,
    pub to: Address,
    subject: String,
    paragraphs: Vec<String>,
    link: Option<String>,
}

/// The address as one that can be put in a letter, or none. Stricter than what an account may
/// have, since it goes into a header and into the SMTP conversation.
pub(crate) fn address(text: &str) -> Option<Address> {
    let plain = !text
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || "<>,;\"\\".contains(c));
    plain.then(|| text.parse().ok()).flatten()
}

/// A name someone chose, without anything that breaks a line or hides text.
fn name(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || supervisor::unseen(c) {
                ' '
            } else {
                c
            }
        })
        .collect()
}

impl Letter {
    pub(crate) fn password_reset(to: Address, username: &str, link: String, lasts: &str) -> Self {
        Self {
            kind: "password_reset",
            to,
            subject: "Set a new password".to_owned(),
            paragraphs: vec![
                format!(
                    "A link to set a new password for your account {} was asked for.",
                    name(username)
                ),
                format!(
                    "It works once, for {lasts}. If you do not want a new password, ignore this letter."
                ),
            ],
            link: Some(link),
        }
    }

    pub(crate) fn confirm_address(to: Address, username: &str, link: String) -> Self {
        Self {
            kind: "confirm_address",
            to,
            subject: "Confirm your email address".to_owned(),
            paragraphs: vec![
                format!(
                    "Open the link to confirm that this is the email address of the account {}.",
                    name(username)
                ),
                "It works once, for one day. If you did not ask for this, ignore this letter."
                    .to_owned(),
            ],
            link: Some(link),
        }
    }

    /// Instead of [`Letter::confirm_address`] when the address has an account. No link and no
    /// name: whoever asked may be a stranger.
    pub(crate) fn address_in_use(to: Address) -> Self {
        Self {
            kind: "address_in_use",
            to,
            subject: "Your address has an account already".to_owned(),
            paragraphs: vec![
                "Someone asked to use this email address for an account on this game server panel."
                    .to_owned(),
                "It belongs to an account already, so nothing changed. You need not do anything."
                    .to_owned(),
            ],
            link: None,
        }
    }

    /// To the address an account had. It does not say the new one.
    pub(crate) fn address_changed(to: Address, username: &str) -> Self {
        Self {
            kind: "address_changed",
            to,
            subject: "Your email address was changed".to_owned(),
            paragraphs: vec![
                format!(
                    "The email address of your account {} was changed, so this is no longer it.",
                    name(username)
                ),
                "If you did not expect this, ask the person who runs this panel.".to_owned(),
            ],
            link: None,
        }
    }

    pub(crate) fn invite(to: Address, link: String) -> Self {
        Self {
            kind: "invite",
            to,
            subject: "You are invited".to_owned(),
            paragraphs: vec![
                "You are invited to make an account on this game server panel.".to_owned(),
                "The link works once, and only for a few days.".to_owned(),
            ],
            link: Some(link),
        }
    }

    pub(crate) fn server_invite(to: Address, inviter: &str, server: &str, link: String) -> Self {
        let (inviter, server) = (name(inviter), name(server));
        Self {
            kind: "server_invite",
            to,
            subject: format!("{inviter} shares a server with you"),
            paragraphs: vec![
                format!("{inviter} wants to share the server {server} with you."),
                "Open the link to accept. It works once, and only for a few days.".to_owned(),
            ],
            link: Some(link),
        }
    }

    pub(crate) fn server_shared(to: Address, inviter: &str, server: &str, link: String) -> Self {
        let (inviter, server) = (name(inviter), name(server));
        Self {
            kind: "server_shared",
            to,
            subject: format!("{inviter} shared a server with you"),
            paragraphs: vec![
                format!("{inviter} shared the server {server} with you."),
                "Sign in to see it.".to_owned(),
            ],
            link: Some(link),
        }
    }

    pub(crate) fn notification(to: Address, title: &str, text: &str, link: String) -> Self {
        Self {
            kind: "notification",
            to,
            subject: name(title),
            paragraphs: text.lines().map(name).collect(),
            link: Some(link),
        }
    }

    pub(crate) fn test(to: Address, link: String) -> Self {
        Self {
            kind: "test",
            to,
            subject: "Email from your panel works".to_owned(),
            paragraphs: vec!["This is the test letter that you asked for.".to_owned()],
            link: Some(link),
        }
    }

    /// The message, headers and both forms of the text. A panel with a name of its own signs
    /// with it.
    pub(super) fn message(&self, from: &Address, from_name: &str, panel: Option<&str>) -> String {
        let panel = panel.map(name);
        let paragraphs = || self.paragraphs.iter().chain(&panel);
        let mut text = paragraphs().cloned().collect::<Vec<_>>().join("\n\n");
        text.push('\n');
        if let Some(link) = &self.link {
            text = format!("{text}\n{link}\n");
        }
        let paragraphs: String = paragraphs()
            .map(|p| format!("<p>{}</p>\n", escape(p)))
            .collect();
        let link = self.link.as_deref().map(escape);
        let link = link.map_or_else(String::new, |link| {
            format!("<p><a href=\"{link}\">{link}</a></p>\n")
        });
        let html = format!("<!doctype html>\n<meta charset=\"utf-8\">\n{paragraphs}{link}");
        let boundary = format!("kg-{}", Uuid::now_v7().simple());
        let display = encoded_words(&name(from_name));
        let date = OffsetDateTime::now_utc()
            .format(&Rfc2822)
            .unwrap_or_default();
        let part = |kind: &str, body: &str| {
            format!(
                "--{boundary}\r\nContent-Type: text/{kind}; charset=utf-8\r\n\
                 Content-Transfer-Encoding: base64\r\n\r\n{}",
                wrapped(body)
            )
        };
        format!(
            "Date: {date}\r\n\
             From: {display}{space}<{from}>\r\n\
             To: <{to}>\r\n\
             Subject: {subject}\r\n\
             Message-ID: <{id}@{domain}>\r\n\
             Auto-Submitted: auto-generated\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: multipart/alternative; boundary=\"{boundary}\"\r\n\r\n\
             {plain}{html}--{boundary}--\r\n",
            space = if display.is_empty() { "" } else { " " },
            to = self.to,
            subject = encoded_words(&self.subject),
            id = Uuid::now_v7().simple(),
            domain = from.domain(),
            plain = part("plain", &text),
            html = part("html", &html),
        )
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Header text as RFC 2047 words, folded, so that nothing in it is read as anything but text.
fn encoded_words(text: &str) -> String {
    let mut words = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        // 45 bytes make a word of 72 characters, which fits a line.
        let end = rest.floor_char_boundary(45);
        let (word, after) = rest.split_at(end);
        words.push(format!("=?utf-8?B?{}?=", BASE64_STANDARD.encode(word)));
        rest = after;
    }
    words.join("\r\n ")
}

/// A body as base64 in lines of 76.
fn wrapped(body: &str) -> String {
    let mut encoded = BASE64_STANDARD.encode(body.replace('\n', "\r\n"));
    let mut lines = String::new();
    while !encoded.is_empty() {
        let rest = encoded.split_off(encoded.len().min(76));
        lines.push_str(&encoded);
        lines.push_str("\r\n");
        encoded = rest;
    }
    lines
}

#[cfg(test)]
mod tests {
    use base64::{Engine, prelude::BASE64_STANDARD};

    use super::{Letter, address};

    fn decoded(base64: &str) -> String {
        String::from_utf8(BASE64_STANDARD.decode(base64).expect("base64")).expect("text")
    }

    #[test]
    fn what_people_type_cannot_leave_its_place() {
        for bad in [
            "a@example.com\r\nBcc: b@example.com",
            "a@example.com>,<b@example.com",
            "a @example.com",
            "\"a\"@example.com",
            "nobody",
        ] {
            assert!(address(bad).is_none(), "{bad}");
        }
        let to = address("a@example.com").expect("fine");
        let server = "<script>\r\nBcc: b@example.com";
        let letter = Letter::server_invite(to.clone(), "eve", server, "http://x/#t".into());
        let message = letter.message(&to, "Panel\r\nBcc: c@example.com", Some("Iron\r\nWorks"));
        let (headers, body) = message.split_once("\r\n\r\n").expect("headers");
        assert!(!headers.contains("Bcc"), "{headers}");
        let html = body.split("text/html").nth(1).expect("html");
        let html = html.split("\r\n\r\n").nth(1).expect("body");
        let html = decoded(&html.split("--").next().expect("end").replace("\r\n", ""));
        assert!(html.contains("&lt;script&gt;") && !html.contains("<script"));
    }

    #[test]
    fn long_subjects_fold_into_words_that_read_as_one() {
        let text = "Ünïcode ".repeat(20);
        let words = super::encoded_words(&text);
        assert!(words.lines().all(|line| line.len() <= 76));
        let read: String = words
            .split_whitespace()
            .map(|word| decoded(&word["=?utf-8?B?".len()..word.len() - 2]))
            .collect();
        assert_eq!(read, text);
    }
}
