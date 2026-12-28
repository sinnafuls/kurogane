//! Argon2id hashing. The async functions keep it off the request threads.

use std::sync::{Arc, LazyLock};

use argon2::{
    Algorithm, Argon2, Params, Version,
    password_hash::{Error, PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use tokio::sync::Semaphore;

/// The OWASP minimum for Argon2id: 19 MiB of memory, two passes, one lane.
const MEMORY_KIB: u32 = 19 * 1024;
const PASSES: u32 = 2;
const LANES: u32 = 1;

/// Verified when the account does not exist, so that both cases take the same work.
static DUMMY_HASH: LazyLock<String> =
    LazyLock::new(|| hash("no account has this password").expect("the parameters are valid"));

fn argon2() -> Argon2<'static> {
    let params = Params::new(MEMORY_KIB, PASSES, LANES, None).expect("the parameters are valid");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Hashes with a fresh salt, on the calling thread.
pub fn hash(password: &str) -> Result<String, Error> {
    Ok(argon2().hash_password(password.as_bytes())?.to_string())
}

fn matches(password: &str, hash: &str) -> Result<bool, Error> {
    match argon2().verify_password(password.as_bytes(), &PasswordHash::new(hash)?) {
        Ok(()) => Ok(true),
        Err(Error::PasswordInvalid) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Limits how many passwords are checked at once, since each takes [`MEMORY_KIB`] and a core.
#[derive(Clone)]
pub struct Verifier {
    permits: Arc<Semaphore>,
}

impl Default for Verifier {
    fn default() -> Self {
        // Built now, so that the first unknown name is not slower than the rest.
        LazyLock::force(&DUMMY_HASH);
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        Self::with_permits(cores.min(4))
    }
}

impl Verifier {
    /// One that checks at most `permits` passwords at once.
    #[must_use]
    pub fn with_permits(permits: usize) -> Self {
        LazyLock::force(&DUMMY_HASH);
        Self {
            permits: Arc::new(Semaphore::new(permits)),
        }
    }

    /// Makes every later use of this verifier fail.
    #[cfg(test)]
    pub(crate) fn close(&self) {
        self.permits.close();
    }

    /// As [`hash`], off the request threads and within the same limit.
    pub async fn hash(
        &self,
        password: String,
    ) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        let permit = self.permits.clone().acquire_owned().await?;
        let hashed = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            hash(&password)
        })
        .await?;
        Ok(hashed.map_err(|e| e.to_string())?)
    }

    /// Whether `password` matches `stored`. With no stored hash it does the same work and
    /// says no.
    pub async fn verify(
        &self,
        password: String,
        stored: Option<String>,
    ) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
        let permit = self.permits.clone().acquire_owned().await?;
        let matched = tokio::task::spawn_blocking(move || {
            // Held by the thread: a caller that goes away must not free it early.
            let _permit = permit;
            match stored {
                Some(stored) => matches(&password, &stored),
                None => matches(&password, &DUMMY_HASH).map(|_| false),
            }
        })
        .await?;
        Ok(matched.map_err(|e| e.to_string())?)
    }
}

#[cfg(test)]
mod tests {
    use super::{DUMMY_HASH, Verifier, hash};

    #[tokio::test]
    async fn verifies_only_the_right_password() {
        let verifier = Verifier::default();
        let stored = hash("correct horse battery").expect("hash");
        for hashed in [&stored, &*DUMMY_HASH] {
            assert!(hashed.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        }
        let check = |password: &str, stored: Option<&String>| {
            verifier.verify(password.to_owned(), stored.cloned())
        };
        assert!(
            check("correct horse battery", Some(&stored))
                .await
                .expect("ok")
        );
        assert!(
            !check("correct horse batter", Some(&stored))
                .await
                .expect("ok")
        );
        assert!(
            !check("no account has this password", None)
                .await
                .expect("ok")
        );
    }
}
