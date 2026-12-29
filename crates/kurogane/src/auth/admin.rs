use axum::{extract::FromRequestParts, http::request::Parts};
use kurogane_core::User;
use kurogane_db::audit::Actor;

use super::CurrentUser;
use crate::{AppState, Problem};

/// A signed-in administrator. To anyone else the address does not exist.
#[derive(Clone, Debug)]
pub struct AdminUser {
    pub user: User,
    /// The same person, as the audit log names them.
    pub actor: Actor,
}

impl FromRequestParts<AppState> for AdminUser {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        let CurrentUser { user, actor, .. } = CurrentUser::from_request_parts(parts, state).await?;
        if user.is_admin {
            Ok(Self { user, actor })
        } else {
            Err(Problem::not_found())
        }
    }
}
