use axum::{extract::FromRequestParts, http::request::Parts};
use kurogane_core::{ErrorCode, User};
use kurogane_db::{audit::Actor, users};

use super::{Caller, CurrentUser, SessionUser};
use crate::{AppState, Problem};

/// An administrator, signed in or with a key that acts as one. To anyone else the address does
/// not exist. A key that is limited to some servers acts as an admin on those only, so it gets
/// `403` here.
#[derive(Clone, Debug)]
pub struct AdminUser {
    pub user: User,
    /// What to decide access to a server with.
    pub caller: Caller,
    /// The same, as the audit log names them.
    pub actor: Actor,
}

impl FromRequestParts<AppState> for AdminUser {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        let CurrentUser { caller, actor, .. } =
            CurrentUser::from_request_parts(parts, state).await?;
        if !caller.is_admin() {
            return Err(Problem::not_found());
        }
        if caller.server_limit().is_some() {
            return Err(Problem::new(
                ErrorCode::Forbidden,
                "A key that is limited to some servers may not do this.",
            ));
        }
        let user = users::find(&state.db, caller.id())
            .await?
            .ok_or_else(Problem::not_found)?;
        Ok(Self {
            user,
            caller,
            actor,
        })
    }
}

/// A signed-in administrator, for managing people. Every API key gets `403`, whoever owns it,
/// and anyone else who is signed in gets `404`.
#[derive(Clone, Debug)]
pub struct AdminSession(pub SessionUser);

impl FromRequestParts<AppState> for AdminSession {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        let session = SessionUser::from_request_parts(parts, state).await?;
        if session.user.is_admin {
            Ok(Self(session))
        } else {
            Err(Problem::not_found())
        }
    }
}
