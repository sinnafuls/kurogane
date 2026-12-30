//! The SFTP server: SSH with a password or a key that only the panel can check, and the
//! `sftp` subsystem and nothing else. Every client is hostile.

mod access;
mod session;
mod wire;

use std::{
    borrow::Cow,
    collections::HashMap,
    fs,
    hash::Hash,
    io::Write as _,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use anyhow::Context as _;
use kurogane_proto::v1::SftpServer;
use russh::{
    Channel, ChannelId, Disconnect, MethodKind, MethodSet, Pty, SshId,
    keys::{
        HashAlg, PrivateKey,
        ssh_key::{Algorithm, EcdsaCurve, LineEnding, PublicKey, private::Ed25519Keypair},
    },
    server::{self, Auth, ChannelOpenHandle, Msg, PublicKeyOffer, Session, VerifiedPublicKey},
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Semaphore, oneshot},
    task::JoinSet,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    files::{Files, Moment},
    node::Node,
};

const HOST_KEY: &str = "sftp_host_key";
const RETRY: Duration = Duration::from_secs(10);
const SIGNED_IN: usize = 128;
const SIGNED_IN_PER_SERVER: usize = 32;
/// Counted apart, so that those who never sign in cannot take the places of those who have.
const NOT_SIGNED_IN: usize = 64;
const NOT_SIGNED_IN_PER_ADDRESS: usize = 10;
const SIGN_IN_TIME: Duration = Duration::from_secs(30);
const PASSWORDS_PER_CONNECTION: u32 = 6;
/// A client offers every key it holds, one after another. Each refusal takes a second, so
/// these still fit into the time to sign in.
const KEYS_PER_CONNECTION: u32 = 20;
/// A username is at most 32 characters, a dot and 12 more.
const MAX_USERNAME: usize = 64;
const MAX_PASSWORD: usize = 128;
const CHANNELS: usize = 4;
/// What a client may send on one channel before the daemon has taken it in.
const WINDOW: u32 = 1024 * 1024;

/// The key that tells clients this node from an impostor. Made once, and never replaced: a
/// key that cannot be read is an error, not a reason for a new one.
fn host_key(data_dir: &Path) -> anyhow::Result<PrivateKey> {
    let path = data_dir.join(HOST_KEY);
    match fs::read(&path) {
        Ok(text) => {
            return PrivateKey::from_openssh(text)
                .with_context(|| format!("{} is not a private key", path.display()));
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(error).with_context(|| format!("could not read {}", path.display()));
        }
        Err(_) => {}
    }
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).context("no randomness for a host key")?;
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
    let temporary = data_dir.join(".sftp_host_key.new");
    match fs::remove_file(&temporary) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(key.to_openssh(LineEnding::LF)?.as_bytes())?;
    file.sync_all()?;
    fs::rename(&temporary, &path)?;
    fs::File::open(data_dir)?.sync_all()?;
    Ok(key)
}

fn config(key: PrivateKey) -> server::Config {
    let mut config = server::Config::default();
    config.server_id = SshId::Standard(Cow::Borrowed("SSH-2.0-akagane"));
    config.methods = methods();
    config.keys = vec![key];
    // Every refusal, of any method. Passwords and keys have their own counts below; one
    // more is for clients that first ask which methods there are.
    config.max_auth_attempts = (PASSWORDS_PER_CONNECTION + KEYS_PER_CONNECTION) as usize + 1;
    config.auth_rejection_time = Duration::from_secs(1);
    config.auth_rejection_time_initial = Some(Duration::ZERO);
    config.max_channels = CHANNELS;
    config.window_size = WINDOW;
    // A client that answers these stays; one that is gone, or takes nothing in, does not.
    config.keepalive_interval = Some(Duration::from_secs(60));
    config.inactivity_timeout = Some(Duration::from_secs(600));
    config.nodelay = true;
    config
}

