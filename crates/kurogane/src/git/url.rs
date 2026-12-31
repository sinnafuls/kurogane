//! The addresses of repositories that may be linked: `https://host/path`,
//! `ssh://git@host/path` and `git@host:path`. Nothing else, and no password in any of them.

use url::Host;

const MAX_CHARS: usize = 500;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Remote {
    /// The address without a slash at its end.
    Https(reqwest::Url),
    Ssh {
        /// As a URL writes it: an IPv6 address has its brackets.
        host: String,
        port: u16,
        /// What `git-upload-pack` is given.
        path: String,
    },
}

impl Remote {
    /// The name that the audit log and the page show.
    pub(crate) fn host(&self) -> String {
        match self {
            Self::Https(url) => url.host_str().unwrap_or_default().to_owned(),
            Self::Ssh { host, .. } => host.clone(),
        }
    }
}

const WRONG: &str = "Use https://host/path, ssh://git@host/path or git@host:path.";
const SECRET: &str = "Leave passwords and tokens out of the address.";

/// Only what needs no quoting anywhere.
fn path_is_plain(path: &str) -> bool {
    !path.is_empty()
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._~/+-".contains(&b))
        && path.split('/').all(|part| !matches!(part, "." | ".."))
        && path
            .trim_start_matches('/')
            .bytes()
            .next()
            .is_some_and(|b| b != b'-')
}

fn host_of(text: &str) -> Option<String> {
    Host::parse(text).ok().map(|host| host.to_string())
}

/// Reads an address. `any_port` is for tests, whose servers listen where they can.
pub(crate) fn parse(text: &str, any_port: bool) -> Result<Remote, &'static str> {
    if text.len() > MAX_CHARS
        || !text.bytes().all(|b| b.is_ascii_graphic())
        // An encoded dot is resolved by the URL parser like a written one, so nothing is encoded.
        || text.contains(['%', '\\', '?', '#', '\'', '"'])
    {
        return Err(WRONG);
    }
    if let Some(rest) = text.strip_prefix("https://") {
        let url = reqwest::Url::parse(text).map_err(|_| WRONG)?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(SECRET);
        }
        if url.host_str().is_none_or(str::is_empty) {
            return Err(WRONG);
        }
        if !any_port && url.port_or_known_default() != Some(443) {
            return Err("Only port 443 is used for https.");
        }
        let path = url.path().trim_end_matches('/').to_owned();
        // The URL parser resolves dots, so what was written is looked at.
        let written = rest.split_once('/').map_or("", |p| p.1);
        if !path_is_plain(&path) || written.split('/').any(|p| matches!(p, "." | "..")) {
            return Err(WRONG);
        }
        let mut url = url;
        url.set_path(&path);
        return Ok(Remote::Https(url));
    }
    let (authority, path, explicit) = if let Some(rest) = text.strip_prefix("ssh://") {
        let (authority, path) = rest.split_once('/').ok_or(WRONG)?;
        (authority, format!("/{path}"), true)
    } else if !text.contains("://") {
        // The colon after the host, not one inside the brackets of an address.
        let after = text.find(']').unwrap_or(0);
        let colon = text[after..].find(':').ok_or(WRONG)? + after;
        let path = text[colon + 1..].to_owned();
        (&text[..colon], path, false)
    } else {
        return Err(WRONG);
    };
    let (user, host) = authority.rsplit_once('@').ok_or(WRONG)?;
    if user.contains(':') {
        return Err(SECRET);
    }
    if user != "git" {
        return Err("The user in an ssh address is git.");
    }
    let (host, port) = match host.rsplit_once(':') {
        Some((host, port)) if explicit && !port.ends_with(']') => {
            (host, port.parse::<u16>().map_err(|_| WRONG)?)
        }
        _ => (host, 22),
    };
    if !any_port && !matches!(port, 22 | 443) {
        return Err("Only port 22 or 443 is used for ssh.");
    }
    let host = host_of(host).ok_or(WRONG)?;
    let path = path.trim_end_matches('/').to_owned();
    if !path_is_plain(&path) {
        return Err(WRONG);
    }
    Ok(Remote::Ssh { host, port, path })
}

/// Whether `name` can be a branch.
pub(crate) fn branch_is_fine(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name
            .chars()
            .any(|c| c.is_control() || " ~^:?*[\\".contains(c))
        && !name.contains("..")
        && !name.contains("@{")
        && !name.starts_with('-')
        && name != "@"
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
        && !name.ends_with('.')
}

#[cfg(test)]
mod tests {
    use super::{Remote, branch_is_fine, parse};

    #[test]
    fn only_https_and_ssh_addresses_without_secrets_are_read() {
        let ssh = |text: &str| match parse(text, false) {
            Ok(Remote::Ssh { host, port, path }) => (host, port, path),
            other => panic!("{text}: {other:?}"),
        };
        assert_eq!(
            ssh("git@example.com:me/repo.git"),
            ("example.com".into(), 22, "me/repo.git".into())
        );
        assert_eq!(
            ssh("ssh://git@example.com:443/me/repo"),
            ("example.com".into(), 443, "/me/repo".into())
        );
        assert_eq!(
            ssh("git@[2a00::1]:me/repo"),
            ("[2a00::1]".into(), 22, "me/repo".into())
        );
        assert!(
            matches!(parse("https://example.com/me/repo.git/", false), Ok(Remote::Https(url)) if url.as_str() == "https://example.com/me/repo.git")
        );
        for wrong in [
            "http://example.com/repo",
            "git://example.com/repo",
            "file:///etc/passwd",
            "/srv/repo",
            "ext::sh -c id",
            "https://token@example.com/repo",
            "https://me:secret@example.com/repo",
            "https://example.com:8443/repo",
            "https://example.com/a/../b",
            "https://example.com/a/%2e%2e/b",
            "https://example.com/repo?x=1",
            "https://example.com",
            "ssh://git@example.com:2222/repo",
            "ssh://root@example.com/repo",
            "ssh://git:pw@example.com/repo",
            "ssh://example.com/repo",
            "git@example.com:-oProxyCommand=id",
            "git@example.com:a'b",
            "git@example.com:../x",
            "git@example.com:",
        ] {
            assert!(parse(wrong, false).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_branch_is_a_plain_ref_name() {
        for name in ["main", "release/1.2", "a-b_c"] {
            assert!(branch_is_fine(name), "{name}");
        }
        for name in [
            "", "-x", "a..b", "a b", "a:b", "/a", "a/", "a.lock", ".a", "a\nb", "@",
        ] {
            assert!(!branch_is_fine(name), "{name:?}");
        }
    }
}
