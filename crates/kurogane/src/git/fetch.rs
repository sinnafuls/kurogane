//! Protocol version 2 of `git-upload-pack`, over https and ssh: the newest commit of one branch,
//! without history. Only fetching. Every connection goes to an address that was checked, no
//! redirect is followed, no proxy is used, and nothing of this machine's Git or SSH setup is read.

use std::{
    io,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::TryStreamExt as _;
use reqwest::{
    Client, StatusCode, Url,
    header::{ACCEPT, CONTENT_TYPE},
    redirect::Policy,
};
use russh::{
    client,
    keys::{
        HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate,
        ssh_key::{Algorithm, EcdsaCurve, private::Ed25519Keypair},
    },
};
use tokio::{
    fs::File,
    io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _},
};
use tokio_util::io::StreamReader;

use super::{pack::Oid, url::Remote};
use crate::outbound::{self, NOT_PUBLIC};

/// A server that says nothing for this long is given up.
const SILENCE: Duration = Duration::from_secs(30);
const CONNECT: Duration = Duration::from_secs(10);
const AGENT: &str = "kurogane";
/// The longest packet of the protocol, its length included.
const MAX_PACKET: usize = 65_520;

/// How connections are made.
pub(crate) struct Net {
    /// Only in tests.
    pub private_allowed: bool,
    /// Certificates trusted beside the system's, in tests.
    pub roots: Vec<Vec<u8>>,
}

pub(crate) struct Source<'a> {
    pub remote: &'a Remote,
    pub branch: &'a str,
    /// The seed of the link's key, for ssh.
    pub seed: Option<[u8; 32]>,
    /// The host's key that a person confirmed, for ssh.
    pub host_key: Option<&'a str>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum FetchError {
    /// The host showed a key that was not confirmed. Nothing was sent to it.
    HostKey(String),
    /// In words for the person who linked the repository. Holds nothing the server said.
    Failed(&'static str),
}

use FetchError::Failed;

const UNREACHABLE: &str = "The server could not be reached.";
const BROKE_OFF: &str = "The connection to the server broke off.";
const NOT_GIT: &str = "The server did not answer as a Git server.";
const TOO_MUCH: &str = "The repository is larger than 200 MiB to fetch.";
const OLD: &str = "The server does not speak version 2 of the Git protocol.";
const NO_BRANCH: &str = "The repository has no such branch.";

/// A new key pair: the seed to keep secret, and the public key as `authorized_keys` has it.
pub(crate) fn new_key() -> Result<([u8; 32], String), getrandom::Error> {
    let mut seed = [0; 32];
    getrandom::fill(&mut seed)?;
    let public = private_key(&seed).public_key().to_openssh();
    // Only a key that cannot be encoded could fail, and this one can.
    Ok((seed, format!("{} kurogane", public.unwrap_or_default())))
}

fn private_key(seed: &[u8; 32]) -> PrivateKey {
    PrivateKey::from(Ed25519Keypair::from_seed(seed))
}

enum Packet {
    Flush,
    Delimiter,
    Line(Vec<u8>),
}

/// Reads packets and counts what they come to.
struct Packets<'a> {
    left: &'a mut u64,
}

