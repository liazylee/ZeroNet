//! What the page in the window can load and ask for: its own files, one command to the service
//! at a time, and to start the service. There is nothing else, no other file and no network.

use std::{io, sync::Arc};

use meshnet_telemetry::{Command, FetchError, Reply, command};
use serde::Serialize;
use wry::http::{Method, Request, Response, StatusCode, header};

use crate::{CannotStart, Service};

const FILES: [(&str, &str, &str); 6] = [
    ("/", "text/html", include_str!("../page/index.html")),
    ("/style.css", "text/css", include_str!("../page/style.css")),
    ("/app.js", "text/javascript", include_str!("../page/app.js")),
    ("/key.js", "text/javascript", include_str!("../page/key.js")),
    (
        "/words.js",
        "text/javascript",
        include_str!("../page/words.js"),
    ),
    (
        "/logo.svg",
        "image/svg+xml",
        include_str!("../page/logo.svg"),
    ),
];

/// Even if a name from elsewhere became HTML by our mistake, nothing in it would run: only our
/// own files may, and text cannot be turned into HTML or a script at all.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
                      connect-src 'self'; base-uri 'none'; form-action 'none'; \
                      frame-ancestors 'none'; require-trusted-types-for 'script'; \
                      trusted-types 'none'";

/// The answers that `app.js` understands.
#[derive(Serialize)]
#[serde(untagged)]
enum Answer {
    Reply { reply: Box<Reply> },
    Started { started: bool },
    Trouble { trouble: Trouble, text: String },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Trouble {
    NotRunning,
    /// Something is there, but it says nothing.
    Silent,
    NoAccess,
    /// The answer has another form than this program knows.
    Misfit,
    NotInstalled,
    Cancelled,
    Failed,
}

/// Answers one request of the page. It may take seconds: never wait for it on the thread that
/// draws the window.
pub async fn answer(service: Arc<Service>, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let path = request.uri().path();
    match (request.method(), path) {
        (&Method::GET, _) => match FILES.iter().find(|(name, ..)| *name == path) {
            Some((_, kind, text)) => respond(StatusCode::OK, kind, (*text).into()),
            None => refuse(StatusCode::NOT_FOUND),
        },
        (&Method::POST, "/ask") => match serde_json::from_slice(request.body()) {
            Ok(command) => json(&ask(&service, &command).await),
            // Without the parser's words, which could quote a key.
            Err(_) => refuse(StatusCode::BAD_REQUEST),
        },
        (&Method::POST, "/start") => {
            let words = String::from_utf8_lossy(request.body()).into_owned();
            let started = tokio::task::spawn_blocking(move || (service.start)(&words)).await;
            json(&match started {
                Ok(Ok(())) => Answer::Started { started: true },
                Ok(Err(error)) => error.into(),
                Err(error) => CannotStart::Failed(error.to_string()).into(),
            })
        }
        _ => refuse(StatusCode::NOT_FOUND),
    }
}

async fn ask(service: &Service, wish: &Command) -> Answer {
    match command(&service.commands, wish).await {
        Ok(reply) => Answer::Reply {
            reply: Box::new(reply),
        },
        Err(error) => Answer::Trouble {
            text: error.to_string(),
            trouble: match error {
                FetchError::NotRunning => Trouble::NotRunning,
                FetchError::Io(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    Trouble::NoAccess
                }
                FetchError::TooSlow | FetchError::Io(_) => Trouble::Silent,
                FetchError::TooLarge
                | FetchError::CommandTooLong
                | FetchError::NotUnderstood(_) => Trouble::Misfit,
            },
        },
    }
}

impl From<CannotStart> for Answer {
    fn from(error: CannotStart) -> Self {
        let trouble = match error {
            CannotStart::NotInstalled => Trouble::NotInstalled,
            CannotStart::Cancelled => Trouble::Cancelled,
            CannotStart::Failed(_) => Trouble::Failed,
        };
        Self::Trouble {
            trouble,
            text: error.to_string(),
        }
    }
}

fn json(answer: &Answer) -> Response<Vec<u8>> {
    let text = serde_json::to_vec(answer).expect("plain data can always be written as JSON");
    respond(StatusCode::OK, "application/json", text)
}

fn refuse(status: StatusCode) -> Response<Vec<u8>> {
    respond(status, "text/plain", Vec::new())
}

fn respond(status: StatusCode, kind: &str, body: Vec<u8>) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, format!("{kind}; charset=utf-8"))
        .header(header::CONTENT_SECURITY_POLICY, POLICY)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store")
        .body(body)
        .expect("every header here is valid")
}
