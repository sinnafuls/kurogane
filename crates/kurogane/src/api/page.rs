//! Cursor pagination. Primary keys are UUIDv7, so newest first is highest ID first, and the
//! cursor is the last ID of the page before.

use axum::{
    extract::{FromRequestParts, Query},
    http::request::Parts,
};
use kurogane_core::{FieldError, api::Page};
use serde::Deserialize;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::Problem;

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 100;

/// For the `params` of a list in the API document.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PageParams {
    /// 1 to 100, 50 when left out.
    #[param(minimum = 1, maximum = 100, value_type = Option<i64>)]
    limit: Option<String>,
    /// `next_cursor` from the page before.
    cursor: Option<String>,
}

/// Which page was asked for. A bad value is a 422.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageRequest {
    limit: i64,
    /// Return only rows with a lower ID.
    pub before: Option<Uuid>,
}

impl PageRequest {
    /// How many rows to query: one more than fit, which tells whether another page follows.
    #[must_use]
    pub fn rows(&self) -> i64 {
        self.limit + 1
    }

    /// Makes the page from up to [`PageRequest::rows`] rows, highest ID first.
    pub fn page<T>(&self, mut items: Vec<T>, id: impl Fn(&T) -> Uuid) -> Page<T> {
        let limit = usize::try_from(self.limit).unwrap_or(usize::MAX);
        let more = items.len() > limit;
        items.truncate(limit);
        let next_cursor = items
            .last()
            .filter(|_| more)
            .map(|last| id(last).to_string());
        Page { items, next_cursor }
    }

    fn parse(params: &PageParams) -> Result<Self, Problem> {
        let mut errors = Vec::new();
        let mut wrong = |field: &str, message: String| {
            errors.push(FieldError {
                field: field.to_owned(),
                message,
            });
        };
        let limit = match params.limit.as_deref().map(str::parse) {
            None => DEFAULT_LIMIT,
            Some(Ok(limit)) if (1..=MAX_LIMIT).contains(&limit) => limit,
            Some(_) => {
                wrong(
                    "limit",
                    format!("Use a whole number from 1 to {MAX_LIMIT}."),
                );
                DEFAULT_LIMIT
            }
        };
        let before = match params.cursor.as_deref().map(Uuid::parse_str) {
            None => None,
            Some(Ok(id)) => Some(id),
            Some(Err(_)) => {
                wrong("cursor", "Use the cursor of the page before.".to_owned());
                None
            }
        };
        if errors.is_empty() {
            Ok(Self { limit, before })
        } else {
            Err(Problem::validation(errors))
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for PageRequest {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Problem> {
        let Query(params) = Query::<PageParams>::from_request_parts(parts, state)
            .await
            .map_err(|_| {
                Problem::new(
                    kurogane_core::ErrorCode::BadRequest,
                    "The query is not in the expected format.",
                )
            })?;
        Self::parse(&params)
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::{PageParams, PageRequest};

    fn parse(limit: Option<&str>, cursor: Option<&str>) -> Option<PageRequest> {
        PageRequest::parse(&PageParams {
            limit: limit.map(Into::into),
            cursor: cursor.map(Into::into),
        })
        .ok()
    }

    #[test]
    fn limits_and_cursors_are_checked() {
        assert_eq!(parse(None, None).expect("valid").rows(), 51);
        assert_eq!(parse(Some("100"), None).expect("valid").rows(), 101);
        for bad in ["0", "101", "-1", "", "x"] {
            assert!(parse(Some(bad), None).is_none(), "{bad}");
        }
        assert!(parse(None, Some("nonsense")).is_none());
    }

    #[test]
    fn only_a_full_page_has_a_next_one() {
        let request = parse(Some("2"), None).expect("valid");
        let ids = [3, 2, 1].map(Uuid::from_u128);
        let page = request.page(ids.to_vec(), |id| *id);
        assert_eq!(page.items, ids[..2]);
        assert_eq!(page.next_cursor, Some(ids[1].to_string()));
        assert_eq!(request.page(ids[..2].to_vec(), |id| *id).next_cursor, None);
        assert_eq!(request.page(Vec::<Uuid>::new(), |id| *id).next_cursor, None);
    }
}