impl Packets<'_> {
    async fn next(&mut self, from: &mut (impl AsyncRead + Unpin)) -> Result<Packet, FetchError> {
        let read = async {
            let mut length = [0; 4];
            from.read_exact(&mut length)
                .await
                .map_err(|_| Failed(BROKE_OFF))?;
            let length = std::str::from_utf8(&length)
                .ok()
                .and_then(|text| usize::from_str_radix(text, 16).ok())
                .ok_or(Failed(NOT_GIT))?;
            match length {
                0 => Ok(Packet::Flush),
                1 => Ok(Packet::Delimiter),
                4..=MAX_PACKET => {
                    let mut line = vec![0; length - 4];
                    from.read_exact(&mut line)
                        .await
                        .map_err(|_| Failed(BROKE_OFF))?;
                    Ok(Packet::Line(line))
                }
                _ => Err(Failed(NOT_GIT)),
            }
        };
        let packet = tokio::time::timeout(SILENCE, read)
            .await
            .map_err(|_| Failed(BROKE_OFF))??;
        let size = match &packet {
            Packet::Line(line) => line.len() as u64 + 4,
            _ => 4,
        };
        *self.left = self.left.checked_sub(size).ok_or(Failed(TOO_MUCH))?;
        if matches!(&packet, Packet::Line(line) if line.starts_with(b"ERR ")) {
            return Err(Failed("The server refused to give the repository."));
        }
        Ok(packet)
    }

    /// Reads what the server says it can do, up to its flush.
    async fn capabilities(
        &mut self,
        from: &mut (impl AsyncRead + Unpin),
    ) -> Result<(), FetchError> {
        let mut first = match self.next(from).await? {
            Packet::Line(line) => line,
            _ => return Err(Failed(NOT_GIT)),
        };
        // Over HTTP a server may name the service first.
        if first.starts_with(b"# service=") {
            if !matches!(self.next(from).await?, Packet::Flush) {
                return Err(Failed(NOT_GIT));
            }
            first = match self.next(from).await? {
                Packet::Line(line) => line,
                _ => return Err(Failed(NOT_GIT)),
            };
        }
        if first.trim_ascii_end() != b"version 2" {
            return Err(Failed(OLD));
        }
        let (mut lists, mut shallow) = (false, false);
        loop {
            match self.next(from).await? {
                Packet::Flush => break,
                Packet::Line(line) => {
                    let line = line.trim_ascii_end();
                    lists |= line == b"ls-refs" || line.starts_with(b"ls-refs=");
                    shallow |= line
                        .strip_prefix(b"fetch=")
                        .is_some_and(|with| with.split(|b| *b == b' ').any(|f| f == b"shallow"));
                    if line.starts_with(b"object-format=") && line != b"object-format=sha1" {
                        return Err(Failed(
                            "The repository uses SHA-256, which is not supported.",
                        ));
                    }
                }
                Packet::Delimiter => return Err(Failed(NOT_GIT)),
            }
        }
        if lists && shallow {
            Ok(())
        } else {
            Err(Failed(
                "The server cannot give a branch without its history.",
            ))
        }
    }

    /// The commit that the branch is at.
    async fn branch(
        &mut self,
        from: &mut (impl AsyncRead + Unpin),
        branch: &str,
    ) -> Result<Oid, FetchError> {
        let wanted = format!("refs/heads/{branch}");
        let mut found = None;
        loop {
            match self.next(from).await? {
                Packet::Flush => break,
                Packet::Line(line) => {
                    let mut words = line.trim_ascii_end().split(|b| *b == b' ');
                    let id = words.next().unwrap_or_default();
                    if words.next() == Some(wanted.as_bytes()) {
                        found = Some(oid(id).ok_or(Failed(NOT_GIT))?);
                    }
                }
                Packet::Delimiter => return Err(Failed(NOT_GIT)),
            }
        }
        found.ok_or(Failed(NO_BRANCH))
    }

    /// Writes the pack that the server sends to `to`.
    async fn pack(
        &mut self,
        from: &mut (impl AsyncRead + Unpin),
        to: &Path,
    ) -> Result<(), FetchError> {
        loop {
            match self.next(from).await? {
                Packet::Line(line) if line.trim_ascii_end() == b"packfile" => break,
                // What it says of the history it left out.
                Packet::Line(_) | Packet::Delimiter => {}
                Packet::Flush => return Err(Failed(NOT_GIT)),
            }
        }
        let disk = |error: io::Error| {
            tracing::warn!(%error, "could not write a repository to the panel's disk");
            Failed("The panel could not use its disk.")
        };
        let mut file = File::create(to).await.map_err(disk)?;
        loop {
            match self.next(from).await? {
                Packet::Line(line) => match line.split_first() {
                    Some((1, data)) => file.write_all(data).await.map_err(disk)?,
                    Some((2, _)) => {}
                    _ => return Err(Failed("The server broke off the fetch with an error.")),
                },
                Packet::Flush => break,
                Packet::Delimiter => return Err(Failed(NOT_GIT)),
            }
        }
        file.flush().await.map_err(disk)
    }
}

