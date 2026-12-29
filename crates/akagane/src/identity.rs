//! The node's key and certificate: enrolment, and the TLS connection to the panel.

use std::{
    fs,
    io::{BufRead, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, bail};
use hyper_util::rt::TokioIo;
use kurogane_proto::v1::{EnrollRequest, node_gateway_client::NodeGatewayClient};
use rcgen::{CertificateParams, KeyPair};
use rustls::{
    ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::CryptoProvider,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tonic::transport::{Channel, Endpoint, Uri};

use crate::config::Settings;

/// The name the panel's certificate is made for, whatever address was dialled.
const PANEL_NAME: &str = "panel.kurogane.internal";

pub struct Identity {
    pub panel: String,
    key: Vec<u8>,
    certificate: Vec<u8>,
    authority: Vec<u8>,
}

/// Where the whole identity is kept, so that it is replaced in one step or not at all.
const IDENTITY: &str = "identity";
/// Where the next one is put together. It holds the key before the token is sent.
const PENDING: &str = ".identity.new";
/// What enrolment stored before the identity was one file.
const EARLIER: [&str; 4] = ["panel", "node.key", "node.crt", "ca.crt"];
/// What tells that a directory is the daemon's own.
const OURS: [&str; 5] = [IDENTITY, "node.key", "lock", "state.db", "servers"];

#[derive(Serialize, Deserialize)]
struct Saved {
    panel: String,
    key: Vec<u8>,
    certificate: Vec<u8>,
    authority: Vec<u8>,
}

pub fn sync_dir(dir: &Path) -> std::io::Result<()> {
    fs::File::open(dir)?.sync_all()
}

/// Makes the directory, or closes it to others if it is the daemon's.
pub fn create_data_dir(dir: &Path) -> anyhow::Result<()> {
    let existed = dir.exists();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("could not create {}", dir.display()))?;
    if !existed {
        if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
            sync_dir(parent)?;
        }
        return Ok(());
    }
    let data = fs::metadata(dir)?;
    if data.mode() & 0o077 == 0 {
        return Ok(());
    }
    // Owned by this process, and the daemon's: a mistyped --data-dir such as /var/lib must
    // not be closed to the rest of the machine.
    let owned = data.uid() == fs::metadata("/proc/self")?.uid();
    let used = OURS.iter().any(|name| dir.join(name).exists());
    if !owned || !(used || fs::read_dir(dir)?.next().is_none()) {
        bail!(
            "others can get into {}, where keys are kept; run `chmod 700` on it, or choose \
             another directory with --data-dir",
            dir.display()
        );
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("could not close {} to others", dir.display()))
}

/// Writes the next identity, readable by the daemon's user only, and waits for the disk.
fn prepare(dir: &Path, identity: &Saved) -> anyhow::Result<()> {
    let temporary = dir.join(PENDING);
    match fs::remove_file(&temporary) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(&serde_json::to_vec(identity)?)?;
    file.sync_all()?;
    sync_dir(dir)?;
    Ok(())
}

/// Puts the prepared identity in the place of the old one.
fn switch(dir: &Path) -> anyhow::Result<()> {
    fs::rename(dir.join(PENDING), dir.join(IDENTITY))?;
    sync_dir(dir)?;
    for name in EARLIER {
        match fs::remove_file(dir.join(name)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!(name, %error, "could not remove a file of the old identity");
            }
            _ => {}
        }
    }
    Ok(())
}

fn read(dir: &Path) -> anyhow::Result<Saved> {
    let file = |name: &str| {
        fs::read(dir.join(name)).with_context(|| {
            format!(
                "could not read {name} in {}; enrol this node first",
                dir.display()
            )
        })
    };
    match fs::read(dir.join(IDENTITY)) {
        Ok(content) => serde_json::from_slice(&content)
            .with_context(|| format!("{IDENTITY} in {} is damaged", dir.display())),
        // As enrolled before.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Saved {
            panel: String::from_utf8(file("panel")?)?,
            key: file("node.key")?,
            certificate: file("node.crt")?,
            authority: file("ca.crt")?,
        }),
        Err(error) => {
            Err(error).with_context(|| format!("could not read {IDENTITY} in {}", dir.display()))
        }
    }
}

