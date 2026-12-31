//! The admin's web page. Its files are a part of this program, so they always fit to it.
//!
//! They hold no secret. The page asks for the admin token, keeps it to itself, and
//! [signs](crate::seal) every request with it. A browser never does that by itself, so no other
//! website can act for the admin.

use axum::{
    Router,
    http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS},
    response::IntoResponse,
    routing::get,
};

use crate::server::Shared;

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
}

fn answer(kind: &str, text: &'static str) -> impl IntoResponse + use<> {
    let headers = [
        (CONTENT_TYPE, format!("{kind}; charset=utf-8")),
        (CONTENT_SECURITY_POLICY, POLICY.into()),
        (X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
        // Or a browser could go on with an old one after an update, and a proxy could put
        // something of its own into it.
        (CACHE_CONTROL, "no-cache, no-transform".into()),
    ];
    (headers, text)
}