fn oid(hex: &[u8]) -> Option<Oid> {
    let text = std::str::from_utf8(hex).ok()?;
    if text.len() != 40 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut id = [0; 20];
    for (index, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(id)
}

fn packet(into: &mut Vec<u8>, line: &str) {
    into.extend_from_slice(format!("{:04x}{line}\n", line.len() + 5).as_bytes());
}

fn command(name: &str, arguments: &[String]) -> Vec<u8> {
    let mut request = Vec::new();
    packet(&mut request, &format!("command={name}"));
    packet(&mut request, &format!("agent={AGENT}"));
    request.extend_from_slice(b"0001");
    for argument in arguments {
        packet(&mut request, argument);
    }
    request.extend_from_slice(b"0000");
    request
}

fn list_command(branch: &str) -> Vec<u8> {
    command("ls-refs", &[format!("ref-prefix refs/heads/{branch}")])
}

fn fetch_command(want: &Oid) -> Vec<u8> {
    let want = format!("want {}", super::pack::hex(want));
    let arguments = ["no-progress", "ofs-delta", "deepen 1", &want, "done"];
    command("fetch", &arguments.map(str::to_owned))
}

/// Fetches the newest commit of the branch into a new file at `to`, and says which it is.
/// Takes at most `most` bytes from the server.
pub(crate) async fn fetch(
    net: &Net,
    source: &Source<'_>,
    to: &Path,
    most: u64,
) -> Result<Oid, FetchError> {
    let mut left = most;
    let mut packets = Packets { left: &mut left };
    match source.remote {
        Remote::Https(url) => https(net, url, source.branch, to, &mut packets).await,
        Remote::Ssh { host, port, path } => {
            ssh(net, (host, *port, path), source, to, &mut packets).await
        }
    }
}

fn http_client(net: &Net) -> Result<Client, FetchError> {
    // Fails once another part of the panel has installed it, which is as good.
    let _ = crate::gateway::authority::provider().install_default();
    let mut client = Client::builder()
        .redirect(Policy::none())
        // A proxy would connect to whatever it is told to.
        .no_proxy()
        .https_only(true)
        .connect_timeout(CONNECT)
        .read_timeout(SILENCE)
        .user_agent("git/2.0 kurogane")
        .dns_resolver(outbound::Resolver {
            private_allowed: net.private_allowed,
        });
    for der in &net.roots {
        let root = reqwest::Certificate::from_der(der).map_err(|_| Failed(UNREACHABLE))?;
        client = client.tls_certs_merge([root]);
    }
    client.build().map_err(|_| Failed(UNREACHABLE))
}

/// Sends a request and gives the answer's body, when it is of the kind that was asked for.
async fn answer(
    request: reqwest::RequestBuilder,
    kind: &str,
) -> Result<impl AsyncRead + Unpin + use<>, FetchError> {
    let response = request
        .header("git-protocol", "version=2")
        .send()
        .await
        .map_err(|error| {
            let refused = std::iter::successors(
                Some(&error as &(dyn std::error::Error + 'static)),
                |error| error.source(),
            )
            .any(|cause| cause.to_string() == NOT_PUBLIC);
            Failed(if refused { NOT_PUBLIC } else { UNREACHABLE })
        })?;
    let status = response.status();
    if status.is_redirection() {
        return Err(Failed(
            "The server answered with a redirect, which is not followed.",
        ));
    }
    if matches!(
        status,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
    ) {
        return Err(Failed("The repository was not found, or is not public."));
    }
    let right = response
        .headers()
        .get(CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes() == kind.as_bytes());
    if status != StatusCode::OK || !right {
        return Err(Failed(NOT_GIT));
    }
    Ok(StreamReader::new(Box::pin(
        response.bytes_stream().map_err(io::Error::other),
    )))
}

async fn https(
    net: &Net,
    url: &Url,
    branch: &str,
    to: &Path,
    packets: &mut Packets<'_>,
) -> Result<Oid, FetchError> {
    // An address written as one never reaches the resolver.
    if !net.private_allowed && outbound::private_literal(url) {
        return Err(Failed(NOT_PUBLIC));
    }
    let client = http_client(net)?;
    let advertised = client.get(format!("{url}/info/refs?service=git-upload-pack"));
    let kind = "application/x-git-upload-pack-advertisement";
    packets
        .capabilities(&mut answer(advertised, kind).await?)
        .await?;

    let result = "application/x-git-upload-pack-result";
    let post = |body: Vec<u8>| {
        let request = client
            .post(format!("{url}/git-upload-pack"))
            .header(CONTENT_TYPE, "application/x-git-upload-pack-request")
            .header(ACCEPT, result)
            .body(body);
        answer(request, result)
    };
    let want = packets
        .branch(&mut post(list_command(branch)).await?, branch)
        .await?;
    packets
        .pack(&mut post(fetch_command(&want)).await?, to)
        .await?;
    Ok(want)
}

/// Notes the key the host shows, and goes on only with the confirmed one.
struct HostCheck {
    confirmed: Option<String>,
    seen: Arc<Mutex<Option<String>>>,
}

impl client::Handler for HostCheck {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        let shown = key.fingerprint(HashAlg::Sha256).to_string();
        let same = self.confirmed.as_deref() == Some(&shown);
        *self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(shown);
        Ok(same)
    }
}

async fn ssh(
    net: &Net,
    (host, port, path): (&str, u16, &str),
    source: &Source<'_>,
    to: &Path,
    packets: &mut Packets<'_>,
) -> Result<Oid, FetchError> {
    let stream = tokio::time::timeout(CONNECT, outbound::connect(host, port, net.private_allowed))
        .await
        .map_err(|_| Failed(UNREACHABLE))?
        .map_err(|error| {
            Failed(if error.kind() == io::ErrorKind::PermissionDenied {
                NOT_PUBLIC
            } else {
                UNREACHABLE
            })
        })?;
    let mut config = client::Config::default();
    config.inactivity_timeout = Some(SILENCE);
    // The kinds whose signatures can be checked here.
    let curve = |curve| Algorithm::Ecdsa { curve };
    config.preferred.key = vec![
        Algorithm::Ed25519,
        curve(EcdsaCurve::NistP256),
        curve(EcdsaCurve::NistP384),
        curve(EcdsaCurve::NistP521),
    ]
    .into();
    let seen = Arc::default();
    let check = HostCheck {
        confirmed: source.host_key.map(str::to_owned),
        seen: Arc::clone(&seen),
    };
    let connected = tokio::time::timeout(
        CONNECT,
        client::connect_stream(Arc::new(config), stream, check),
    )
    .await;
    let mut session = match connected {
        Ok(Ok(session)) => session,
        _ => {
            let shown = seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            return Err(match shown {
                Some(shown) if source.host_key != Some(shown.as_str()) => {
                    FetchError::HostKey(shown)
                }
                _ => Failed("No SSH connection could be made with the server."),
            });
        }
    };
    let seed = source
        .seed
        .ok_or(Failed("The link has no key. Save it again."))?;
    let key = PrivateKeyWithHashAlg::new(Arc::new(private_key(&seed)), None);
    let refused = Failed("The server refused the key. Add it to the repository as a deploy key.");
    let broke = |_| Failed(BROKE_OFF);
    let authenticated = tokio::time::timeout(CONNECT, session.authenticate_publickey("git", key))
        .await
        .map_err(|_| Failed(BROKE_OFF))?
        .map_err(broke)?;
    if !authenticated.success() {
        return Err(refused);
    }
    let channel = tokio::time::timeout(CONNECT, session.channel_open_session())
        .await
        .map_err(|_| Failed(BROKE_OFF))?
        .map_err(broke)?;
    channel
        .set_env(false, "GIT_PROTOCOL", "version=2")
        .await
        .map_err(broke)?;
    // The path holds nothing that a shell reads as anything but itself.
    channel
        .exec(true, format!("git-upload-pack '{path}'"))
        .await
        .map_err(broke)?;
    let mut stream = channel.into_stream();
    packets.capabilities(&mut stream).await?;
    let send = |error: io::Error| {
        tracing::debug!(%error, "could not write to a Git server");
        Failed(BROKE_OFF)
    };
    stream
        .write_all(&list_command(source.branch))
        .await
        .map_err(send)?;
    let want = packets.branch(&mut stream, source.branch).await?;
    stream
        .write_all(&fetch_command(&want))
        .await
        .map_err(send)?;
    packets.pack(&mut stream, to).await?;
    let _ = session
        .disconnect(russh::Disconnect::ByApplication, "", "en")
        .await;
    Ok(want)
}