/// Listens if it is wanted, and tells the panel where. A port that is taken is tried again
/// later; nothing here stops the daemon.
pub async fn start(node: &Arc<Node>) {
    let Some(address) = node.engine.settings.sftp_listen.0 else {
        return;
    };
    let key = match host_key(&node.engine.settings.data_dir) {
        Ok(key) => key,
        Err(error) => {
            tracing::error!(error = %format!("{error:#}"), "there is no SFTP");
            return;
        }
    };
    let offer = SftpServer {
        port: address.port().into(),
        host_key_fingerprint: key.public_key().fingerprint(HashAlg::Sha256).to_string(),
    };
    let config = Arc::new(config(key));
    match TcpListener::bind(address).await {
        Ok(listener) => {
            tracing::info!(%address, "listening for SFTP");
            node.shared().offer_sftp(offer);
            tokio::spawn(accept(node.clone(), listener, config));
        }
        Err(error) => {
            let cannot = move |error: &str| {
                tracing::error!(%address, error, "there is no SFTP until it can listen");
            };
            let mut said = error.to_string();
            cannot(&said);
            let node = node.clone();
            tokio::spawn(async move {
                let listener = loop {
                    sleep(RETRY).await;
                    match TcpListener::bind(address).await {
                        Ok(listener) => break listener,
                        // Once for each reason, not every time.
                        Err(error) if error.to_string() != said => {
                            said = error.to_string();
                            cannot(&said);
                        }
                        Err(_) => {}
                    }
                };
                tracing::info!(%address, "listening for SFTP");
                node.shared().offer_sftp(offer);
                accept(node, listener, config).await;
            });
        }
    }
}

/// Places that connections hold while they last: so many in all, and so many of one key.
struct Pool<K> {
    total: usize,
    per_key: usize,
    held: Mutex<HashMap<K, usize>>,
}

impl<K> Pool<K> {
    fn new(total: usize, per_key: usize) -> Arc<Self> {
        Arc::new(Self {
            total,
            per_key,
            held: Mutex::new(HashMap::new()),
        })
    }
}

/// One connection's place in a pool.
struct Place<K: Copy + Eq + Hash> {
    pool: Arc<Pool<K>>,
    key: K,
}

impl<K: Copy + Eq + Hash> Place<K> {
    fn take(pool: &Arc<Pool<K>>, key: K) -> Option<Self> {
        let mut held = pool.held.lock().unwrap_or_else(PoisonError::into_inner);
        if held.values().sum::<usize>() >= pool.total
            || held.get(&key).is_some_and(|count| *count >= pool.per_key)
        {
            return None;
        }
        *held.entry(key).or_default() += 1;
        Some(Self {
            pool: pool.clone(),
            key,
        })
    }
}

impl<K: Copy + Eq + Hash> Drop for Place<K> {
    fn drop(&mut self) {
        let mut held = self
            .pool
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = held.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                held.remove(&self.key);
            }
        }
    }
}

/// What a connection that has not signed in is counted by: an IPv4 address, or an IPv6
/// /64 network, of which one machine usually has all.
pub fn source(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() & (!0 << 64)).into(),
        v4 => v4,
    }
}

async fn accept(node: Arc<Node>, listener: TcpListener, config: Arc<server::Config>) {
    let unsigned = Pool::new(NOT_SIGNED_IN, NOT_SIGNED_IN_PER_ADDRESS);
    let signed = Pool::new(SIGNED_IN, SIGNED_IN_PER_SERVER);
    // Aborted with this task.
    let mut connections = JoinSet::new();
    loop {
        while connections.try_join_next().is_some() {}
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                // Out of descriptors, most likely.
                tracing::warn!(%error, "could not accept an SFTP connection");
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let address = peer.ip().to_canonical();
        let Some(place) = Place::take(&unsigned, source(address)) else {
            tracing::debug!(%address, "too many SFTP connections that have not signed in");
            continue;
        };
        connections.spawn(connection(
            node.clone(),
            config.clone(),
            stream,
            peer,
            place,
            signed.clone(),
        ));
    }
}