pub fn load(settings: &Settings) -> anyhow::Result<Identity> {
    let saved = read(&settings.data_dir)?;
    Ok(Identity {
        panel: saved.panel.trim().to_owned(),
        key: saved.key,
        certificate: saved.certificate,
        authority: saved.authority,
    })
}

/// The fingerprint in `kgn_<secret>_<fingerprint>`.
fn fingerprint_of(token: &str) -> Option<[u8; 32]> {
    let (secret, fingerprint) = token.strip_prefix("kgn_")?.split_once('_')?;
    let hex = |text: &str| {
        text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    if !hex(secret) || !hex(fingerprint) {
        return None;
    }
    let mut out = [0; 32];
    for (byte, pair) in out.iter_mut().zip(fingerprint.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

// rustls deprecates ring for lacking post-quantum key exchange. It is the workspace's provider.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn webpki(authority: CertificateDer<'static>) -> Result<Arc<WebPkiServerVerifier>, rustls::Error> {
    let mut roots = RootCertStore::empty();
    roots.add(authority)?;
    WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider())
        .build()
        .map_err(|e| rustls::Error::General(e.to_string()))
}

/// Trusts only a chain that ends in the authority with this fingerprint, which is all a node
/// knows about its panel before it has enrolled.
#[derive(Debug)]
struct Pinned {
    fingerprint: [u8; 32],
    authority: Mutex<Option<CertificateDer<'static>>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let refused = |text: &str| rustls::Error::General(text.to_owned());
        let authority = intermediates
            .last()
            .ok_or_else(|| refused("the panel sent no authority certificate"))?;
        if Sha256::digest(authority.as_ref())[..] != self.fingerprint {
            return Err(refused(
                "the panel's authority does not match the token's fingerprint",
            ));
        }
        let authority = authority.clone().into_owned();
        let verified = webpki(authority.clone())?.verify_server_cert(
            end_entity,
            &intermediates[..intermediates.len() - 1],
            server_name,
            ocsp_response,
            now,
        )?;
        if let Ok(mut slot) = self.authority.lock() {
            *slot = Some(authority);
        }
        Ok(verified)
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.3 only".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn builder() -> Result<rustls::ConfigBuilder<ClientConfig, rustls::WantsVerifier>, rustls::Error> {
    ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
}

/// A gRPC channel to `address` whose TLS is set up by `tls`.
async fn channel(address: &str, mut tls: ClientConfig) -> anyhow::Result<Channel> {
    tls.alpn_protocols = vec![b"h2".to_vec()];
    let connector = tokio_rustls::TlsConnector::from(Arc::new(tls));
    let address = address.to_owned();
    let endpoint = Endpoint::from_static("http://panel.kurogane.internal")
        .connect_timeout(Duration::from_secs(15))
        .http2_keep_alive_interval(Duration::from_secs(20))
        .keep_alive_timeout(Duration::from_secs(20))
        .keep_alive_while_idle(true);
    let channel = endpoint
        .connect_with_connector(tower::service_fn(move |_: Uri| {
            let connector = connector.clone();
            let address = address.clone();
            async move {
                let tcp = TcpStream::connect(&address).await?;
                tcp.set_nodelay(true)?;
                let name = ServerName::try_from(PANEL_NAME).map_err(std::io::Error::other)?;
                Ok::<_, std::io::Error>(TokioIo::new(connector.connect(name, tcp).await?))
            }
        }))
        .await?;
    Ok(channel)
}

impl Identity {
    /// The connection an enrolled node makes, with its client certificate.
    pub async fn connect(&self, panel: &str) -> anyhow::Result<Channel> {
        let tls = builder()?
            .with_webpki_verifier(webpki(CertificateDer::from(self.authority.clone()))?)
            .with_client_auth_cert(
                vec![CertificateDer::from(self.certificate.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone())),
            )?;
        channel(panel, tls).await
    }
}

pub async fn enroll(settings: &Settings, panel: &str, token_stdin: bool) -> anyhow::Result<()> {
    if !token_stdin {
        bail!("give the token on standard input with --token-stdin");
    }
    let mut token = String::new();
    std::io::stdin().lock().read_line(&mut token)?;
    let token = token.trim().to_owned();
    let Some(fingerprint) = fingerprint_of(&token) else {
        bail!("that is not an enrolment token; it looks like kgn_<secret>_<fingerprint>");
    };
    create_data_dir(&settings.data_dir)?;

    let key = KeyPair::generate()?;
    let request = CertificateParams::default().serialize_request(&key)?;
    let pinned = Arc::new(Pinned {
        fingerprint,
        authority: Mutex::new(None),
        provider: provider(),
    });
    let tls = builder()?
        .dangerous()
        .with_custom_certificate_verifier(pinned.clone())
        .with_no_client_auth();
    // The handshake, and with it every check of the panel, ends before the token is sent.
    let channel = channel(panel, tls)
        .await
        .with_context(|| format!("could not make a trusted connection to {panel}"))?;
    let dir = &settings.data_dir;
    let mut next = Saved {
        panel: panel.to_owned(),
        key: key.serialize_der(),
        certificate: Vec::new(),
        authority: Vec::new(),
    };
    // Before the token is spent, so that a disk that cannot take the key is found out first.
    prepare(dir, &next).context("could not store the node's key")?;
    let response = NodeGatewayClient::new(channel)
        .enroll(EnrollRequest {
            token,
            certificate_request: request.der().to_vec(),
        })
        .await
        .map_err(|status| anyhow::anyhow!("the panel refused: {}", status.message()))?
        .into_inner();
    let authority = pinned
        .authority
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .context("the panel's authority certificate was not seen")?;

    next.certificate = response.certificate;
    next.authority = authority.to_vec();
    prepare(dir, &next)?;
    switch(dir)?;
    tracing::info!(node_id = ?response.node_id, "enrolled");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use super::{Saved, create_data_dir, fingerprint_of, prepare, read, switch};

    fn mode(path: &std::path::Path) -> u32 {
        fs::metadata(path).expect("metadata").permissions().mode() & 0o777
    }

    #[test]
    fn a_crash_leaves_the_old_identity_or_the_new_one() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path();
        // As enrolled before the identity was one file.
        for (name, content) in [
            ("panel", "old:1\n"),
            ("node.key", "k"),
            ("node.crt", "c"),
            ("ca.crt", "a"),
        ] {
            fs::write(dir.join(name), content).expect("write");
        }
        let certificate = |expected: &[u8]| {
            let found = read(dir).expect("loads");
            assert_eq!(found.certificate, expected);
        };
        certificate(b"c");
        let mut next = Saved {
            panel: "new:2".into(),
            key: b"K".to_vec(),
            certificate: Vec::new(),
            authority: Vec::new(),
        };
        // The key waits for its certificate, and later the whole set for the switch.
        prepare(dir, &next).expect("key");
        certificate(b"c");
        next.certificate = b"C".to_vec();
        prepare(dir, &next).expect("all");
        certificate(b"c");
        assert_eq!(mode(&dir.join(super::PENDING)), 0o600);
        switch(dir).expect("switched");
        certificate(b"C");
        assert_eq!(read(dir).expect("loads").key, b"K");
        assert!(!dir.join("node.key").exists(), "the old key stays");
    }

    #[test]
    fn an_open_data_directory_is_closed_only_if_it_is_ours() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path().join("data");
        fs::create_dir(&dir).expect("mkdir");
        let open = || fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).expect("chmod");
        open();
        create_data_dir(&dir).expect("empty");
        assert_eq!(mode(&dir), 0o700);
        fs::write(dir.join("something"), "").expect("write");
        open();
        assert!(create_data_dir(&dir).is_err_and(|e| e.to_string().contains("chmod 700")));
        assert_eq!(mode(&dir), 0o755);
        fs::write(dir.join("state.db"), "").expect("write");
        create_data_dir(&dir).expect("ours");
        assert_eq!(mode(&dir), 0o700);
    }

    #[test]
    fn only_well_formed_tokens_are_read() {
        let secret = "a".repeat(64);
        let token = format!("kgn_{secret}_{}", "0f".repeat(32));
        assert_eq!(fingerprint_of(&token), Some([0x0f; 32]));
        for bad in [
            format!("kgn_{secret}"),
            format!("kgn_{secret}_{}", "0F".repeat(32)),
            format!("kgn_{secret}_{}", "é".repeat(32)),
            format!("kga_{secret}_{secret}"),
        ] {
            assert_eq!(fingerprint_of(&bad), None, "{bad}");
        }
    }
}
