//! The client for S3-compatible storage. It takes nothing from the environment, follows no
//! redirect, and for a person's own storage connects to public addresses only.

use std::{
    net::IpAddr,
    pin::Pin,
    sync::LazyLock,
    task::{Context, Poll},
    time::Duration,
};

use aws_sdk_s3::{
    Client,
    config::{
        BehaviorVersion, ConfigBag, Credentials, Intercept, Region, RequestChecksumCalculation,
        ResponseChecksumValidation, RuntimeComponents, SharedHttpClient,
        interceptors::BeforeDeserializationInterceptorContextMut, retry::RetryConfig,
        timeout::TimeoutConfig,
    },
    error::{BoxError, DisplayErrorContext, ProvideErrorMetadata, SdkError},
    presigning::PresigningConfig,
    primitives::{ByteStream, SdkBody},
    types::{CompletedMultipartUpload, CompletedPart},
};
use aws_smithy_http_client::{
    Builder,
    tls::{Provider, rustls_provider::CryptoMode},
};
use aws_smithy_runtime_api::client::{
    dns::{DnsFuture, ResolveDns, ResolveDnsError},
    orchestrator::Metadata,
};
use hyper::body::{Body, Bytes, Frame};
use kurogane_core::address::is_public;
use kurogane_db::backups::StorageRow;
use url::{Host, Url};
use uuid::Uuid;

use crate::AppState;

/// How long a signed address is good for.
const SIGNED_FOR: Duration = Duration::from_secs(60 * 60);
const CONNECT: Duration = Duration::from_secs(5);
/// For everything a check does, while someone waits for it.
const CHECK_TIME: Duration = Duration::from_secs(20);
/// When a check that nobody waits for any more is given up.
const CHECK_AT_MOST: Duration = Duration::from_secs(60);
/// Putting thousands of parts together takes the storage a while.
const ATTEMPT: Duration = Duration::from_secs(5 * 60);
/// No answer but an object is ever this long. Whoever runs the storage may be hostile.
const MOST_ANSWER_BYTES: usize = 4 * 1024 * 1024;
const NOT_PUBLIC: &str = "not a public address";

/// Looks a name up, and gives back only addresses that may be connected to: the connector
/// tries those and no others.
#[derive(Clone, Debug)]
struct Resolver {
    private_allowed: bool,
}

impl ResolveDns for Resolver {
    fn resolve_dns<'a>(&'a self, name: &'a str) -> DnsFuture<'a> {
        DnsFuture::new(async move {
            let found: Vec<IpAddr> = tokio::net::lookup_host((name, 0))
                .await
                .map_err(ResolveDnsError::new)?
                .map(|address| address.ip())
                .collect();
            let allowed: Vec<IpAddr> = found
                .iter()
                .copied()
                .filter(|address| self.private_allowed || is_public(*address))
                .collect();
            if allowed.is_empty() && !found.is_empty() {
                return Err(ResolveDnsError::new(NOT_PUBLIC));
            }
            Ok(allowed)
        })
    }
}

fn http_client(private_allowed: bool) -> SharedHttpClient {
    Builder::new()
        .tls_provider(Provider::Rustls(CryptoMode::Ring))
        .build_with_resolver(Resolver { private_allowed })
}

/// Apart, so that no connection made for the panel's storage is used for a person's.
static ANY: LazyLock<SharedHttpClient> = LazyLock::new(|| http_client(true));
static PUBLIC: LazyLock<SharedHttpClient> = LazyLock::new(|| http_client(false));

/// A body that fails once it is longer than it may be.
struct Limited {
    body: Pin<Box<SdkBody>>,
    left: usize,
}

impl Body for Limited {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        let next = self.body.as_mut().poll_frame(context);
        if let Poll::Ready(Some(Ok(frame))) = &next
            && let Some(data) = frame.data_ref()
        {
            match self.left.checked_sub(data.len()) {
                Some(left) => self.left = left,
                None => return Poll::Ready(Some(Err("the storage's answer is too long".into()))),
            }
        }
        next
    }
}

/// Cuts off answers that would otherwise be read into memory whole.
#[derive(Debug)]
struct ShortAnswers;