async fn connection(
    node: Arc<Node>,
    config: Arc<server::Config>,
    stream: TcpStream,
    peer: SocketAddr,
    place: Place<IpAddr>,
    pool: Arc<Pool<Uuid>>,
) {
    let end = CancellationToken::new();
    let (signed_in, mut signing_in) = oneshot::channel();
    let client = Client {
        node,
        address: peer.ip().to_canonical(),
        passwords: 0,
        keys: 0,
        signed_in: Some(signed_in),
        pool,
        place: None,
        full: false,
        grant: None,
        files: None,
        channels: HashMap::new(),
        handles: Arc::new(Semaphore::new(session::OPEN_HANDLES)),
        tasks: JoinSet::new(),
        end: end.clone(),
    };
    // Dropping this closes the socket and stops everything the client started, also when
    // the client is not reading.
    let session = async move {
        if config.nodelay {
            let _ = stream.set_nodelay(true);
        }
        let (_, session) = server::start_stream(config, stream, client).await?;
        session.await
    };
    tokio::pin!(session);
    let ended = tokio::select! {
        ended = &mut session => Some(ended),
        () = end.cancelled() => None,
        signed = timeout(SIGN_IN_TIME, &mut signing_in) => match signed {
            Ok(Ok(())) => {
                drop(place);
                tokio::select! {
                    ended = &mut session => Some(ended),
                    () = end.cancelled() => None,
                }
            }
            // Too slow, or gone before signing in.
            _ => None,
        },
    };
    if let Some(Err(error)) = ended {
        tracing::debug!(address = %peer.ip(), %error, "an SFTP connection failed");
    }
}

/// One connection. Nothing here has `Debug`, and a password is never kept.
struct Client {
    node: Arc<Node>,
    address: IpAddr,
    passwords: u32,
    /// Keys offered.
    keys: u32,
    signed_in: Option<oneshot::Sender<()>>,
    /// Where those who have signed in are counted, and this one's place there.
    pool: Arc<Pool<Uuid>>,
    place: Option<Place<Uuid>>,
    /// The sign-in was right and there is no place: to be told and sent away.
    full: bool,
    grant: Option<Arc<access::Grant>>,
    /// The server's, as of the sign-in.
    files: Option<Files>,
    /// Session channels that have not asked for anything yet.
    channels: HashMap<ChannelId, Channel<Msg>>,
    /// Files and directories open on all channels together.
    handles: session::Handles,
    tasks: JoinSet<()>,
    end: CancellationToken,
}

fn methods() -> MethodSet {
    MethodSet::from(&[MethodKind::PublicKey, MethodKind::Password][..])
}

fn again() -> Auth {
    Auth::Reject {
        // Without this, one wrong password would be the last the client may try.
        proceed_with_methods: Some(methods()),
        partial_success: false,
    }
}

/// The key in SSH wire format, if it is of a kind that is taken.
fn usable(key: &PublicKey) -> Option<Vec<u8>> {
    match key.algorithm() {
        Algorithm::Ed25519
        | Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256 | EcdsaCurve::NistP384,
        } => key.to_bytes().ok(),
        _ => None,
    }
}

impl Client {
    /// Takes in a client that the panel let in, if there is a place for it.
    fn welcome(&mut self, grant: access::Grant, asked: Moment) -> Auth {
        // As of when the panel was asked: what it answered may be from before a move.
        let Some(files) = self.node.files(grant.server) else {
            return again();
        };
        let files = files.as_of(asked);
        let Some(place) = Place::take(&self.pool, grant.server) else {
            tracing::debug!(server = %grant.server, "too many SFTP connections");
            // Why can only be said once authentication is through; see `auth_succeeded`.
            self.full = true;
            return Auth::Accept;
        };
        self.place = Some(place);
        tracing::info!(server = %grant.server, address = %self.address, "SFTP sign-in");
        let grant = Arc::new(grant);
        self.grant = Some(grant.clone());
        if let Some(signed_in) = self.signed_in.take() {
            let _ = signed_in.send(());
        }
        let renewing = access::keep(self.node.clone(), grant);
        let end = self.end.clone();
        self.files = Some(files.clone());
        self.tasks.spawn(async move {
            // A server that is packed to be moved ends its sessions, whose rights to
            // write may be older than the move.
            tokio::select! {
                () = renewing => {}
                () = files.fenced() => {}
            }
            end.cancel();
        });
        Auth::Accept
    }
}

