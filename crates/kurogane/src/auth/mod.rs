//! Signing in: passwords, sessions, origin checks, rate limits and client addresses.

pub mod admin;
pub mod caller;
pub mod client_ip;
pub mod limiter;
pub mod origin;
pub mod password;
pub mod record;
pub mod secrets;
pub mod session;
pub mod totp;

pub use admin::{AdminSession, AdminUser};
pub use caller::{Caller, Credential, CurrentUser, Reach, SessionUser, SetupSession};

use std::{net::IpAddr, time::Instant};

use crate::{AppState, Problem};

/// How many of an account's last sign-ins say which networks it is known on.
const KNOWN_SIGN_INS: i64 = 20;

/// Counts a password attempt. When only the account's limit from everywhere refuses it, one
/// from a network that the account has signed in from lately is still taken, so that strangers
/// cannot lock someone out.
pub(crate) async fn reserve_password(
    state: &AppState,
    account: limiter::Account,
    ip: IpAddr,
) -> Result<limiter::Attempt, Problem> {
    let refused = match state.limiter.reserve(account, ip, Instant::now()) {
        Ok(attempt) => return Ok(attempt),
        Err(wait) => Problem::rate_limited(wait),
    };
    let limiter::Account::User(user_id) = account else {
        return Err(refused);
    };
    if !state
        .limiter
        .only_the_total_refuses(account, ip, Instant::now())
    {
        return Err(refused);
    }
    let network = limiter::network_of(ip);
    let known = kurogane_db::sign_ins::last_addresses(&state.db, user_id, KNOWN_SIGN_INS)
        .await?
        .iter()
        .any(|seen| {
            seen.parse()
                .is_ok_and(|ip| limiter::network_of(ip) == network)
        });
    if !known {
        return Err(refused);
    }
    state
        .limiter
        .reserve_known(account, ip, Instant::now())
        .map_err(Problem::rate_limited)
}
