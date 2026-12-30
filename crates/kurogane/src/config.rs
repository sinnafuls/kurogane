use std::{
    net::{IpAddr, SocketAddr},
    path::PathBuf,
};

use clap::Args;
use ipnet::{IpNet, Ipv4Net};
use url::{Host, Url};

/// Settings for the running panel. Each one is a flag or an environment variable.
#[derive(Args, Clone, Debug)]
pub struct Config {
    /// Address and port to listen on.
    #[arg(long, env = "KUROGANE_LISTEN", default_value = "127.0.0.1:8080")]
    pub listen: SocketAddr,

    /// Address people type into their browser, without a path. Requests that change
    /// anything are refused unless they come from here.
    #[arg(long, env = "KUROGANE_PUBLIC_URL", default_value = "http://localhost:8080", value_parser = parse_public_url)]
    pub public_url: Url,

    /// Reverse proxies whose X-Forwarded-For header is believed, as addresses or CIDR
    /// ranges separated by commas. Empty means the header is ignored.
    // Spelled out in full so that clap parses one value into the whole list, which lets
    // an empty value mean no proxies.
    #[arg(long, env = "KUROGANE_TRUSTED_PROXIES", default_value = "", value_parser = parse_proxies)]
    pub trusted_proxies: std::vec::Vec<IpNet>,

    /// Directory for what must stay outside the database, such as the certificate authority
    /// for nodes. Only the panel may be able to read it.
    #[arg(long, env = "KUROGANE_DATA_DIR", default_value = "data")]
    pub data_dir: PathBuf,

    /// Address and port that nodes connect to.
    #[arg(long, env = "KUROGANE_NODE_LISTEN", default_value = "127.0.0.1:8443")]
    pub node_listen: SocketAddr,

    /// Host and port to tell nodes to connect to. The host of the public URL and the port of
    /// the node listener when left out.
    #[arg(long, env = "KUROGANE_NODE_ADDRESS")]
    pub node_address: Option<String>,

    /// Where the source of this build is, for whoever runs a changed version: the About page
    /// links here in place of Kurogane's repository. https only.
    // Spelled out in full, as `trusted_proxies` is, so that an empty value means unset.
    #[arg(long, env = "KUROGANE_SOURCE_URL", default_value = "", value_parser = parse_source_url)]
    pub source_url: std::option::Option<Url>,
}

impl Config {
    /// The exact `Origin` header browsers send from the panel's own pages.
    #[must_use]
    pub fn origin(&self) -> String {
        self.public_url.origin().ascii_serialization()
    }
}

fn parse_public_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|e| e.to_string())?;
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err("must not contain a path, query or fragment".into());
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" if is_loopback(&url) => Ok(url),
        // Session cookies are always Secure, so signing in could never work.
        "http" => Err("must use https unless the host is localhost".into()),
        _ => Err("must start with https://".into()),
    }
}

fn parse_source_url(value: &str) -> Result<Option<Url>, String> {
    if value.is_empty() {
        return Ok(None);
    }
    let url = Url::parse(value).map_err(|e| e.to_string())?;
    // It is shown to everybody who is signed in.
    if !url.username().is_empty() || url.password().is_some() {
        return Err("must not contain a user name or password".into());
    }
    match url.scheme() {
        "https" => Ok(Some(url)),
        _ => Err("must start with https://".into()),
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn parse_proxies(value: &str) -> Result<Vec<IpNet>, String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(parse_network)
        .collect()
}

/// An address or CIDR range, with IPv4 written as IPv4.
pub(crate) fn parse_network(value: &str) -> Result<IpNet, String> {
    value
        .parse::<IpNet>()
        .or_else(|_| value.parse::<IpAddr>().map(IpNet::from))
        .map(canonical)
        .map_err(|_| format!("`{value}` is not an IP address or CIDR range"))
}

/// Connections are matched by their IPv4 address, so a range written as IPv4-mapped IPv6
/// has to become IPv4 too, or it would never match.
fn canonical(net: IpNet) -> IpNet {
    if let IpNet::V6(v6) = net
        && let Some(address) = v6.addr().to_ipv4_mapped()
        && let Some(prefix) = v6.prefix_len().checked_sub(96)
        && let Ok(v4) = Ipv4Net::new(address, prefix)
    {
        return v4.into();
    }
    net
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::{Config, parse_public_url, parse_source_url};

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        config: Config,
    }

    fn proxies(value: &str) -> Result<Vec<String>, clap::Error> {
        let cli = Cli::try_parse_from(["test", "--trusted-proxies", value])?;
        Ok(cli
            .config
            .trusted_proxies
            .iter()
            .map(ToString::to_string)
            .collect())
    }

    #[test]
    fn public_url_needs_https_except_on_localhost() {
        for good in [
            "https://panel.example.com",
            "https://panel.example.com:8443/",
            "http://localhost:8080",
            "http://127.0.0.1:8080",
            "http://[::1]:8080",
        ] {
            assert!(parse_public_url(good).is_ok(), "{good}");
        }
        for bad in [
            "http://panel.example.com",
            "http://localhost.example.com",
            "http://192.168.1.10:8080",
            "ftp://localhost",
            "https://panel.example.com/admin",
            "panel.example.com",
        ] {
            assert!(parse_public_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn source_url_is_https_or_unset() {
        assert_eq!(parse_source_url(""), Ok(None));
        assert!(parse_source_url("https://git.example.com/fork/tree/main").is_ok());
        for bad in [
            "http://git.example.com",
            "javascript:alert(1)",
            "git.example.com",
            "https://user:token@git.example.com/fork",
        ] {
            assert!(parse_source_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn proxies_are_addresses_or_ranges_and_blanks_are_skipped() {
        for empty in ["", " ", ",", " , "] {
            assert!(proxies(empty).expect(empty).is_empty(), "{empty:?}");
        }
        assert_eq!(
            proxies(" 10.0.0.1 , fd00::/8,").expect("valid"),
            ["10.0.0.1/32", "fd00::/8"]
        );
        assert_eq!(
            proxies("::ffff:10.0.0.1,::ffff:10.1.0.0/112").expect("valid"),
            ["10.0.0.1/32", "10.1.0.0/16"]
        );
        for bad in ["proxy.local", "10.0.0.1,proxy.local", "10.0.0.0/33"] {
            assert!(proxies(bad).is_err(), "{bad}");
        }
    }
}
