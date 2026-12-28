//! The SFTP server: SSH with a password that only the panel can check, and the `sftp`
//! subsystem and nothing else. Every client is hostile.

mod access;
mod session;
mod wire;

use std::{
    borrow::Cow,
    collections::HashMap,
    fs,
    io::Write as _,
    net::{IpAddr, SocketAddr},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use anyhow::Context as _;
use kurogane_proto::v1::SftpServer;
use russh::{
    Channel, ChannelId, MethodKind, MethodSet, Pty, SshId,
    keys::{
        HashAlg, PrivateKey,
        ssh_key::{LineEnding, private::Ed25519Keypair},
    },
    server::{self, Auth, ChannelOpenHandle, Msg, Session},
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore, oneshot},
    task::JoinSet,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::node::Node;

const HOST_KEY: &str = "sftp_host_key";
const RETRY: Duration = Duration::from_secs(10);
const CONNECTIONS: usize = 128;
const NOT_SIGNED_IN_PER_ADDRESS: usize = 10;
const SIGN_IN_TIME: Duration = Duration::from_secs(30);
const PASSWORDS_PER_CONNECTION: u32 = 6;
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
    config.methods = MethodSet::from(&[MethodKind::Password][..]);
    config.keys = vec![key];
    // One more than the passwords: clients first ask which methods there are.
    config.max_auth_attempts = PASSWORDS_PER_CONNECTION as usize + 1;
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
            tracing::error!(%address, %error, "there is no SFTP until the port is free");
            let node = node.clone();
            tokio::spawn(async move {
                loop {
                    sleep(RETRY).await;
                    let Ok(listener) = TcpListener::bind(address).await else {
                        continue;
                    };
                    tracing::info!(%address, "listening for SFTP");
                    node.shared().offer_sftp(offer);
                    accept(node, listener, config).await;
                    return;
                }
            });
        }
    }
}

/// Connections that have not signed in, by address.
type Waiting = Arc<Mutex<HashMap<IpAddr, usize>>>;

/// One connection's place among those of its address that have not signed in.
struct Place {
    waiting: Waiting,
    address: IpAddr,
}

impl Place {
    fn take(waiting: &Waiting, address: IpAddr) -> Option<Self> {
        let mut counts = waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let count = counts.entry(address).or_default();
        if *count >= NOT_SIGNED_IN_PER_ADDRESS {
            return None;
        }
        *count += 1;
        Some(Self {
            waiting: waiting.clone(),
            address,
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut counts = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = counts.get_mut(&self.address) {
            *count -= 1;
            if *count == 0 {
                counts.remove(&self.address);
            }
        }
    }
}

async fn accept(node: Arc<Node>, listener: TcpListener, config: Arc<server::Config>) {
    let open = Arc::new(Semaphore::new(CONNECTIONS));
    let waiting = Waiting::default();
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
        let Ok(permit) = open.clone().try_acquire_owned() else {
            tracing::debug!(%address, "too many SFTP connections");
            continue;
        };
        let Some(place) = Place::take(&waiting, address) else {
            tracing::debug!(%address, "too many SFTP connections that have not signed in");
            continue;
        };
        connections.spawn(connection(
            node.clone(),
            config.clone(),
            stream,
            peer,
            permit,
            place,
        ));
    }
}

async fn connection(
    node: Arc<Node>,
    config: Arc<server::Config>,
    stream: TcpStream,
    peer: SocketAddr,
    _permit: OwnedSemaphorePermit,
    place: Place,
) {
    let end = CancellationToken::new();
    let (signed_in, mut signing_in) = oneshot::channel();
    let client = Client {
        node,
        address: peer.ip().to_canonical(),
        passwords: 0,
        signed_in: Some(signed_in),
        grant: None,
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
    signed_in: Option<oneshot::Sender<()>>,
    grant: Option<Arc<access::Grant>>,
    /// Session channels that have not asked for anything yet.
    channels: HashMap<ChannelId, Channel<Msg>>,
    /// Files and directories open on all channels together.
    handles: session::Handles,
    tasks: JoinSet<()>,
    end: CancellationToken,
}

fn again() -> Auth {
    Auth::Reject {
        // Without this, one wrong password would be the last the client may try.
        proceed_with_methods: Some(MethodSet::from(&[MethodKind::Password][..])),
        partial_success: false,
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
        let Some(grant) = access::sign_in(&self.node, user, password, self.address).await else {
            return Ok(again());
        };
        tracing::info!(server = %grant.server, address = %self.address, "SFTP sign-in");
        let grant = Arc::new(grant);
        self.grant = Some(grant.clone());
        if let Some(signed_in) = self.signed_in.take() {
            let _ = signed_in.send(());
        }
        let renewing = access::keep(self.node.clone(), grant);
        let end = self.end.clone();
        self.tasks.spawn(async move {
            renewing.await;
            end.cancel();
        });
        Ok(Auth::Accept)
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
        let Some(grant) = self.grant.clone().filter(|_| name == "sftp") else {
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
            self.node.clone(),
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
