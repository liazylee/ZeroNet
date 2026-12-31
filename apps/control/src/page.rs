//! The admin's web page. Its files are a part of this program, so they always fit to it.
//!
//! They hold no secret. The page asks for the admin token, and sends it as every other
//! program would. A browser never does that by itself, so no other website can act for the
//! admin.
//!
//! There is no TLS here, so the page asks for a [`proof`] each time before it sends the token.
//! Otherwise a program that takes this port while the server is away would get it from every
//! page that is still open.

use axum::{
    Json, Router,
    extract::State,
    http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS},
    response::IntoResponse,
    routing::get,
};

use serde::{Deserialize, Serialize};

use crate::{
    admin,
    server::{Failure, Params, Shared},
};

/// Nothing from elsewhere, nothing written into the page itself, and in nobody's frame.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; \
    frame-ancestors 'none'";

pub(crate) fn routes() -> Router<Shared> {
    let file = |kind, text| get(async move || answer(kind, text));
    Router::new()
        .route(
            "/",
            file("text/html", include_str!("../../web-admin/index.html")),
        )
        .route(
            "/app.js",
            file("text/javascript", include_str!("../../web-admin/app.js")),
        )
        .route(
            "/words.js",
            file("text/javascript", include_str!("../../web-admin/words.js")),
        )
        .route(
            "/style.css",
            file("text/css", include_str!("../../web-admin/style.css")),
        )
        .route("/v1/page/proof", get(proof))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    /// Drawn by the page, 64 hexadecimal digits. An answer from before does not fit to it.
    nonce: String,
}

#[derive(Serialize)]
struct Proof {
    proof: String,
}

/// Anybody may ask. Only whoever knows the token can tell whether the answer is right.
async fn proof(
    State(server): State<Shared>,
    Params(Question { nonce }): Params<Question>,
) -> Result<Json<Proof>, Failure> {
    let is_nonce = nonce.len() == 64 && nonce.bytes().all(|b| b.is_ascii_hexdigit());
    if !is_nonce {
        return Err(Failure::bad_request("a nonce has 64 hexadecimal digits"));
    }
    let first = server.first();
    let hash = first.store(|store| store.admin_token_hash()).await?;
    Ok(Json(Proof {
        proof: admin::proof(hash, &nonce),
    }))
}

fn answer(kind: &str, text: &'static str) -> impl IntoResponse + use<> {
    let headers = [
        (CONTENT_TYPE, format!("{kind}; charset=utf-8")),
        (CONTENT_SECURITY_POLICY, POLICY.into()),
        (X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
        // Or a browser could go on with an old one after an update.
        (CACHE_CONTROL, "no-cache".into()),
    ];
    (headers, text)
}
