use std::time::Duration;

use axum::{
    Json,
    extract::{FromRequest, Request, rejection::JsonRejection},
    http::StatusCode,
};
use kurogane_core::ErrorCode;
use serde::de::DeserializeOwned;

use crate::Problem;

/// How long a whole request body may take to arrive.
const BODY_DEADLINE: Duration = Duration::from_secs(30);

/// Like [`axum::Json`], but a bad body becomes a [`Problem`]. The detail never repeats
/// what was sent, because it may hold a password.
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = Problem;

    async fn from_request(req: Request, state: &S) -> Result<Self, Problem> {
        let read = tokio::time::timeout(BODY_DEADLINE, Json::<T>::from_request(req, state));
        let Ok(read) = read.await else {
            return Err(Problem::new(
                ErrorCode::RequestTimeout,
                "The request took too long to arrive. Try again.",
            ));
        };
        match read {
            Ok(Json(value)) => Ok(Self(value)),
            Err(JsonRejection::MissingJsonContentType(_)) => Err(Problem::new(
                ErrorCode::UnsupportedMediaType,
                "Send the request body as application/json.",
            )),
            Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => Err(Problem::new(
                ErrorCode::PayloadTooLarge,
                "The request body is too large.",
            )),
            Err(_) => Err(Problem::new(
                ErrorCode::BadRequest,
                "The request body is not in the expected format.",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        convert::Infallible,
        pin::Pin,
        task::{Context, Poll},
    };

    use axum::{
        body::{Body, Bytes, HttpBody},
        extract::{FromRequest, Request},
    };
    use hyper::body::Frame;
    use kurogane_core::ErrorCode;

    use super::ApiJson;

    struct Stalled;

    impl HttpBody for Stalled {
        type Data = Bytes;
        type Error = Infallible;

        fn poll_frame(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
            Poll::Pending
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_that_never_arrives_is_given_up() {
        let request = Request::builder()
            .header("content-type", "application/json")
            .body(Body::new(Stalled))
            .expect("request");
        let refused = ApiJson::<String>::from_request(request, &()).await.err();
        assert_eq!(refused.expect("refused").code, ErrorCode::RequestTimeout);
    }
}