impl server::Handler for Client {
    type Error = russh::Error;

    async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
        Ok(again())
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.passwords += 1;
        if self.passwords > PASSWORDS_PER_CONNECTION {
            return Err(russh::Error::Disconnect);
        }
        if user.len() > MAX_USERNAME || password.len() > MAX_PASSWORD {
            return Ok(again());
        }
        let secret = access::Secret::Password(password);
        let asked = Moment::now();
        match access::sign_in(&self.node, user, secret, self.address).await {
            Some(grant) => Ok(self.welcome(grant, asked)),
            None => Ok(again()),
        }
    }

    /// Asked before a signature is looked at. Saying yes signs nobody in.
    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        self.keys += 1;
        // russh does not count the offers it is told would do, so they end here.
        if self.keys > KEYS_PER_CONNECTION {
            return Err(russh::Error::Disconnect);
        }
        let Some(key) = usable(offer.public_key).filter(|_| user.len() <= MAX_USERNAME) else {
            return Ok(again());
        };
        if access::would_take(&self.node, user, key, self.address).await {
            Ok(Auth::Accept)
        } else {
            Ok(again())
        }
    }

    /// Called once russh has verified the client's signature.
    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let Some(key) = usable(key.public_key).filter(|_| user.len() <= MAX_USERNAME) else {
            return Ok(again());
        };
        let secret = access::Secret::ProvedKey(key);
        let asked = Moment::now();
        match access::sign_in(&self.node, user, secret, self.address).await {
            Some(grant) => Ok(self.welcome(grant, asked)),
            None => Ok(again()),
        }
    }

    async fn auth_succeeded(&mut self, session: &mut Session) -> Result<(), Self::Error> {
        if self.full {
            let why = "Too many SFTP connections; try again later";
            session.disconnect(Disconnect::TooManyConnections, why, "en")?;
        }
        Ok(())
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.remove(&channel);
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let served = self.grant.clone().zip(self.files.clone());
        let Some((grant, files)) = served.filter(|_| name == "sftp") else {
            return session.channel_failure(channel);
        };
        let Some(open) = self.channels.remove(&channel) else {
            return session.channel_failure(channel);
        };
        session.channel_success(channel)?;
        // A client may open and close channels for as long as it likes.
        while self.tasks.try_join_next().is_some() {}
        self.tasks.spawn(session::serve(
            open.into_stream(),
            files,
            grant,
            self.handles.clone(),
        ));
        Ok(())
    }

    // Everything else a session channel can ask for is refused. Forwarding and other kinds
    // of channel are refused by russh's defaults.

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        _data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        _name: &str,
        _value: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn x11_request(
        &mut self,
        channel: ChannelId,
        _single_connection: bool,
        _protocol: &str,
        _cookie: &str,
        _screen: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use super::source;

    #[test]
    fn a_network_of_ipv6_and_a_mapped_address_count_as_one() {
        let of = |text: &str| source(text.parse::<IpAddr>().expect("address"));
        assert_eq!(
            of("2001:db8:1:2::1"),
            of("2001:db8:1:2:ffff:ffff:ffff:ffff")
        );
        assert_ne!(of("2001:db8:1:2::1"), of("2001:db8:1:3::1"));
        assert_eq!(of("::ffff:192.0.2.1"), of("192.0.2.1"));
        assert_ne!(of("::ffff:192.0.2.1"), of("::ffff:192.0.2.2"));
    }
}
