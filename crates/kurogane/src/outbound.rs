//! Connections to addresses that people typed: only to the public internet, checked on the
//! address that is connected to, so that a name that changes its answer gains nothing.

use std::{io, net::IpAddr, net::SocketAddr};

use kurogane_core::address::is_public;
use reqwest::{
    Url,
    dns::{Addrs, Name, Resolve, Resolving},
};
use tokio::net::TcpStream;
use url::Host;

pub(crate) const NOT_PUBLIC: &str = "It leads to a private or special address.";

/// Looks a name up, and gives back only addresses that may be connected to.
async fn resolve(host: &str, port: u16, private_allowed: bool) -> io::Result<Vec<SocketAddr>> {
    let found: Vec<_> = tokio::net::lookup_host((host, port))
        .await?
        .filter(|address| private_allowed || is_public(address.ip()))
        .collect();
    if found.is_empty() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, NOT_PUBLIC));
    }
    Ok(found)
}

/// For a `reqwest` client: its connector tries the addresses given here and no others.
pub(crate) struct Resolver {
    pub(crate) private_allowed: bool,
}

impl Resolve for Resolver {
    fn resolve(&self, name: Name) -> Resolving {
        let private_allowed = self.private_allowed;
        Box::pin(async move {
            let found = resolve(name.as_str(), 0, private_allowed).await?;
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// An address that is written as one never reaches the resolver.
pub(crate) fn private_literal(url: &Url) -> bool {
    let ip = match url.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
        _ => return false,
    };
    !is_public(ip)
}

/// A connection to the host, for what is not HTTP. The addresses that are tried are the ones
/// that were checked.
pub(crate) async fn connect(host: &str, port: u16, private_allowed: bool) -> io::Result<TcpStream> {
    let bare = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    let mut last = io::Error::from(io::ErrorKind::NotFound);
    for address in resolve(bare, port, private_allowed).await? {
        match TcpStream::connect(address).await {
            Ok(stream) => return Ok(stream),
            Err(error) => last = error,
        }
    }
    Err(last)
}