impl Intercept for ShortAnswers {
    fn name(&self) -> &'static str {
        "ShortAnswers"
    }

    fn modify_before_deserialization(
        &self,
        context: &mut BeforeDeserializationInterceptorContextMut<'_>,
        _: &RuntimeComponents,
        config: &mut ConfigBag,
    ) -> Result<(), BoxError> {
        // An object's own bytes are read piece by piece by whoever asked for them.
        let object = context.response().status().is_success()
            && config
                .load::<Metadata>()
                .is_some_and(|call| call.name() == "GetObject");
        if !object {
            let body = context.response_mut().body_mut();
            let whole = std::mem::replace(body, SdkBody::taken());
            *body = SdkBody::from_body_1_x(Limited {
                body: Box::pin(whole),
                left: MOST_ANSWER_BYTES,
            });
        }
        Ok(())
    }
}

/// What is wrong with some storage, for people to read. It never holds a key or an address
/// that was signed.
#[derive(Debug)]
pub(crate) struct Fault {
    /// The setting it comes from, when it can be told.
    pub field: Option<&'static str>,
    pub say: String,
    /// The object, upload or bucket is not there.
    gone: bool,
}

impl Fault {
    fn new(field: Option<&'static str>, say: impl Into<String>) -> Self {
        Self {
            field,
            say: say.into(),
            gone: false,
        }
    }

    fn from_sdk<E>(error: &SdkError<E>) -> Self
    where
        E: ProvideErrorMetadata + std::error::Error + 'static,
    {
        let status = error.raw_response().map(|raw| raw.status().as_u16());
        let Some(status) = status else {
            let say = if DisplayErrorContext(error).to_string().contains(NOT_PUBLIC) {
                "This leads to a private or special address."
            } else if matches!(error, SdkError::TimeoutError(_)) {
                "The storage did not answer in time."
            } else {
                "The storage could not be reached over a trusted connection."
            };
            return Self::new(Some("endpoint"), say);
        };
        // Whatever answers may say anything, so only what looks like a code is repeated.
        let code: String = error
            .as_service_error()
            .and_then(ProvideErrorMetadata::code)
            .unwrap_or_default()
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(64)
            .collect();
        let (field, say) = match (code.as_str(), status) {
            ("NoSuchBucket" | "InvalidBucketName", _) => ("bucket", "There is no such bucket."),
            ("InvalidAccessKeyId", _) => ("access_key_id", "The storage does not know this key."),
            ("SignatureDoesNotMatch", _) => {
                ("secret_access_key", "The secret does not fit the key.")
            }
            (
                "AuthorizationHeaderMalformed"
                | "IllegalLocationConstraintException"
                | "PermanentRedirect",
                _,
            )
            | (_, 301) => ("region", "The bucket is in another region."),
            ("AccessDenied", _) | (_, 401 | 403) => (
                "access_key_id",
                "This key may not read, write and delete objects in the bucket.",
            ),
            (_, 300..=399) => ("endpoint", "The storage answered with a redirect."),
            _ => {
                let what = if code.is_empty() {
                    status.to_string()
                } else {
                    code.clone()
                };
                return Self {
                    field: None,
                    say: format!("The storage refused this: {what}."),
                    gone: status == 404,
                };
            }
        };
        Self {
            gone: code == "NoSuchBucket",
            ..Self::new(Some(field), say)
        }
    }
}

