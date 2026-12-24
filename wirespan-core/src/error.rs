// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

use std::path::PathBuf;

use thiserror::Error;

pub type Result<T> = std::result::Result<T, WirespanError>;

#[derive(Debug, Error)]
pub enum WirespanError {
    #[cfg_attr(
        not(windows),
        error("$HOME is not set; cannot resolve XDG fallback path")
    )]
    #[cfg_attr(windows, error("%LOCALAPPDATA% is not set; no folder for the data"))]
    MissingHome,

    #[error("failed to create directory {path}: {source}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(transparent)]
    Database(#[from] DatabaseError),

    #[error(transparent)]
    Network(#[from] NetworkError),

    #[error(transparent)]
    Parse(#[from] ParseError),

    /// Miniflux-specific sync errors (server too old, endpoint not a
    /// Miniflux server, entries changing mid-scan). Transparent over
    /// `miniflux::MinifluxError`, whose Display strings are user-facing.
    #[error(transparent)]
    Miniflux(#[from] crate::network::miniflux::MinifluxError),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[cfg(not(windows))]
    #[error("the desktop's keyring failed: {0}")]
    Keyring(Box<oo7::dbus::Error>),

    #[cfg(windows)]
    #[error("Windows' Credential Manager failed: {0}")]
    Keyring(#[from] windows::core::Error),

    #[cfg(not(windows))]
    #[error("the background permission request failed: {0}")]
    Background(Box<ashpd::Error>),
}

// Boxed: both are large, and every `Result` would carry their size.
#[cfg(not(windows))]
impl From<oo7::dbus::Error> for WirespanError {
    fn from(err: oo7::dbus::Error) -> Self {
        WirespanError::Keyring(Box::new(err))
    }
}

#[cfg(not(windows))]
impl From<ashpd::Error> for WirespanError {
    fn from(err: ashpd::Error) -> Self {
        WirespanError::Background(Box::new(err))
    }
}

impl From<rusqlite::Error> for WirespanError {
    fn from(err: rusqlite::Error) -> Self {
        WirespanError::Database(DatabaseError::Sqlite(err))
    }
}

#[derive(Debug, Error)]
pub enum DatabaseError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("writer task has shut down")]
    WriterGone,

    #[error("schema migration failed: {0}")]
    Migration(String),
}

#[derive(Debug, Error)]
pub enum NetworkError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("the response is larger than {limit_bytes} bytes")]
    TooLarge { limit_bytes: usize },

    #[error("invalid url: {0}")]
    InvalidUrl(#[from] url::ParseError),

    #[error("rate limited; retry after {retry_after_secs}s")]
    RateLimited { retry_after_secs: u64 },

    /// Any other non-success HTTP status from a Reader API call, carrying
    /// the status code plus, per NNW `49dbebf67`, a whitespace-collapsed
    /// 500-char prefix of the error response's body — the body often says
    /// what the server didn't like (`None` when it was empty, non-UTF-8,
    /// or unreadable). Exists alongside `RateLimited` so the sync
    /// delegate can tell a real 429 (which arms the sync pause) apart
    /// from every other failure the server can return. Classification
    /// keys on the status only, never the body.
    #[error("http status {status}")]
    HttpStatus {
        status: u16,
        response_body: Option<String>,
    },

    /// Reader-API authentication failed: missing or incomplete keyring
    /// credentials, a rejected login, or a token request the server
    /// refused. Distinct from `HttpStatus`/`RateLimited` so diagnostics
    /// say "check your account" instead of "slow down" — the v3.5.0
    /// rate-limit work relies on `RateLimited` meaning a real 429, so
    /// auth problems must not alias into it.
    #[error("authentication failed: {0}")]
    Auth(String),

    /// A sync server kept sending more pages of a list without an end.
    #[error("the server's article list never ends")]
    EndlessList,

    /// `feed_discovery::discover_feed` exhausted both passes (URL
    /// didn't parse as a feed, no `<link rel="alternate">` in the HTML).
    #[error("no feed found at the supplied URL")]
    NoFeedFound,
}

impl NetworkError {
    /// The captured server-response excerpt, for presentation paths.
    /// Upstream keeps `errorDescription` keyed on the status alone and
    /// appends `-- server response: …` where the error message is
    /// built (NNW `AccountError.message`); callers here do the same.
    pub fn server_response(&self) -> Option<&str> {
        match self {
            NetworkError::HttpStatus {
                response_body: Some(body),
                ..
            } => Some(body),
            _ => None,
        }
    }
}

#[derive(Debug, Error)]
pub enum ParseError {
    #[error("xml parse error: {0}")]
    Xml(#[from] quick_xml::Error),

    #[error("xml deserialize error: {0}")]
    XmlDe(String),

    #[error("xml serialize error: {0}")]
    XmlSe(String),

    #[error("json parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("unrecognized feed format")]
    UnknownFormat,

    #[error("malformed feed: {0}")]
    Malformed(String),
}
