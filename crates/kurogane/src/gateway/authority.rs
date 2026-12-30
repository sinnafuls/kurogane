//! The panel's own certificate authority for nodes, kept in the data directory.

use std::{
    fs,
    io::{self, Write},
    path::Path,
    sync::Arc,
};

use anyhow::{Context, anyhow, bail};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, PublicKeyData, SerialNumber,
};
use rustls::{
    RootCertStore, ServerConfig,
    crypto::{CryptoProvider, ring},
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    server::WebPkiClientVerifier,
    sign::CertifiedKey,
};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

/// The name in the panel's certificate, which nodes check whatever address they dialled.
pub const SERVER_NAME: &str = "panel.kurogane.internal";

const DIRECTORY: &str = "node-ca";
const CERTIFICATE_FILE: &str = "ca.crt.pem";
const KEY_FILE: &str = "ca.key.pem";

const AUTHORITY_LIFE: Duration = Duration::days(20 * 365);
/// Long, because a node is cut off by revoking it, not by waiting.
const LEAF_LIFE: Duration = Duration::days(10 * 365);

pub struct Authority {
    certificate: CertificateDer<'static>,
    issuer: Issuer<'static, KeyPair>,
}

impl Authority {
    /// Reads the authority below `data_dir`, making it first if there is none. One that is
    /// there but damaged is an error: replacing it would cut off every node.
    pub fn load_or_create(data_dir: &Path) -> anyhow::Result<Self> {
        let directory = data_dir.join(DIRECTORY);
        let exists = directory
            .try_exists()
            .with_context(|| format!("could not look for {}", directory.display()))?;
        if !exists {
            create(data_dir, &directory).with_context(|| {
                format!(
                    "could not make the node certificate authority in {}",
                    directory.display()
                )
            })?;
        }
        load(&directory).with_context(|| {
            format!(
                "the node certificate authority in {} is incomplete or damaged; restore it from a \
                 backup, or remove that directory to make a new one, after which every node has \
                 to enrol again",
                directory.display()
            )
        })
    }

    /// The SHA-256 of the authority's certificate, which tokens carry.
    #[must_use]
    pub fn fingerprint(&self) -> [u8; 32] {
        fingerprint(&self.certificate)
    }

    /// TLS 1.3 with a fresh server certificate. A client certificate is optional, because
    /// enrolling has none, but one that this authority did not sign is refused.
    pub fn server_config(&self) -> anyhow::Result<ServerConfig> {
        let key = KeyPair::generate()?;
        let mut params = leaf(SERVER_NAME, ExtendedKeyUsagePurpose::ServerAuth)?;
        params.subject_alt_names = CertificateParams::new([SERVER_NAME.into()])?.subject_alt_names;
        let certificate = params.signed_by(&key, &self.issuer)?;

        let mut roots = RootCertStore::empty();
        roots.add(self.certificate.clone())?;
        let provider = Arc::new(provider());
        let clients =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                .allow_unauthenticated()
                .build()?;
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(clients)
            .with_single_cert(
                // The authority goes along, so that a new node can check it against its token.
                vec![certificate.der().clone(), self.certificate.clone()],
                PrivateKeyDer::try_from(key.serialize_der()).map_err(|error| anyhow!(error))?,
            )?;
        config.alpn_protocols = vec![b"h2".to_vec()];
        Ok(config)
    }

    /// A client certificate for a node. Only the public key comes from the node.
    pub fn node_certificate(
        &self,
        node_id: Uuid,
        public_key: &impl PublicKeyData,
    ) -> anyhow::Result<CertificateDer<'static>> {
        let params = leaf(&node_id.to_string(), ExtendedKeyUsagePurpose::ClientAuth)?;
        Ok(params.signed_by(public_key, &self.issuer)?.into())
    }
}

/// The provider the whole workspace is built with.
// shortcut: no post-quantum key exchange; upgrade when the workspace moves to aws-lc-rs.
#[expect(
    deprecated,
    reason = "rustls deprecates ring, which the workspace uses"
)]
pub(crate) fn provider() -> CryptoProvider {
    ring::default_provider()
}

#[must_use]
pub fn fingerprint(certificate: &[u8]) -> [u8; 32] {
    Sha256::digest(certificate).into()
}

fn params(name: &str, life: Duration) -> anyhow::Result<CertificateParams> {
    let mut serial = [0; 16];
    getrandom::fill(&mut serial).map_err(|error| anyhow!("no random numbers: {error}"))?;
    // A serial number is a positive integer.
    serial[0] &= 0x7f;

    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, name);
    params.serial_number = Some(SerialNumber::from_slice(&serial));
    // A day early, for nodes whose clock is behind.
    params.not_before = OffsetDateTime::now_utc() - Duration::DAY;
    params.not_after = OffsetDateTime::now_utc() + life;
    Ok(params)
}

fn leaf(name: &str, usage: ExtendedKeyUsagePurpose) -> anyhow::Result<CertificateParams> {
    let mut params = params(name, LEAF_LIFE)?;
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![usage];
    params.use_authority_key_identifier_extension = true;
    Ok(params)
}

