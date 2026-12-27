use std::net::{IpAddr, SocketAddr};

use clap::Args;
use ipnet::IpNet;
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
    #[arg(long, env = "KUROGANE_TRUSTED_PROXIES", value_delimiter = ',', value_parser = parse_proxy)]
    pub trusted_proxies: Vec<IpNet>,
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

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn parse_proxy(value: &str) -> Result<IpNet, String> {
    let value = value.trim();
    value
        .parse::<IpNet>()
        .or_else(|_| value.parse::<IpAddr>().map(IpNet::from))
        .map_err(|_| format!("`{value}` is not an IP address or CIDR range"))
}

#[cfg(test)]
mod tests {
    use super::{parse_proxy, parse_public_url};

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
    fn proxies_are_addresses_or_ranges() {
        assert_eq!(parse_proxy(" 10.0.0.1").unwrap().to_string(), "10.0.0.1/32");
        assert_eq!(parse_proxy("fd00::/8").unwrap().to_string(), "fd00::/8");
        assert!(parse_proxy("proxy.local").is_err());
    }
}
