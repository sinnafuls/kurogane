//! Serves the built SvelteKit app from inside the binary.

use std::sync::LazyLock;

use axum::{
    http::{HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use rust_embed::{Embed, EmbeddedFile};
use sha2::{Digest, Sha256};

use crate::{Problem, branding};

#[derive(Embed)]
#[folder = "../../web/build"]
#[allow_missing = true]
struct Assets;

/// The page shell. SvelteKit reads the address and draws the right page in the browser.
const SHELL: &str = "200.html";

/// Files under here have a content hash in their name, so they never change.
const IMMUTABLE: &str = "_app/immutable/";

/// What keeps the shell out of search engines, as `app.html` writes it.
const NOINDEX: &str = "<meta name=\"robots\" content=\"noindex\" />";

pub(crate) async fn serve(
    method: Method,
    uri: Uri,
    origin: &str,
    branded: &branding::Shown,
    listed: bool,
) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return Problem::not_found().into_response();
    }
    let path = uri.path().trim_start_matches('/');
    if path != SHELL
        && let Some(file) = Assets::get(path)
    {
        return file_response(path, file);
    }
    // A missing script must be a 404. Sending the shell instead would hide the real fault.
    if path.starts_with("_app/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    match Assets::get(SHELL) {
        Some(mut file) => {
            let mut html = branding::shell(&String::from_utf8_lossy(&file.data), origin, branded);
            if listed {
                html = html.replace(NOINDEX, "");
            }
            file.data = html.into_bytes().into();
            file_response(SHELL, file)
        }
        None => (
            StatusCode::NOT_FOUND,
            "This build of the panel does not include the web app.",
        )
            .into_response(),
    }
}

fn file_response(path: &str, file: EmbeddedFile) -> Response {
    let mut mime = mime_guess::from_path(path)
        .first_or_octet_stream()
        .to_string();
    if mime == "text/plain" {
        mime.push_str("; charset=utf-8");
    }
    let cache = if path.starts_with(IMMUTABLE) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        [
            (header::CONTENT_TYPE, mime.as_str()),
            (header::CACHE_CONTROL, cache),
        ],
        file.data,
    )
        .into_response()
}

/// Allows only our own files, plus the one inline script SvelteKit puts in the shell,
/// identified by its hash.
pub fn content_security_policy() -> HeaderValue {
    static POLICY: LazyLock<HeaderValue> = LazyLock::new(|| {
        let shell = Assets::get(SHELL)
            .map(|f| String::from_utf8_lossy(&f.data).into_owned())
            .unwrap_or_default();
        let hashes: String = inline_scripts(&shell)
            .map(|s| format!(" 'sha256-{}'", BASE64_STANDARD.encode(Sha256::digest(s))))
            .collect();
        // Inline style attributes are how menus and tooltips are positioned.
        let policy = format!(
            "default-src 'self'; script-src 'self'{hashes}; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data: blob:; object-src 'none'; base-uri 'self'; \
             form-action 'self'; frame-ancestors 'none'"
        );
        HeaderValue::from_str(&policy).expect("the policy is plain ASCII")
    });
    POLICY.clone()
}

fn inline_scripts(html: &str) -> impl Iterator<Item = &str> {
    html.split("<script>")
        .skip(1)
        .filter_map(|rest| rest.split_once("</script>").map(|(script, _)| script))
}

#[cfg(test)]
mod tests {
    use super::{NOINDEX, inline_scripts};

    #[test]
    fn the_shell_says_noindex_as_it_is_taken_out() {
        assert!(include_str!("../../../web/src/app.html").contains(NOINDEX));
    }

    #[test]
    fn finds_only_inline_scripts() {
        let html = r#"<script src="/a.js"></script><script>one()</script><p></p><script>
two()</script>"#;
        assert_eq!(
            inline_scripts(html).collect::<Vec<_>>(),
            ["one()", "\ntwo()"]
        );
    }
}