/// Writes both files somewhere else and moves them into place together, so that there is
/// never half an authority.
fn create(data_dir: &Path, directory: &Path) -> anyhow::Result<()> {
    let mut params = params("Kurogane node authority", AUTHORITY_LIFE)?;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let key = KeyPair::generate()?;
    let certificate = params.self_signed(&key)?;

    private_directory(data_dir, true)?;
    let staging = data_dir.join(format!(".{DIRECTORY}-{}", Uuid::now_v7()));
    private_directory(&staging, false)?;
    let moved = private_file(&staging.join(KEY_FILE), &key.serialize_pem())
        .and_then(|()| private_file(&staging.join(CERTIFICATE_FILE), &certificate.pem()))
        .and_then(|()| sync_directory(&staging))
        .and_then(|()| fs::rename(&staging, directory));
    if let Err(error) = moved {
        // Best effort: the error that matters is the one above.
        let _ = fs::remove_dir_all(&staging);
        // Another panel process may have made one first, which is then the one to use.
        if directory.join(CERTIFICATE_FILE).exists() {
            return Ok(());
        }
        return Err(error.into());
    }
    sync_directory(data_dir)?;
    tracing::info!(directory = %directory.display(), "made the node certificate authority");
    Ok(())
}

fn load(directory: &Path) -> anyhow::Result<Authority> {
    keep_private(directory, 0o700)?;
    let read = |name: &str| {
        let path = directory.join(name);
        keep_private(&path, 0o600)?;
        fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))
    };
    let certificate = CertificateDer::from_pem_slice(read(CERTIFICATE_FILE)?.as_bytes())
        .map_err(|error| anyhow!("{CERTIFICATE_FILE} is not a certificate: {error}"))?;
    let key_pem = read(KEY_FILE)?;
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|error| anyhow!("{KEY_FILE} is not a private key: {error}"))?;
    if CertifiedKey::from_der(vec![certificate.clone()], key, &provider()).is_err() {
        bail!("{CERTIFICATE_FILE} and {KEY_FILE} do not belong together");
    }
    let issuer = Issuer::from_ca_cert_der(&certificate, KeyPair::from_pem(&key_pem)?)?;
    Ok(Authority {
        certificate,
        issuer,
    })
}

fn private_directory(path: &Path, parents: bool) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(parents);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

fn private_file(path: &Path, contents: &str) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()
}

/// Takes access away from others, as after a restore that widened it.
#[cfg(unix)]
fn keep_private(path: &Path, mode: u32) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let found = fs::metadata(path)
        .with_context(|| format!("could not read {}", path.display()))?
        .permissions()
        .mode();
    if found & 0o077 != 0 {
        tracing::warn!(path = %path.display(), "others could read this; taking that away");
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .with_context(|| format!("could not protect {}", path.display()))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn keep_private(_path: &Path, _mode: u32) -> anyhow::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{Authority, CERTIFICATE_FILE, DIRECTORY, KEY_FILE};

    #[test]
    fn the_authority_is_kept_and_never_silently_replaced() {
        let data = tempfile::tempdir().expect("directory");
        let data_dir = data.path().join("data");
        let first = Authority::load_or_create(&data_dir).expect("made");
        let again = Authority::load_or_create(&data_dir).expect("loaded");
        assert_eq!(first.fingerprint(), again.fingerprint());
        let directory = data_dir.join(DIRECTORY);
        let key = directory.join(KEY_FILE);
        let certificate = directory.join(CERTIFICATE_FILE);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &std::path::Path| {
                fs::metadata(path).expect("metadata").permissions().mode() & 0o777
            };
            assert_eq!(mode(&data_dir), 0o700);
            assert_eq!(mode(&directory), 0o700);
            assert_eq!(mode(&key), 0o600);
            assert_eq!(mode(&certificate), 0o600);
        }

        let other = tempfile::tempdir().expect("directory");
        Authority::load_or_create(other.path()).expect("made");
        let other_key = fs::read(other.path().join(DIRECTORY).join(KEY_FILE)).expect("key");
        let good_key = fs::read(&key).expect("key");
        let good_certificate = fs::read(&certificate).expect("certificate");
        let refused = || {
            let error = Authority::load_or_create(&data_dir).err().expect("refused");
            assert!(format!("{error:#}").contains("incomplete or damaged"));
        };

        fs::write(&key, other_key).expect("write");
        refused();
        fs::write(&key, &good_key[..good_key.len() / 2]).expect("write");
        refused();
        fs::remove_file(&key).expect("remove");
        refused();
        assert!(!key.exists(), "nothing was made again");
        fs::write(&key, &good_key).expect("write");
        fs::write(&certificate, &good_certificate[..100]).expect("write");
        refused();
        fs::remove_file(&certificate).expect("remove");
        fs::remove_file(&key).expect("remove");
        refused();
        assert!(!certificate.exists());
    }
}
