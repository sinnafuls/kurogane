//! What is running, from `docs/api/about.md`.

use axum::{Json, extract::State};
use kurogane_core::api::About;
use url::Url;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{AppState, Problem, auth::CurrentUser};

/// Set for the build by whoever builds from a commit.
const COMMIT: Option<&str> = option_env!("KUROGANE_COMMIT");

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(get_about))
}

/// The version, licence and source of the running build.
#[utoipa::path(
    get,
    path = "/about",
    tag = "about",
    responses(
        (status = 200, description = "The running build", body = About),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_about(_: CurrentUser, State(state): State<AppState>) -> Json<About> {
    Json(about(COMMIT, state.config.source_url.as_ref()))
}

/// `set` is the operator's own source, which replaces ours: AGPL section 13 asks those who
/// run a changed version to offer its source.
fn about(commit: Option<&str>, set: Option<&Url>) -> About {
    let commit = commit.filter(|c| c.len() == 40 && c.bytes().all(|b| b.is_ascii_hexdigit()));
    let repository = env!("CARGO_PKG_REPOSITORY");
    let source_url = match (set, commit) {
        (Some(url), _) => url.to_string(),
        (None, Some(commit)) => format!("{repository}/tree/{commit}"),
        (None, None) => repository.to_owned(),
    };
    About {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        commit: commit.map(str::to_owned),
        licence: env!("CARGO_PKG_LICENSE").to_owned(),
        source_url,
    }
}

#[cfg(test)]
mod tests {
    use super::about;

    #[test]
    fn links_the_commit_only_when_it_is_one_and_the_operators_source_first() {
        let repository = env!("CARGO_PKG_REPOSITORY");
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let known = about(Some(commit), None);
        assert_eq!(known.commit.as_deref(), Some(commit));
        assert_eq!(known.source_url, format!("{repository}/tree/{commit}"));
        for wrong in [None, Some(""), Some("0123456"), Some(&"g".repeat(40))] {
            let unknown = about(wrong, None);
            assert_eq!(unknown.commit, None, "{wrong:?}");
            assert_eq!(unknown.source_url, repository);
        }
        let own = "https://git.example.com/fork".parse().expect("URL");
        let changed = about(Some(commit), Some(&own));
        assert_eq!(changed.source_url, "https://git.example.com/fork");
    }
}