/// `endpoint` as it is stored, or what is wrong with it. A person's has to be `https` and may
/// not name an address that is not public; an admin's may.
pub(crate) fn parse_endpoint(text: &str, private_allowed: bool) -> Result<String, &'static str> {
    const FORM: &str = "Use an address such as https://s3.example.com, without a path.";
    let url = Url::parse(text.trim()).map_err(|_| FORM)?;
    let https = url.scheme() == "https";
    if !https && !(private_allowed && url.scheme() == "http") {
        return Err("Use an https address.");
    }
    let plain = url.path() == "/"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    let host = url.host().filter(|_| plain && text.len() <= 255);
    // The connector asks no resolver about these.
    let literal = match host.ok_or(FORM)? {
        Host::Ipv4(address) => Some(IpAddr::V4(address)),
        Host::Ipv6(address) => Some(IpAddr::V6(address)),
        Host::Domain(_) => None,
    };
    if !private_allowed && literal.is_some_and(|address| !is_public(address)) {
        return Err("This is a private or special address.");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

#[derive(Clone)]
pub(crate) struct Storage {
    client: Client,
    bucket: String,
}

/// An object on its way out of the storage.
pub(crate) struct Object {
    pub size: Option<i64>,
    pub body: ByteStream,
}

impl Storage {
    /// Opens the stored secret. It is a fault when there is none any more.
    pub(crate) fn of(state: &AppState, row: &StorageRow) -> Result<Self, Fault> {
        let again = || {
            Fault::new(
                Some("secret_access_key"),
                format!(
                    "The secret key of the storage {:?} has to be entered again.",
                    row.name
                ),
            )
        };
        let sealed = row.secret_key.as_ref().ok_or_else(again)?;
        let secret = state
            .secret_key()
            .and_then(|key| key.open(row.id, sealed))
            .and_then(|secret| Ok(String::from_utf8(secret)?))
            .map_err(|error| {
                tracing::error!(storage_id = %row.id, %error, "could not open a storage key");
                again()
            })?;
        Self::with_secret(row, &secret)
    }

    pub(crate) fn with_secret(row: &StorageRow, secret: &str) -> Result<Self, Fault> {
        let private_allowed = row.owner_id.is_none();
        // Again, although it was checked before it was stored: nothing else looks at an
        // address that is not a name.
        let endpoint = parse_endpoint(&row.endpoint, private_allowed)
            .map_err(|say| Fault::new(Some("endpoint"), say))?;
        let http = if private_allowed { &*ANY } else { &*PUBLIC };
        let timeouts = TimeoutConfig::builder()
            .connect_timeout(CONNECT)
            .read_timeout(ATTEMPT)
            .operation_attempt_timeout(ATTEMPT)
            .build();
        let config = aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .http_client(http.clone())
            .endpoint_url(endpoint)
            .region(Region::new(row.region.clone()))
            .credentials_provider(Credentials::new(
                row.access_key_id.clone(),
                secret,
                None,
                None,
                "stored",
            ))
            .force_path_style(row.path_style)
            // Other makers' storage does not know the newer checksums.
            .request_checksum_calculation(RequestChecksumCalculation::WhenRequired)
            .response_checksum_validation(ResponseChecksumValidation::WhenRequired)
            .retry_config(RetryConfig::standard())
            .timeout_config(timeouts)
            .interceptor(ShortAnswers)
            .build();
        Ok(Self {
            client: Client::from_conf(config),
            bucket: row.bucket.clone(),
        })
    }

    /// Writes, reads and deletes a small object.
    pub(crate) async fn check(&self, prefix: &str) -> Result<(), Fault> {
        let (storage, prefix) = (self.clone(), prefix.to_owned());
        // In its own task, which also deletes the object when nobody waits for it any more.
        let tried = tokio::spawn(async move {
            tokio::time::timeout(CHECK_AT_MOST, storage.try_out(&prefix)).await
        });
        match tokio::time::timeout(CHECK_TIME, tried).await {
            Ok(Ok(Ok(tried))) => tried,
            Ok(Err(_)) => Err(Fault::new(None, "The panel could not try the storage out.")),
            Ok(Ok(Err(_))) | Err(_) => Err(Fault::new(
                Some("endpoint"),
                "The storage did not answer in time.",
            )),
        }
    }

    async fn try_out(&self, prefix: &str) -> Result<(), Fault> {
        let key = format!("{prefix}kurogane-check-{}", Uuid::now_v7());
        let wrote = b"Kurogane checks that this storage works.";
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(&key)
            .body(ByteStream::from_static(wrote))
            .send()
            .await
            .map_err(|error| Fault::from_sdk(&error))?;
        let read = self.read_back(&key, wrote).await;
        // Also when it could not be read.
        let deleted = self.delete(&key).await;
        read?;
        deleted
    }

    async fn read_back(&self, key: &str, wrote: &[u8]) -> Result<(), Fault> {
        let mut object = self.object(key).await?;
        let mut read = Vec::new();
        while read.len() <= wrote.len() {
            match object.body.next().await {
                Some(Ok(piece)) => {
                    let room = wrote.len() + 1 - read.len();
                    read.extend_from_slice(&piece[..piece.len().min(room)]);
                }
                Some(Err(_)) | None => break,
            }
        }
        if read == wrote {
            Ok(())
        } else {
            Err(Fault::new(
                None,
                "The storage did not give back what was written.",
            ))
        }
    }

    pub(crate) async fn object(&self, key: &str) -> Result<Object, Fault> {
        let got = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(|error| Fault::from_sdk(&error))?;
        Ok(Object {
            size: got.content_length,
            body: got.body,
        })
    }

    pub(crate) async fn begin_upload(&self, key: &str) -> Result<String, Fault> {
        self.client
            .create_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .content_type("application/gzip")
            .send()
            .await
            .map_err(|error| Fault::from_sdk(&error))?
            .upload_id
            .filter(|id| !id.is_empty())
            .ok_or_else(|| Fault::new(None, "The storage did not begin an upload."))
    }

    /// Puts the parts together and checks the size of the object. Also right when an earlier
    /// try got through and only its answer was lost.
    pub(crate) async fn complete_upload(
        &self,
        key: &str,
        upload_id: &str,
        etags: &[String],
        size: i64,
    ) -> Result<(), Fault> {
        let parts = (1..).zip(etags).map(|(number, etag)| {
            CompletedPart::builder()
                .part_number(number)
                .e_tag(etag)
                .build()
        });
        let done = self
            .client
            .complete_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .multipart_upload(
                CompletedMultipartUpload::builder()
                    .set_parts(Some(parts.collect()))
                    .build(),
            )
            .send()
            .await;
        let stored = self
            .client
            .head_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await;
        match (done, stored) {
            (_, Ok(object)) if object.content_length == Some(size) => Ok(()),
            (Err(error), _) => Err(Fault::from_sdk(&error)),
            (Ok(_), Err(error)) => Err(Fault::from_sdk(&error)),
            (Ok(_), Ok(_)) => Err(Fault::new(
                None,
                "The stored object does not have the size of the backup.",
            )),
        }
    }

    /// Removes an object. It is well when there is none.
    pub(crate) async fn delete(&self, key: &str) -> Result<(), Fault> {
        self.client
            .delete_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map(|_| ())
            .or_else(|error| gone_is_fine(Fault::from_sdk(&error)))
    }

    /// Discards every upload of this object: the one named, and any that was begun just before
    /// the panel stopped, which nothing else knows of.
    pub(crate) async fn abort_uploads(
        &self,
        key: &str,
        upload_id: Option<&str>,
    ) -> Result<(), Fault> {
        if let Some(id) = upload_id {
            self.abort(key, id).await?;
        }
        let found = match self
            .client
            .list_multipart_uploads()
            .bucket(&self.bucket)
            .prefix(key)
            .send()
            .await
        {
            Ok(found) => found,
            // Not all makers' storage can list them, and not every key may.
            Err(error)
                if error
                    .raw_response()
                    .is_some_and(|raw| matches!(raw.status().as_u16(), 400..=499 | 501)) =>
            {
                tracing::info!("storage does not list its uploads");
                return Ok(());
            }
            Err(error) => return Err(Fault::from_sdk(&error)),
        };
        for upload in found.uploads() {
            if let (Some(id), true) = (upload.upload_id(), upload.key() == Some(key)) {
                self.abort(key, id).await?;
            }
        }
        Ok(())
    }

    async fn abort(&self, key: &str, upload_id: &str) -> Result<(), Fault> {
        self.client
            .abort_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .send()
            .await
            .map(|_| ())
            .or_else(|error| gone_is_fine(Fault::from_sdk(&error)))
    }

    /// An address at which anyone may write this one part, for an hour.
    pub(crate) async fn part_url(
        &self,
        key: &str,
        upload_id: &str,
        part: i32,
    ) -> Result<String, Fault> {
        let signed = self
            .client
            .upload_part()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .part_number(part)
            .presigned(signed_for()?)
            .await
            .map_err(|_| not_signed())?;
        Ok(signed.uri().to_owned())
    }

    /// An address at which anyone may read this one object, for an hour.
    pub(crate) async fn object_url(&self, key: &str) -> Result<String, Fault> {
        let signed = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .presigned(signed_for()?)
            .await
            .map_err(|_| not_signed())?;
        Ok(signed.uri().to_owned())
    }
}

fn gone_is_fine(fault: Fault) -> Result<(), Fault> {
    if fault.gone { Ok(()) } else { Err(fault) }
}

fn signed_for() -> Result<PresigningConfig, Fault> {
    PresigningConfig::expires_in(SIGNED_FOR).map_err(|_| not_signed())
}

fn not_signed() -> Fault {
    Fault::new(None, "The panel could not sign an address.")
}

#[cfg(test)]
mod tests {
    use aws_smithy_runtime_api::client::dns::ResolveDns;
    use time::OffsetDateTime;
    use uuid::Uuid;

    use super::{Resolver, Storage, StorageRow, parse_endpoint};

    #[test]
    fn a_persons_endpoint_is_public_and_https() {
        for good in ["https://s3.example.com", "https://1.1.1.1:9000/"] {
            assert!(parse_endpoint(good, false).is_ok(), "{good}");
        }
        for bad in [
            "http://s3.example.com",
            "https://127.0.0.1",
            "https://0x7f.1",
            "https://2130706433",
            "https://[::1]:9000",
            "https://[::ffff:10.0.0.1]",
            "https://169.254.169.254",
        ] {
            assert!(parse_endpoint(bad, false).is_err(), "{bad}");
            assert!(parse_endpoint(bad, true).is_ok(), "{bad}");
        }
        for bad in [
            "",
            "s3.example.com",
            "ftp://s3.example.com",
            "https://key:secret@s3.example.com",
            "https://s3.example.com/path",
            "https://s3.example.com?x=1",
        ] {
            assert!(parse_endpoint(bad, true).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_name_that_leads_to_a_private_address_is_not_resolved() {
        let resolve = async |private_allowed| {
            Resolver { private_allowed }
                .resolve_dns("localhost")
                .await
                .is_ok()
        };
        assert!(resolve(true).await);
        assert!(!resolve(false).await);
    }

    #[tokio::test]
    async fn a_person_cannot_make_the_panel_connect_to_a_private_address() {
        // Something listens, so that it is not the connection that fails.
        let there = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let port = there.local_addr().expect("address").port();
        let row = StorageRow {
            id: Uuid::now_v7(),
            owner_id: Some(Uuid::now_v7()),
            name: "mine".into(),
            endpoint: format!("https://localhost:{port}"),
            region: "auto".into(),
            bucket: "bucket".into(),
            prefix: String::new(),
            path_style: true,
            access_key_id: "key".into(),
            secret_key: None,
            created_at: OffsetDateTime::now_utc(),
            backups: 0,
        };
        let storage = Storage::with_secret(&row, "secret").expect("client");
        let fault = storage.check("").await.expect_err("refused");
        assert_eq!(fault.field, Some("endpoint"));
        assert_eq!(fault.say, "This leads to a private or special address.");
        let accepted =
            tokio::time::timeout(std::time::Duration::from_millis(100), there.accept()).await;
        assert!(accepted.is_err(), "a connection was made");

        let literal = StorageRow {
            endpoint: format!("https://127.0.0.1:{port}"),
            ..row
        };
        assert!(Storage::with_secret(&literal, "secret").is_err());
    }

    /// Sends what a node can with a signed address. Returns the status, the ETag and the body.
    async fn at(url: &str, method: &str, body: &[u8]) -> (String, String, Vec<u8>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let url = url::Url::parse(url).expect("an address");
        let host = format!(
            "{}:{}",
            url.host_str().expect("a host"),
            url.port().expect("a port")
        );
        let mut stream = tokio::net::TcpStream::connect(&host)
            .await
            .expect("connect");
        let head = format!(
            "{method} {}?{} HTTP/1.1\r\nhost: {host}\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n",
            url.path(),
            url.query().unwrap_or_default(),
            body.len()
        );
        stream.write_all(head.as_bytes()).await.expect("send");
        // It may refuse and hang up before it has read everything.
        let _ = stream.write_all(body).await;
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer).await;
        let end = answer
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .expect("a head");
        let body = answer.split_off(end + 4);
        let head = String::from_utf8(answer).expect("text");
        let tag = head
            .lines()
            .filter_map(|line| line.split_once(": "))
            .find(|(name, _)| name.eq_ignore_ascii_case("etag"))
            .map(|(_, tag)| tag.to_owned());
        (head[9..12].to_owned(), tag.unwrap_or_default(), body)
    }

    #[tokio::test]
    #[ignore = "needs a real S3 server: run tools/check-backup-storage.sh"]
    async fn against_real_storage() {
        let row = StorageRow {
            id: Uuid::now_v7(),
            owner_id: None,
            name: "real".into(),
            endpoint: std::env::var("KUROGANE_TEST_S3").expect("KUROGANE_TEST_S3"),
            region: "us-east-1".into(),
            bucket: "backups".into(),
            prefix: "panel/".into(),
            path_style: true,
            access_key_id: "check-key".into(),
            secret_key: None,
            created_at: OffsetDateTime::now_utc(),
            backups: 0,
        };
        let secret = "check-secret";
        let storage = Storage::with_secret(&row, secret).expect("client");
        storage.check(&row.prefix).await.expect("it works");

        // What is wrong is told apart.
        let field = async |row: &StorageRow, secret: &str| {
            let storage = Storage::with_secret(row, secret).expect("client");
            storage.check("").await.expect_err("a fault").field
        };
        assert_eq!(field(&row, "wrong").await, Some("secret_access_key"));
        let mut other = row.clone();
        other.access_key_id = "nobody".into();
        assert_eq!(field(&other, secret).await, Some("access_key_id"));
        other = row.clone();
        other.bucket = "not-there".into();
        assert_eq!(field(&other, secret).await, Some("bucket"));

        // All parts but the last have at least 5 MiB, as S3 demands.
        let key = "panel/server/backup.tar.gz";
        let parts = [vec![1u8; 5 * 1024 * 1024], vec![2u8; 1000]];
        let size = 5 * 1024 * 1024 + 1000;
        let upload = storage.begin_upload(key).await.expect("an upload");
        let mut etags = Vec::new();
        for (number, part) in (1..).zip(&parts) {
            let url = storage
                .part_url(key, &upload, number)
                .await
                .expect("an address");
            let (status, tag, body) = at(&url, "PUT", part).await;
            assert_eq!(status, "200", "{}", String::from_utf8_lossy(&body));
            etags.push(tag);
        }
        // An address is good for that one part and nothing else.
        let url = storage.part_url(key, &upload, 1).await.expect("an address");
        let (status, ..) = at(&url.replace("partNumber=1&", "partNumber=2&"), "PUT", b"x").await;
        assert_eq!(status, "403");
        // Without the part this would discard the whole upload.
        let discard = url.replace("partNumber=1&", "");
        assert_ne!(discard, url);
        let (status, _, body) = at(&discard, "DELETE", b"").await;
        assert_eq!(status, "403", "{}", String::from_utf8_lossy(&body));

        let wrong = storage
            .complete_upload(key, &upload, &etags, size + 1)
            .await;
        assert!(wrong.is_err(), "another size");
        // Completed by then, so this is a repeat of which the first answer was lost.
        storage
            .complete_upload(key, &upload, &etags, size)
            .await
            .expect("complete");
        let url = storage.object_url(key).await.expect("an address");
        let (status, _, body) = at(&url, "GET", b"").await;
        assert_eq!(status, "200");
        assert!(body == parts.concat(), "{} bytes", body.len());
        assert_eq!(at(&url, "DELETE", b"").await.0, "403");
        storage.delete(key).await.expect("delete");
        storage.delete(key).await.expect("delete what is gone");
        assert!(storage.object(key).await.is_err());

        // One upload that is known and one that is not are both discarded.
        let known = storage.begin_upload(key).await.expect("an upload");
        let lost = storage.begin_upload(key).await.expect("an upload");
        storage
            .abort_uploads(key, Some(&known))
            .await
            .expect("discard");
        let left = storage
            .client
            .list_multipart_uploads()
            .bucket(&storage.bucket)
            .send()
            .await
            .expect("a list");
        assert!(left.uploads().is_empty(), "{lost}: {:?}", left.uploads());
        storage
            .abort_uploads(key, Some(&known))
            .await
            .expect("discard what is gone");
    }
}
