use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

/// A person who can sign in. Never carries the password hash.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub email: String,
    pub is_admin: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// The address of their picture, which changes with the picture.
    #[schema(required)]
    pub avatar: Option<String>,
}

/// The address of a person's picture, from the hash of the one they have.
#[must_use]
pub fn avatar_path(id: Uuid, hash: Option<String>) -> Option<String> {
    hash.map(|hash| format!("/api/v1/users/{id}/avatar?v={hash}"))
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;
    use uuid::Uuid;

    use super::User;

    #[test]
    fn times_are_rfc_3339() {
        let user = User {
            id: Uuid::nil(),
            username: "ada".into(),
            email: "ada@example.com".into(),
            is_admin: false,
            created_at: datetime!(2026-12-27 01:02:03 UTC),
            avatar: None,
        };
        let json = serde_json::to_value(&user).expect("serialises");
        assert_eq!(json["created_at"], "2026-12-27T01:02:03Z");
    }
}
