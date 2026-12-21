// Copyright (c) 2002-2026 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

use crate::error::{NetworkError, Result, ViaductError};
use serde::{Deserialize, Serialize};
use url::Url;

/// The Inoreader app registration (`AppId`/`AppKey`) every Reader-API
/// request must carry (Inoreader answers 403 "AppId required!" without
/// it). v4.4.3 resolves it at runtime instead of only from build-time
/// environment variables, so a from-source build can sync without
/// being rebuilt:
///
/// 1. `$XDG_CONFIG_HOME/viaduct/inoreader.json` (fallback
///    `~/.config/viaduct/inoreader.json`):
///    `{"app_id": "…", "app_key": "…"}`
/// 2. Runtime environment: `INOREADER_APP_ID` / `INOREADER_APP_KEY`
/// 3. Build-time environment (`option_env!`, how release builds inject
///    the pair — the NNW `SecretKey` model)
/// 4. Empty strings: every call 403s until one of the above exists.
///
/// A registration is free at <https://www.inoreader.com/developers/>.
#[derive(Clone, PartialEq, Eq)]
pub struct InoreaderAppCredentials {
    pub app_id: String,
    pub app_key: String,
}

/// Debug output shows the app id but never the key.
impl std::fmt::Debug for InoreaderAppCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InoreaderAppCredentials")
            .field("app_id", &self.app_id)
            .field("app_key", &"<redacted>")
            .finish()
    }
}

#[derive(Deserialize)]
struct InoreaderAppConfigFile {
    app_id: String,
    app_key: String,
}

/// Resolve the app registration for one outgoing request. Reads the
/// config file per call (it is a tiny local file, and edits apply
/// without an app restart).
pub fn inoreader_app_credentials() -> InoreaderAppCredentials {
    let from_file =
        std::fs::read_to_string(crate::paths::inoreader_app_config_path().unwrap_or_default())
            .ok()
            .and_then(|json| parse_app_config(&json));
    resolve_app_credentials(
        from_file,
        |key| std::env::var(key).ok().filter(|v| !v.is_empty()),
        (
            option_env!("INOREADER_APP_ID"),
            option_env!("INOREADER_APP_KEY"),
        ),
    )
}

/// Whether a usable registration exists. Callers use this to hand the
/// user an actionable message instead of a doomed network round trip.
pub fn inoreader_app_credentials_configured() -> bool {
    let creds = inoreader_app_credentials();
    !creds.app_id.is_empty() && !creds.app_key.is_empty()
}

fn parse_app_config(json: &str) -> Option<InoreaderAppCredentials> {
    let config: InoreaderAppConfigFile = serde_json::from_str(json).ok()?;
    if config.app_id.is_empty() || config.app_key.is_empty() {
        return None;
    }
    Some(InoreaderAppCredentials {
        app_id: config.app_id,
        app_key: config.app_key,
    })
}

/// Pure resolution chain, injected so tests never touch the real
/// filesystem or process environment.
fn resolve_app_credentials(
    from_file: Option<InoreaderAppCredentials>,
    env: impl Fn(&str) -> Option<String>,
    build: (Option<&str>, Option<&str>),
) -> InoreaderAppCredentials {
    if let Some(config) = from_file {
        return config;
    }
    if let (Some(app_id), Some(app_key)) = (env("INOREADER_APP_ID"), env("INOREADER_APP_KEY")) {
        return InoreaderAppCredentials { app_id, app_key };
    }
    InoreaderAppCredentials {
        app_id: build.0.unwrap_or_default().to_string(),
        app_key: build.1.unwrap_or_default().to_string(),
    }
}

/// The Reader API services Viaduct syncs with (NNW `ReaderAPIVariant`).
/// They speak the same protocol and differ in a few places: where the
/// API lives (a fixed host, or the user's own server for FreshRSS),
/// whether requests carry Inoreader's app registration, and how The Old
/// Reader writes item ids. NNW's `generic` case has no sign-in of its
/// own there either, so it isn't offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReaderAPIVariant {
    Inoreader,
    FreshRSS,
    BazQux,
    TheOldReader,
}

impl ReaderAPIVariant {
    /// Every variant, in the order the backend sniff and the menus use.
    pub const ALL: [ReaderAPIVariant; 4] = [
        Self::Inoreader,
        Self::FreshRSS,
        Self::BazQux,
        Self::TheOldReader,
    ];

    /// The fixed API host, or `None` for FreshRSS, whose API is on the
    /// user's own server.
    pub fn host(&self) -> Option<&'static str> {
        match self {
            Self::Inoreader => Some("https://www.inoreader.com"),
            Self::BazQux => Some("https://bazqux.com"),
            Self::TheOldReader => Some("https://theoldreader.com"),
            Self::FreshRSS => None,
        }
    }

    /// Whether the user supplies the server address.
    pub fn needs_endpoint(&self) -> bool {
        self.host().is_none()
    }

    /// The service's name as NetNewsWire shows it.
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Inoreader => "Inoreader",
            Self::FreshRSS => "FreshRSS",
            Self::BazQux => "BazQux",
            Self::TheOldReader => "The Old Reader",
        }
    }

    /// The Secret Service id the account's login is stored under. Also
    /// the prefix of the account's sync markers in `db_info` (Inoreader
    /// keeps the unprefixed names it always had; see `db_info_key`).
    pub fn keyring_id(&self) -> &'static str {
        match self {
            Self::Inoreader => "inoreader",
            Self::FreshRSS => "freshrss",
            Self::BazQux => "bazqux",
            Self::TheOldReader => "theoldreader",
        }
    }

    /// The variant stored under `id`, the inverse of [`Self::keyring_id`].
    pub fn from_keyring_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.keyring_id() == id)
    }

    /// Whether requests carry Inoreader's `AppId`/`AppKey` pair. Only
    /// Inoreader asks for one.
    pub fn sends_app_credentials(&self) -> bool {
        *self == Self::Inoreader
    }

    /// Whether item ids are the long-form hex of a 64-bit integer, which
    /// Viaduct stores as the signed decimal. The Old Reader's ids are
    /// opaque hex strings that are used as they are.
    pub fn uses_numeric_item_ids(&self) -> bool {
        *self != Self::TheOldReader
    }

    /// The API base for `endpoint`, the address the user typed for a
    /// variant without a fixed host. FreshRSS serves the Reader API at
    /// `/api/greader.php` under its base URL; an address that already
    /// names it is kept, and a bare server address gets it appended. A
    /// fixed-host variant ignores `endpoint`.
    pub fn api_base_url(&self, endpoint: Option<&str>) -> Option<Url> {
        if let Some(host) = self.host() {
            return Url::parse(host).ok();
        }
        let mut text = endpoint?.trim().to_string();
        if text.is_empty() {
            return None;
        }
        if !text.contains("://") {
            text = format!("https://{text}");
        }
        while text.ends_with('/') {
            text.pop();
        }
        if !text.ends_with("/greader.php") {
            if !text.ends_with("/api") {
                text.push_str("/api");
            }
            text.push_str("/greader.php");
        }
        let url = Url::parse(&text).ok()?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
            return None;
        }
        Some(url)
    }
}

/// `path` (an endpoint's absolute path, `/reader/api/0/token`) appended
/// to the API base's path, as NNW's `appendingPathComponent` does.
/// `Url::join` would replace the base's path instead, dropping
/// FreshRSS's `/api/greader.php`.
fn join_endpoint(base: &Url, path: &str) -> Url {
    let mut url = base.clone();
    let joined = format!("{}{}", base.path().trim_end_matches('/'), path);
    url.set_path(&joined);
    url.set_query(None);
    url
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReaderAPITag {
    pub id: String,
    pub sortid: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReaderAPITagContainer {
    pub tags: Vec<ReaderAPITag>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReaderAPISubscription {
    #[serde(rename = "id")]
    pub feed_id: String,
    pub title: String,
    pub categories: Vec<ReaderAPITag>,
    pub url: String,
    #[serde(rename = "htmlUrl")]
    pub html_url: Option<String>,
    #[serde(rename = "iconUrl")]
    pub icon_url: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReaderAPISubscriptionContainer {
    pub subscriptions: Vec<ReaderAPISubscription>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReaderAPIQuickAddResult {
    #[serde(rename = "numResults")]
    pub num_results: i32,
    #[serde(rename = "streamId")]
    pub stream_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReaderAPIReference {
    #[serde(rename = "id")]
    pub item_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReaderAPIReferenceWrapper {
    #[serde(rename = "itemRefs")]
    pub item_refs: Vec<ReaderAPIReference>,
    pub continuation: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReaderAPIEntry {
    #[serde(rename = "id")]
    pub article_id: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub summary: ReaderAPIEntrySummary,
    #[serde(rename = "published")]
    pub published_timestamp: Option<f64>,
    #[serde(rename = "alternate")]
    pub alternates: Option<Vec<ReaderAPIEntryAlternate>>,
    pub categories: Option<Vec<String>>,
    pub origin: ReaderAPIEntryOrigin,
}

impl ReaderAPIEntry {
    pub fn unique_id(&self) -> String {
        self.unique_id_for(ReaderAPIVariant::Inoreader)
    }

    /// The stored id for this entry on `variant`'s server (NNW
    /// `uniqueID(variant:)`): the signed decimal of the hex item id, or
    /// for The Old Reader, whose ids aren't numbers, the id itself.
    pub fn unique_id_for(&self, variant: ReaderAPIVariant) -> String {
        // Should look something like "tag:google.com,2005:reader/item/00058b10ce338909"
        let id_part = self
            .article_id
            .split('/')
            .next_back()
            .unwrap_or(&self.article_id);
        if !variant.uses_numeric_item_ids() {
            return id_part.to_string();
        }

        // Convert hex representation back to integer and then a string
        // representation. Parse unsigned, then reinterpret the bit
        // pattern as signed (NNW `1df4cf7d3`): the hex form is the
        // two's-complement encoding of a possibly-negative int64, and
        // the signed decimal is the canonical uniqueID every other
        // conversion starts from. A signed parse would return None on
        // high-bit IDs and leak the whole tag string through as the ID.
        if let Ok(id_number) = u64::from_str_radix(id_part, 16) {
            (id_number as i64).to_string()
        } else {
            id_part.to_string()
        }
    }
}

/// Long-form item parameter for an articleID —
/// `tag:google.com,2005:reader/item/000000000004c608`. The long form is
/// zero-padded 16-digit hex, two's complement for negative IDs. Returns
/// `None` for an articleID that can't be encoded, which callers skip
/// (NNW's `itemIDParameter`, `0833627ee`: the old encoding was
/// sign-blind and unpadded, sending negative IDs through raw). The Old
/// Reader's ids aren't numbers and go through as they are, as in NNW.
fn item_id_parameter(variant: ReaderAPIVariant, article_id: &str) -> Option<String> {
    if !variant.uses_numeric_item_ids() {
        return Some(format!("tag:google.com,2005:reader/item/{article_id}"));
    }
    let id_value: i64 = article_id.parse().ok()?;
    Some(format!(
        "tag:google.com,2005:reader/item/{:016x}",
        id_value.cast_unsigned()
    ))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReaderAPIEntrySummary {
    pub content: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReaderAPIEntryOrigin {
    #[serde(rename = "streamId")]
    pub stream_id: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReaderAPIEntryAlternate {
    #[serde(rename = "href")]
    pub url: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReaderAPIEntryWrapper {
    #[serde(rename = "items")]
    pub entries: Vec<ReaderAPIEntry>,
}

enum ReaderAPIEndpoints {
    Login,
    Token,
    DisableTag,
    RenameTag,
    TagList,
    SubscriptionList,
    SubscriptionEdit,
    SubscriptionAdd,
    Contents,
    ItemIds,
    EditTag,
    SubscriptionImport,
}

impl ReaderAPIEndpoints {
    fn path(&self) -> &'static str {
        match self {
            Self::Login => "/accounts/ClientLogin",
            Self::Token => "/reader/api/0/token",
            Self::DisableTag => "/reader/api/0/disable-tag",
            Self::RenameTag => "/reader/api/0/rename-tag",
            Self::TagList => "/reader/api/0/tag/list",
            Self::SubscriptionList => "/reader/api/0/subscription/list",
            Self::SubscriptionEdit => "/reader/api/0/subscription/edit",
            Self::SubscriptionAdd => "/reader/api/0/subscription/quickadd",
            Self::Contents => "/reader/api/0/stream/items/contents",
            Self::ItemIds => "/reader/api/0/stream/items/ids",
            Self::EditTag => "/reader/api/0/edit-tag",
            Self::SubscriptionImport => "/reader/api/0/subscription/import",
        }
    }
}

pub enum ItemIDType {
    Unread,
    Starred,
    AllForAccount,
    AllForFeed,
}

/// Inoreader's per-zone API usage, reported on most responses. Zone 1 is
/// reads. Port of NNW `ReaderAPIUsageLimits` (`2cd0e1781`).
/// <https://www.inoreader.com/developers/rate-limiting>
#[derive(Debug, Clone)]
pub struct ReaderAPIUsageLimits {
    pub zone1_usage: i64,
    pub zone1_limit: i64,
    /// When the daily limits reset: now + `X-Reader-Limits-Reset-After`
    /// (defaulting to 24 h when the header is absent, like upstream).
    pub reset_at: chrono::DateTime<chrono::Utc>,
}

/// Etag / Last-Modified pair sent as the account-level conditional GET on
/// the subscription and tag lists (the shape of NNW
/// `HTTPConditionalGetInfo`, keyed "subscriptions" / "tags" there; we
/// persist both under `db_info` keys).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConditionalGetHeaders {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// Result of a conditional-GET list call. `items: None` means 304 Not
/// Modified: the caller must skip the reconcile rather than treat the
/// list as empty, exactly why NNW's caller returns nil there.
pub struct ReaderAPIListResult<T> {
    pub items: Option<Vec<T>>,
    /// Headers to store for the next conditional GET. Unpopulated after
    /// a 304.
    pub conditional_get: ConditionalGetHeaders,
}

/// Inoreader's rate-limit response headers.
mod usage_limit_header {
    pub const ZONE1_USAGE: &str = "X-Reader-Zone1-Usage";
    pub const ZONE1_LIMIT: &str = "X-Reader-Zone1-Limit";
    pub const RESET_AFTER: &str = "X-Reader-Limits-Reset-After";
}

/// Upstream's fallback when `X-Reader-Limits-Reset-After` is absent
/// (NNW `defaultUsageLimitsResetAfter`): one day, the limits' natural
/// reset cadence.
const DEFAULT_USAGE_LIMITS_RESET_AFTER_SECS: i64 = 60 * 60 * 24;

fn header_string(
    headers: &reqwest::header::HeaderMap,
    name: impl reqwest::header::AsHeaderName,
) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn header_i64(
    headers: &reqwest::header::HeaderMap,
    name: impl reqwest::header::AsHeaderName,
) -> Option<i64> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<i64>().ok())
}

/// Pure parse of the usage-limit header triple; `None` unless both usage
/// and a positive limit are present (upstream guards `limit > 0` too).
fn parse_usage_limits(
    headers: &reqwest::header::HeaderMap,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<ReaderAPIUsageLimits> {
    let zone1_usage = header_i64(headers, usage_limit_header::ZONE1_USAGE)?;
    let zone1_limit = header_i64(headers, usage_limit_header::ZONE1_LIMIT)?;
    if zone1_limit <= 0 {
        return None;
    }
    let reset_after = header_i64(headers, usage_limit_header::RESET_AFTER)
        .unwrap_or(DEFAULT_USAGE_LIMITS_RESET_AFTER_SECS)
        .max(0);
    Some(ReaderAPIUsageLimits {
        zone1_usage,
        zone1_limit,
        reset_at: now + chrono::Duration::seconds(reset_after),
    })
}

/// The sync pause's fallback when a 429 omits (or sends an unusable)
/// `Retry-After`: one hour, NNW `SyncRateLimiter.defaultRetryAfter`
/// (`fafd5bd80`). Deliberately longer than the feed fetcher's 10-minute
/// 429 cooldown (`c9bd65b1f`): this quota is shared per application, not
/// per feed, so backing off harder is the point.
pub(crate) const SYNC_DEFAULT_RETRY_AFTER_SECS: i64 = 60 * 60;

/// Parsed `Retry-After` for the sync pause; the 1-hour default applies
/// when the header is absent, unparseable, or non-positive. (An HTTP-date
/// form is legal but not parsed, matching the feed fetcher's handling.)
fn sync_retry_after_secs(headers: &reqwest::header::HeaderMap) -> u64 {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|secs| *secs > 0)
        .unwrap_or(SYNC_DEFAULT_RETRY_AFTER_SECS) as u64
}

/// Map a non-success response onto the error type, preserving a real 429's
/// identity and parsed Retry-After so the sync delegate can arm its pause.
/// Every other status becomes `HttpStatus`, carrying the capped log
/// excerpt of the error body (NNW `49dbebf67` — the body often says what
/// the server didn't like; auth-shaped endpoints map to
/// `NetworkError::Auth` at their own call sites), so only a genuine 429
/// ever arms the pause. Classification keys on the status only, never
/// the body.
async fn status_error(resp: reqwest::Response) -> ViaductError {
    let status = resp.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        ViaductError::Network(NetworkError::RateLimited {
            retry_after_secs: sync_retry_after_secs(resp.headers()),
        })
    } else {
        let response_body = crate::network::http::read_error_body_excerpt(resp).await;
        ViaductError::Network(NetworkError::HttpStatus {
            status: status.as_u16(),
            response_body,
        })
    }
}

/// Attach stored conditional-GET markers to a list request.
fn apply_conditional_get(
    request: reqwest::RequestBuilder,
    conditional_get: &ConditionalGetHeaders,
) -> reqwest::RequestBuilder {
    let request = match &conditional_get.etag {
        Some(etag) => request.header(reqwest::header::IF_NONE_MATCH, etag),
        None => request,
    };
    match &conditional_get.last_modified {
        Some(last_modified) => request.header(reqwest::header::IF_MODIFIED_SINCE, last_modified),
        None => request,
    }
}

/// Extract the next round's markers from a list response. Missing headers
/// become `None`, which sends nothing next time (a full GET, like
/// upstream's `HTTPConditionalGetInfo` with absent values).
fn conditional_get_from_response(headers: &reqwest::header::HeaderMap) -> ConditionalGetHeaders {
    ConditionalGetHeaders {
        etag: header_string(headers, reqwest::header::ETAG),
        last_modified: header_string(headers, reqwest::header::LAST_MODIFIED),
    }
}

pub struct ReaderAPICaller {
    client: reqwest::Client,
    variant: ReaderAPIVariant,
    /// Where the API lives: the variant's fixed host, or the user's
    /// server for FreshRSS (`None` until one is set). Settable so an
    /// account whose address changes keeps the same caller.
    base_url: std::sync::RwLock<Option<Url>>,
    access_token: tokio::sync::RwLock<Option<String>>,
    /// Most recent Zone 1 usage report, refreshed from the rate-limit
    /// headers on every sync-path response. `None` for services that
    /// don't send them.
    usage_limits: tokio::sync::RwLock<Option<ReaderAPIUsageLimits>>,
}

/// The `Authorization` value for a ClientLogin token, marked sensitive
/// so HTTP debug output doesn't print it.
fn google_login(auth_token: &str) -> reqwest::header::HeaderValue {
    let text = format!("GoogleLogin auth={auth_token}");
    crate::network::http::sensitive_header(&text)
        .unwrap_or_else(|| reqwest::header::HeaderValue::from_static("GoogleLogin auth="))
}

impl ReaderAPICaller {
    /// A caller for a fixed-host variant. A FreshRSS caller made this way
    /// has no server until [`Self::set_endpoint`] gives it one.
    pub fn new(variant: ReaderAPIVariant) -> Self {
        Self::with_base_url(variant, variant.api_base_url(None))
    }

    /// A caller for `variant` at `endpoint`, the server address the user
    /// typed (ignored for a fixed-host variant).
    pub fn with_endpoint(variant: ReaderAPIVariant, endpoint: Option<&str>) -> Self {
        Self::with_base_url(variant, variant.api_base_url(endpoint))
    }

    fn with_base_url(variant: ReaderAPIVariant, base_url: Option<Url>) -> Self {
        Self {
            client: crate::network::http::build_api_client()
                .unwrap_or_else(|_| reqwest::Client::new()),
            variant,
            base_url: std::sync::RwLock::new(base_url),
            access_token: tokio::sync::RwLock::new(None),
            usage_limits: tokio::sync::RwLock::new(None),
        }
    }

    /// Record the usage-limit headers of a response, if present. Mirrors
    /// NNW `noteUsageLimits(from:)`.
    fn note_usage_limits(&self, headers: &reqwest::header::HeaderMap) {
        if let Some(limits) = parse_usage_limits(headers, chrono::Utc::now())
            && let Ok(mut slot) = self.usage_limits.try_write()
        {
            *slot = Some(limits);
        }
    }

    /// The latest usage report, if any.
    pub async fn usage_limits(&self) -> Option<ReaderAPIUsageLimits> {
        self.usage_limits.read().await.clone()
    }

    pub fn variant(&self) -> ReaderAPIVariant {
        self.variant
    }

    /// Point a user-hosted variant at `endpoint`. Returns whether the
    /// address changed; a change drops the cached edit token, which
    /// belongs to the old server.
    pub fn set_endpoint(&self, endpoint: &str) -> bool {
        let url = self.variant.api_base_url(Some(endpoint));
        let changed = {
            let Ok(mut slot) = self.base_url.write() else {
                return false;
            };
            if *slot == url {
                false
            } else {
                *slot = url;
                true
            }
        };
        if changed && let Ok(mut token) = self.access_token.try_write() {
            *token = None;
        }
        changed
    }

    /// The API base, or an error when a FreshRSS account has no server.
    pub fn api_base_url(&self) -> Result<Url> {
        self.base_url
            .read()
            .ok()
            .and_then(|url| url.clone())
            .ok_or_else(|| {
                ViaductError::Network(NetworkError::Auth(format!(
                    "no {} server address is set",
                    self.variant.display_name()
                )))
            })
    }

    fn endpoint_url(&self, endpoint: ReaderAPIEndpoints) -> Result<Url> {
        Ok(join_endpoint(&self.api_base_url()?, endpoint.path()))
    }

    fn add_variant_headers(&self, mut request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.variant.sends_app_credentials() {
            // v4.4.3: resolved per request (config file → runtime env →
            // build-time env → empty); see inoreader_app_credentials.
            let creds = inoreader_app_credentials();
            request = request.header("AppId", creds.app_id);
            request = match crate::network::http::sensitive_header(&creds.app_key) {
                Some(value) => request.header("AppKey", value),
                None => request.header("AppKey", creds.app_key),
            };
        }
        request
    }

    pub async fn validate_credentials(&self, username: &str, password: &str) -> Result<String> {
        let url = self.endpoint_url(ReaderAPIEndpoints::Login)?;

        let mut request = self
            .client
            .post(url)
            .form(&[("Email", username), ("Passwd", password)]);

        request = self.add_variant_headers(request);

        let resp = request
            .send()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;

        if !resp.status().is_success() {
            return Err(ViaductError::Network(NetworkError::Auth(format!(
                "login rejected with HTTP {}",
                resp.status()
            ))));
        }

        let body = resp
            .text()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;

        for line in body.lines() {
            if let Some(auth) = line.strip_prefix("Auth=") {
                return Ok(auth.to_string());
            }
        }

        Err(ViaductError::Network(NetworkError::Auth(
            "login response carried no Auth token".to_string(),
        )))
    }

    pub async fn request_authorization_token(&self, auth_token: &str) -> Result<String> {
        {
            let token = self.access_token.read().await;
            if let Some(t) = &*token {
                return Ok(t.clone());
            }
        }

        let url = self.endpoint_url(ReaderAPIEndpoints::Token)?;
        let mut request = self
            .client
            .get(url)
            .header("Authorization", google_login(auth_token));

        request = self.add_variant_headers(request);

        let resp = request
            .send()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;

        // Check status before caching: an error page (401 expired auth, 5xx)
        // must not be stored as the edit token, or every later write reuses
        // the garbage token until the process restarts. Mirrors the guard in
        // validate_credentials.
        if !resp.status().is_success() {
            return Err(ViaductError::Network(NetworkError::Auth(format!(
                "edit-token request returned HTTP {}",
                resp.status()
            ))));
        }

        let token = resp
            .text()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?
            .trim()
            .to_string();

        if token.is_empty() {
            return Err(ViaductError::Network(NetworkError::Auth(
                "edit-token response was empty".to_string(),
            )));
        }

        let mut write_token = self.access_token.write().await;
        *write_token = Some(token.clone());
        Ok(token)
    }

    /// Sends a token-authenticated request, dropping the cached edit token
    /// and retrying once on 401/403. Port of NNW `withWriteToken`.
    ///
    /// Inoreader's edit tokens are short-lived but we cache ours for the
    /// life of the process, so a token that expired mid-session used to
    /// fail every write (and the article-body fetch) until the app was
    /// restarted. `build` receives the token and returns the finished
    /// request; it runs a second time on the retry so the fresh token
    /// reaches the body, where these endpoints expect it as `T`.
    async fn with_write_token<F>(&self, auth_token: &str, build: F) -> Result<reqwest::Response>
    where
        F: Fn(String) -> reqwest::RequestBuilder,
    {
        let token = self.request_authorization_token(auth_token).await?;
        let resp = build(token)
            .send()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;

        let status = resp.status();
        if status != reqwest::StatusCode::UNAUTHORIZED && status != reqwest::StatusCode::FORBIDDEN {
            return Ok(resp);
        }

        *self.access_token.write().await = None;
        let fresh = self.request_authorization_token(auth_token).await?;
        build(fresh)
            .send()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))
    }

    pub async fn retrieve_subscriptions(
        &self,
        auth_token: &str,
        conditional_get: &ConditionalGetHeaders,
    ) -> Result<ReaderAPIListResult<ReaderAPISubscription>> {
        let url = self.endpoint_url(ReaderAPIEndpoints::SubscriptionList)?;
        let request = self
            .client
            .get(url)
            .query(&[("output", "json")])
            .header("Authorization", google_login(auth_token));

        let request = apply_conditional_get(request, conditional_get);
        let request = self.add_variant_headers(request);

        let resp = request
            .send()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;

        // A 304 comes back with an empty body: report it as no list so the
        // caller skips the reconcile (NNW returns nil for the same reason).
        if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(ReaderAPIListResult {
                items: None,
                conditional_get: ConditionalGetHeaders::default(),
            });
        }
        if !resp.status().is_success() {
            return Err(status_error(resp).await);
        }
        self.note_usage_limits(resp.headers());
        let next_conditional_get = conditional_get_from_response(resp.headers());

        let container: ReaderAPISubscriptionContainer = resp
            .json()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;
        Ok(ReaderAPIListResult {
            items: Some(container.subscriptions),
            conditional_get: next_conditional_get,
        })
    }

    pub async fn retrieve_tags(
        &self,
        auth_token: &str,
        conditional_get: &ConditionalGetHeaders,
    ) -> Result<ReaderAPIListResult<ReaderAPITag>> {
        let url = self.endpoint_url(ReaderAPIEndpoints::TagList)?;
        let request = self
            .client
            .get(url)
            .query(&[("output", "json")])
            .header("Authorization", google_login(auth_token));

        let request = if self.variant == ReaderAPIVariant::Inoreader {
            // Inoreader alone lists tag types (folders vs. labels) on request.
            request.query(&[("types", "1")])
        } else {
            request
        };

        let request = apply_conditional_get(request, conditional_get);
        let request = self.add_variant_headers(request);

        let resp = request
            .send()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;

        if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(ReaderAPIListResult {
                items: None,
                conditional_get: ConditionalGetHeaders::default(),
            });
        }
        if !resp.status().is_success() {
            return Err(status_error(resp).await);
        }
        self.note_usage_limits(resp.headers());
        let next_conditional_get = conditional_get_from_response(resp.headers());

        let container: ReaderAPITagContainer = resp
            .json()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;
        Ok(ReaderAPIListResult {
            items: Some(container.tags),
            conditional_get: next_conditional_get,
        })
    }

    pub async fn create_subscription(
        &self,
        auth_token: &str,
        url: &str,
    ) -> Result<ReaderAPISubscription> {
        let endpoint = self.endpoint_url(ReaderAPIEndpoints::SubscriptionAdd)?;

        let resp = self
            .with_write_token(auth_token, |token| {
                let request = self
                    .client
                    .post(endpoint.clone())
                    .header("Authorization", google_login(auth_token))
                    .form(&[("T", token), ("quickadd", url.to_string())]);
                self.add_variant_headers(request)
            })
            .await?;

        let result: ReaderAPIQuickAddResult = resp
            .json()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;

        if result.num_results == 0 {
            return Err(ViaductError::Network(NetworkError::NoFeedFound));
        }

        let subscriptions = self
            .retrieve_subscriptions(auth_token, &ConditionalGetHeaders::default())
            .await?
            .items
            .unwrap_or_default();
        subscriptions
            .into_iter()
            .find(|s| s.feed_id == result.stream_id)
            .ok_or_else(|| ViaductError::Network(NetworkError::NoFeedFound))
    }

    pub async fn delete_subscription(&self, auth_token: &str, subscription_id: &str) -> Result<()> {
        let endpoint = self.endpoint_url(ReaderAPIEndpoints::SubscriptionEdit)?;

        let resp = self
            .with_write_token(auth_token, |token| {
                let request = self
                    .client
                    .post(endpoint.clone())
                    .header("Authorization", google_login(auth_token))
                    .form(&[
                        ("T", token),
                        ("s", subscription_id.to_string()),
                        ("ac", "unsubscribe".to_string()),
                    ]);
                self.add_variant_headers(request)
            })
            .await?;

        if !resp.status().is_success() {
            return Err(status_error(resp).await);
        }
        Ok(())
    }

    async fn change_subscription(
        &self,
        auth_token: &str,
        subscription_id: &str,
        remove_tag_name: Option<&str>,
        add_tag_name: Option<&str>,
        title: Option<&str>,
    ) -> Result<()> {
        let endpoint = self.endpoint_url(ReaderAPIEndpoints::SubscriptionEdit)?;

        let resp = self
            .with_write_token(auth_token, |token| {
                let mut params = vec![
                    ("T", token),
                    ("s", subscription_id.to_string()),
                    ("ac", "edit".to_string()),
                ];

                if let Some(name) = remove_tag_name {
                    params.push(("r", format!("user/-/label/{}", name)));
                }
                if let Some(name) = add_tag_name {
                    params.push(("a", format!("user/-/label/{}", name)));
                }
                if let Some(t) = title {
                    params.push(("t", t.to_string()));
                }

                let request = self
                    .client
                    .post(endpoint.clone())
                    .header("Authorization", google_login(auth_token))
                    .form(&params);
                self.add_variant_headers(request)
            })
            .await?;

        if !resp.status().is_success() {
            return Err(status_error(resp).await);
        }
        Ok(())
    }

    pub async fn rename_subscription(
        &self,
        auth_token: &str,
        subscription_id: &str,
        new_name: &str,
    ) -> Result<()> {
        self.change_subscription(auth_token, subscription_id, None, None, Some(new_name))
            .await
    }

    pub async fn create_tagging(
        &self,
        auth_token: &str,
        subscription_id: &str,
        tag_name: &str,
    ) -> Result<()> {
        self.change_subscription(auth_token, subscription_id, None, Some(tag_name), None)
            .await
    }

    pub async fn delete_tagging(
        &self,
        auth_token: &str,
        subscription_id: &str,
        tag_name: &str,
    ) -> Result<()> {
        self.change_subscription(auth_token, subscription_id, Some(tag_name), None, None)
            .await
    }

    pub async fn move_subscription(
        &self,
        auth_token: &str,
        subscription_id: &str,
        source_tag: &str,
        dest_tag: &str,
    ) -> Result<()> {
        self.change_subscription(
            auth_token,
            subscription_id,
            Some(source_tag),
            Some(dest_tag),
            None,
        )
        .await
    }

    pub async fn rename_tag(&self, auth_token: &str, old_name: &str, new_name: &str) -> Result<()> {
        let endpoint = self.endpoint_url(ReaderAPIEndpoints::RenameTag)?;

        let resp = self
            .with_write_token(auth_token, |token| {
                let request = self
                    .client
                    .post(endpoint.clone())
                    .header("Authorization", google_login(auth_token))
                    .form(&[
                        ("T", token),
                        ("s", format!("user/-/label/{}", old_name)),
                        ("dest", format!("user/-/label/{}", new_name)),
                    ]);
                self.add_variant_headers(request)
            })
            .await?;

        if !resp.status().is_success() {
            return Err(status_error(resp).await);
        }
        Ok(())
    }

    pub async fn delete_tag(&self, auth_token: &str, folder_external_id: &str) -> Result<()> {
        let endpoint = self.endpoint_url(ReaderAPIEndpoints::DisableTag)?;

        let resp = self
            .with_write_token(auth_token, |token| {
                let request = self
                    .client
                    .post(endpoint.clone())
                    .header("Authorization", google_login(auth_token))
                    .form(&[("T", token), ("s", folder_external_id.to_string())]);
                self.add_variant_headers(request)
            })
            .await?;

        if !resp.status().is_success() {
            return Err(status_error(resp).await);
        }
        Ok(())
    }

    pub async fn retrieve_entries(
        &self,
        auth_token: &str,
        article_ids: &[String],
    ) -> Result<Vec<ReaderAPIEntry>> {
        if article_ids.is_empty() {
            return Ok(Vec::new());
        }

        let endpoint = self.endpoint_url(ReaderAPIEndpoints::Contents)?;

        let resp = self
            .with_write_token(auth_token, |token| {
                let mut params = vec![
                    ("T".to_string(), token),
                    ("output".to_string(), "json".to_string()),
                ];

                for id in article_ids {
                    // Inoreader (and others) often want hex IDs for some reason in these calls.
                    // NNW converts decimal IDs to hex.
                    if let Some(param) = item_id_parameter(self.variant, id) {
                        params.push(("i".to_string(), param));
                    }
                }

                let request = self
                    .client
                    .post(endpoint.clone())
                    .header("Authorization", google_login(auth_token))
                    .form(&params);
                self.add_variant_headers(request)
            })
            .await?;

        if !resp.status().is_success() {
            return Err(status_error(resp).await);
        }
        self.note_usage_limits(resp.headers());

        let wrapper: ReaderAPIEntryWrapper = resp
            .json()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;
        Ok(wrapper.entries)
    }

    pub async fn retrieve_item_ids(
        &self,
        auth_token: &str,
        request_type: ItemIDType,
        feed_id: Option<&str>,
    ) -> Result<Vec<String>> {
        self.retrieve_item_ids_since(auth_token, request_type, feed_id, None)
            .await
    }

    /// [`Self::retrieve_item_ids`] limited to items newer than `since`
    /// (Unix seconds, the Reader API's `ot`), for the all-items lists
    /// (NNW's `allForAccount` fetch since the last article fetch).
    pub async fn retrieve_item_ids_since(
        &self,
        auth_token: &str,
        request_type: ItemIDType,
        feed_id: Option<&str>,
        since: Option<i64>,
    ) -> Result<Vec<String>> {
        let mut results = Vec::new();
        let mut continuation: Option<String> = None;

        loop {
            let mut query = vec![("n", "1000".to_string()), ("output", "json".to_string())];

            match request_type {
                ItemIDType::AllForAccount => {
                    query.push(("s", "user/-/state/com.google/reading-list".to_string()));
                }
                ItemIDType::AllForFeed => {
                    if let Some(fid) = feed_id {
                        query.push(("s", fid.to_string()));
                    } else {
                        return Err(ViaductError::Network(NetworkError::RateLimited {
                            retry_after_secs: 0,
                        }));
                    }
                }
                ItemIDType::Unread => {
                    query.push(("s", "user/-/state/com.google/reading-list".to_string()));
                    query.push(("xt", "user/-/state/com.google/read".to_string()));
                }
                ItemIDType::Starred => {
                    query.push(("s", "user/-/state/com.google/starred".to_string()));
                }
            }

            if let Some(since) = since
                && matches!(
                    request_type,
                    ItemIDType::AllForAccount | ItemIDType::AllForFeed
                )
            {
                query.push(("ot", since.to_string()));
            }
            if let Some(c) = &continuation {
                query.push(("c", c.clone()));
            }

            let url = self.endpoint_url(ReaderAPIEndpoints::ItemIds)?;
            let mut request = self
                .client
                .get(url)
                .query(&query)
                .header("Authorization", google_login(auth_token));

            request = self.add_variant_headers(request);

            let resp = request
                .send()
                .await
                .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;

            if !resp.status().is_success() {
                return Err(status_error(resp).await);
            }
            self.note_usage_limits(resp.headers());

            let wrapper: ReaderAPIReferenceWrapper = resp
                .json()
                .await
                .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;

            for reference in wrapper.item_refs {
                results.push(reference.item_id);
            }

            continuation = wrapper.continuation;
            if continuation.is_none() {
                break;
            }
        }

        Ok(results)
    }

    pub async fn update_state_to_entries(
        &self,
        auth_token: &str,
        article_ids: &[String],
        state: &str,
        add: bool,
    ) -> Result<()> {
        if article_ids.is_empty() {
            return Ok(());
        }

        let endpoint = self.endpoint_url(ReaderAPIEndpoints::EditTag)?;

        let action = if add { "a" } else { "r" };

        let resp = self
            .with_write_token(auth_token, |token| {
                let mut params = vec![
                    ("T".to_string(), token),
                    (action.to_string(), state.to_string()),
                ];

                for id in article_ids {
                    if let Some(param) = item_id_parameter(self.variant, id) {
                        params.push(("i".to_string(), param));
                    }
                }

                let request = self
                    .client
                    .post(endpoint.clone())
                    .header("Authorization", google_login(auth_token))
                    .form(&params);
                self.add_variant_headers(request)
            })
            .await?;

        if !resp.status().is_success() {
            return Err(status_error(resp).await);
        }
        self.note_usage_limits(resp.headers());
        Ok(())
    }

    pub async fn import_opml(&self, auth_token: &str, opml_data: &[u8]) -> Result<()> {
        let endpoint = self.endpoint_url(ReaderAPIEndpoints::SubscriptionImport)?;

        let mut request = self
            .client
            .post(endpoint)
            .header("Authorization", google_login(auth_token))
            .header("Content-Type", "text/xml")
            .body(opml_data.to_vec());

        request = self.add_variant_headers(request);

        let resp = request
            .send()
            .await
            .map_err(|e| ViaductError::Network(NetworkError::Http(e)))?;

        if !resp.status().is_success() {
            return Err(status_error(resp).await);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn app_credentials_debug_hides_the_key() {
        let creds = InoreaderAppCredentials {
            app_id: "1000".into(),
            app_key: "synthetic-key".into(),
        };
        let shown = format!("{creds:?}");
        assert!(shown.contains("1000"));
        assert!(!shown.contains("synthetic-key"), "{shown}");
    }

    use super::*;

    #[test]
    fn app_config_file_parses_and_rejects_empty_fields() {
        let good = parse_app_config(r#"{"app_id": "1000001414", "app_key": "kk18irx"}"#);
        assert_eq!(
            good,
            Some(InoreaderAppCredentials {
                app_id: "1000001414".to_string(),
                app_key: "kk18irx".to_string(),
            })
        );
        // An empty field falls through the chain rather than sending a
        // half registration that would 403 anyway.
        assert_eq!(
            parse_app_config(r#"{"app_id": "", "app_key": "kk18irx"}"#),
            None
        );
        assert_eq!(parse_app_config("not json"), None);
    }

    #[test]
    fn app_credentials_resolution_prefers_file_then_env_then_build() {
        let file = || {
            Some(InoreaderAppCredentials {
                app_id: "from-file".to_string(),
                app_key: "file-key".to_string(),
            })
        };
        let no_file = || None;
        let env_with = |_: &str| Some("from-env".to_string());
        let env_none = |_: &str| None;

        // 1. Config file wins over everything.
        assert_eq!(
            resolve_app_credentials(file(), env_with, (Some("build"), Some("build"))),
            InoreaderAppCredentials {
                app_id: "from-file".to_string(),
                app_key: "file-key".to_string(),
            }
        );
        // 2. Runtime env wins over build-time env.
        assert_eq!(
            resolve_app_credentials(no_file(), env_with, (Some("build"), Some("build"))),
            InoreaderAppCredentials {
                app_id: "from-env".to_string(),
                app_key: "from-env".to_string(),
            }
        );
        // 3. Build-time env (the release-injection path).
        assert_eq!(
            resolve_app_credentials(no_file(), env_none, (Some("id"), Some("key"))),
            InoreaderAppCredentials {
                app_id: "id".to_string(),
                app_key: "key".to_string(),
            }
        );
        // 4. Nothing configured: empty strings, exactly what makes
        // `inoreader_app_credentials_configured()` return false.
        let none = resolve_app_credentials(no_file(), env_none, (None, None));
        assert_eq!(none.app_id, "");
        assert_eq!(none.app_key, "");
    }

    fn make_entry(article_id: &str) -> ReaderAPIEntry {
        ReaderAPIEntry {
            article_id: article_id.to_string(),
            title: None,
            author: None,
            summary: ReaderAPIEntrySummary { content: None },
            published_timestamp: None,
            alternates: None,
            categories: None,
            origin: ReaderAPIEntryOrigin {
                stream_id: None,
                title: None,
            },
        }
    }

    #[test]
    fn low_id_converts_to_decimal() {
        let entry = make_entry("tag:google.com,2005:reader/item/00058b10ce338909");
        assert_eq!(entry.unique_id(), "1560279178774793");
    }

    #[test]
    fn high_bit_id_does_not_overflow() {
        // The signed parse in NNW's original returned nil here, leaking
        // the whole tag string through as the ID; ours parsed unsigned
        // and stored a huge positive decimal where the canonical form
        // is the signed reinterpretation.
        let entry = make_entry("tag:google.com,2005:reader/item/ffffffffffffcdef");
        assert_eq!(entry.unique_id(), "-12817");
    }

    #[test]
    fn zero_id() {
        let entry = make_entry("tag:google.com,2005:reader/item/0000000000000000");
        assert_eq!(entry.unique_id(), "0");
    }

    #[test]
    fn non_hex_id_returns_raw_part() {
        let article_id = "tag:google.com,2005:reader/item/notavalidhexvalue";
        let entry = make_entry(article_id);
        assert_eq!(entry.unique_id(), "notavalidhexvalue");
    }

    #[test]
    fn decimal_round_trips_to_original_hex() {
        for hex in ["00058b10ce338909", "ffffffffffffcdef", "0000000000000000"] {
            let entry = make_entry(&format!("tag:google.com,2005:reader/item/{hex}"));
            let decimal = entry.unique_id();
            let value: i64 = decimal.parse().unwrap();
            assert_eq!(format!("{:016x}", value.cast_unsigned()), hex);
        }
    }

    #[test]
    fn item_id_parameter_zero_pads_and_handles_negatives() {
        assert_eq!(
            item_id_parameter(ReaderAPIVariant::Inoreader, "1560279178774793").unwrap(),
            "tag:google.com,2005:reader/item/00058b10ce338909"
        );
        // NNW `0833627ee`: negative IDs encode as two's complement, not
        // raw, and the form is always 16 digits.
        assert_eq!(
            item_id_parameter(ReaderAPIVariant::Inoreader, "-12817").unwrap(),
            "tag:google.com,2005:reader/item/ffffffffffffcdef"
        );
        assert_eq!(
            item_id_parameter(ReaderAPIVariant::Inoreader, "0").unwrap(),
            "tag:google.com,2005:reader/item/0000000000000000"
        );
        assert_eq!(
            item_id_parameter(ReaderAPIVariant::Inoreader, "feed/not-a-number"),
            None
        );
    }

    fn headers_from(pairs: &[(&str, &str)]) -> reqwest::header::HeaderMap {
        let mut headers = reqwest::header::HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(
                reqwest::header::HeaderName::from_bytes(name.as_bytes()).expect("valid name"),
                reqwest::header::HeaderValue::from_str(value).expect("valid value"),
            );
        }
        headers
    }

    /// NNW `fafd5bd80`: a 429 without a usable `Retry-After` still arms
    /// the pause, for one hour, not the feed fetcher's 10 minutes.
    #[test]
    fn sync_retry_after_defaults_to_one_hour_when_unusable() {
        assert_eq!(
            sync_retry_after_secs(&headers_from(&[("Retry-After", "120")])),
            120
        );
        assert_eq!(
            sync_retry_after_secs(&headers_from(&[])),
            SYNC_DEFAULT_RETRY_AFTER_SECS as u64
        );
        assert_eq!(
            sync_retry_after_secs(&headers_from(&[("Retry-After", "-5")])),
            SYNC_DEFAULT_RETRY_AFTER_SECS as u64
        );
        assert_eq!(
            sync_retry_after_secs(&headers_from(&[("Retry-After", " 90 ")])),
            90
        );
    }

    /// NNW `2cd0e1781`: the Zone 1 triple parses into the usage struct,
    /// with upstream's 24-hour default when the reset header is absent.
    #[test]
    fn usage_limits_parse_from_inoreader_headers() {
        let now = chrono::Utc::now();
        let full = parse_usage_limits(
            &headers_from(&[
                (usage_limit_header::ZONE1_USAGE, "950"),
                (usage_limit_header::ZONE1_LIMIT, "1000"),
                (usage_limit_header::RESET_AFTER, "3600"),
            ]),
            now,
        )
        .expect("parses");
        assert_eq!(full.zone1_usage, 950);
        assert_eq!(full.zone1_limit, 1000);
        assert_eq!(
            (full.reset_at - now).num_minutes(),
            60,
            "reset-after header wins over the default"
        );

        let defaulted = parse_usage_limits(
            &headers_from(&[
                (usage_limit_header::ZONE1_USAGE, "10"),
                (usage_limit_header::ZONE1_LIMIT, "200"),
            ]),
            now,
        )
        .expect("parses");
        assert!(
            (defaulted.reset_at - now).num_seconds() - DEFAULT_USAGE_LIMITS_RESET_AFTER_SECS <= 1,
            "absent reset header falls back to 24 h"
        );
    }

    /// Upstream guards `limit > 0` and requires both usage headers;
    /// a partial or degenerate triple reports nothing rather than a
    /// bogus limit.
    #[test]
    fn usage_limits_require_both_headers_and_positive_limit() {
        let now = chrono::Utc::now();
        assert!(parse_usage_limits(&headers_from(&[]), now).is_none());
        assert!(
            parse_usage_limits(
                &headers_from(&[(usage_limit_header::ZONE1_LIMIT, "100")]),
                now
            )
            .is_none()
        );
        assert!(
            parse_usage_limits(
                &headers_from(&[
                    (usage_limit_header::ZONE1_USAGE, "1"),
                    (usage_limit_header::ZONE1_LIMIT, "0"),
                ]),
                now
            )
            .is_none()
        );
        assert!(
            parse_usage_limits(
                &headers_from(&[
                    (usage_limit_header::ZONE1_USAGE, "1"),
                    (usage_limit_header::ZONE1_LIMIT, "not-a-number"),
                ]),
                now
            )
            .is_none()
        );
    }

    #[test]
    fn conditional_get_round_trips_through_headers() {
        let source = headers_from(&[
            (reqwest::header::ETAG.as_str(), "\"abc-123\""),
            (
                reqwest::header::LAST_MODIFIED.as_str(),
                "Mon, 24 Aug 2026 12:00:00 GMT",
            ),
        ]);
        let extracted = conditional_get_from_response(&source);
        assert_eq!(extracted.etag.as_deref(), Some("\"abc-123\""));
        assert_eq!(
            extracted.last_modified.as_deref(),
            Some("Mon, 24 Aug 2026 12:00:00 GMT")
        );

        // The markers ride the next request as the conditional-GET pair.
        let built = apply_conditional_get(
            reqwest::Client::new().get("http://localhost/reader/api/0/tag/list"),
            &extracted,
        )
        .build()
        .expect("builds");
        let sent = built.headers();
        assert_eq!(
            sent.get(reqwest::header::IF_NONE_MATCH).unwrap(),
            "\"abc-123\""
        );
        assert_eq!(
            sent.get(reqwest::header::IF_MODIFIED_SINCE).unwrap(),
            "Mon, 24 Aug 2026 12:00:00 GMT"
        );

        // No stored markers = no conditional headers = a full GET.
        let bare = apply_conditional_get(
            reqwest::Client::new().get("http://localhost/reader/api/0/tag/list"),
            &ConditionalGetHeaders::default(),
        )
        .build()
        .expect("builds");
        assert!(bare.headers().get(reqwest::header::IF_NONE_MATCH).is_none());
    }

    #[test]
    fn fixed_hosts_and_user_hosted_freshrss() {
        assert_eq!(
            ReaderAPIVariant::BazQux
                .api_base_url(None)
                .unwrap()
                .as_str(),
            "https://bazqux.com/"
        );
        assert_eq!(
            ReaderAPIVariant::TheOldReader
                .api_base_url(Some("https://ignored.example"))
                .unwrap()
                .as_str(),
            "https://theoldreader.com/"
        );
        assert!(ReaderAPIVariant::FreshRSS.api_base_url(None).is_none());
        assert!(
            ReaderAPIVariant::FreshRSS
                .api_base_url(Some("  "))
                .is_none()
        );
        assert!(ReaderAPIVariant::FreshRSS.needs_endpoint());
        assert!(!ReaderAPIVariant::Inoreader.needs_endpoint());

        // A bare server gets FreshRSS's Reader API path; one that names
        // it (as NNW asks for) is kept; a scheme defaults to https.
        for (typed, expected) in [
            (
                "https://rss.example.com",
                "https://rss.example.com/api/greader.php",
            ),
            (
                "https://rss.example.com/",
                "https://rss.example.com/api/greader.php",
            ),
            (
                "rss.example.com/freshrss/p",
                "https://rss.example.com/freshrss/p/api/greader.php",
            ),
            (
                "https://rss.example.com/api",
                "https://rss.example.com/api/greader.php",
            ),
            (
                "http://10.0.0.2:8080/api/greader.php/",
                "http://10.0.0.2:8080/api/greader.php",
            ),
        ] {
            assert_eq!(
                ReaderAPIVariant::FreshRSS
                    .api_base_url(Some(typed))
                    .unwrap()
                    .as_str(),
                expected,
                "{typed}"
            );
        }
        assert!(
            ReaderAPIVariant::FreshRSS
                .api_base_url(Some("ftp://rss.example.com"))
                .is_none()
        );
    }

    #[test]
    fn endpoints_append_to_the_api_path() {
        let freshrss = ReaderAPIVariant::FreshRSS
            .api_base_url(Some("https://rss.example.com"))
            .unwrap();
        assert_eq!(
            join_endpoint(&freshrss, ReaderAPIEndpoints::Login.path()).as_str(),
            "https://rss.example.com/api/greader.php/accounts/ClientLogin"
        );
        assert_eq!(
            join_endpoint(&freshrss, ReaderAPIEndpoints::Contents.path()).as_str(),
            "https://rss.example.com/api/greader.php/reader/api/0/stream/items/contents"
        );
        let inoreader = ReaderAPIVariant::Inoreader.api_base_url(None).unwrap();
        assert_eq!(
            join_endpoint(&inoreader, ReaderAPIEndpoints::Token.path()).as_str(),
            "https://www.inoreader.com/reader/api/0/token"
        );
    }

    #[test]
    fn keyring_ids_round_trip() {
        for variant in ReaderAPIVariant::ALL {
            assert_eq!(
                ReaderAPIVariant::from_keyring_id(variant.keyring_id()),
                Some(variant)
            );
        }
        assert_eq!(ReaderAPIVariant::from_keyring_id("miniflux"), None);
    }

    #[test]
    fn only_inoreader_sends_app_credentials() {
        for variant in ReaderAPIVariant::ALL {
            let caller = ReaderAPICaller::with_endpoint(variant, Some("https://rss.example.com"));
            let request = caller
                .add_variant_headers(reqwest::Client::new().get("http://localhost/"))
                .build()
                .expect("builds");
            let has_app_id = request.headers().contains_key("AppId");
            let has_app_key = request.headers().contains_key("AppKey");
            assert_eq!(
                has_app_id,
                variant == ReaderAPIVariant::Inoreader,
                "{variant:?}"
            );
            assert_eq!(
                has_app_key,
                variant == ReaderAPIVariant::Inoreader,
                "{variant:?}"
            );
        }
    }

    #[test]
    fn freshrss_caller_needs_and_follows_its_endpoint() {
        let caller = ReaderAPICaller::new(ReaderAPIVariant::FreshRSS);
        assert!(caller.api_base_url().is_err());
        assert!(caller.set_endpoint("https://one.example"));
        assert!(!caller.set_endpoint("https://one.example/"));
        assert_eq!(
            caller
                .endpoint_url(ReaderAPIEndpoints::Token)
                .unwrap()
                .as_str(),
            "https://one.example/api/greader.php/reader/api/0/token"
        );
        assert!(caller.set_endpoint("https://two.example"));
        assert_eq!(
            caller.api_base_url().unwrap().host_str(),
            Some("two.example")
        );
    }

    #[test]
    fn the_old_reader_ids_pass_through() {
        let entry = make_entry("tag:google.com,2005:reader/item/5f2a9b0c1d2e3f4a5b6c7d8e");
        assert_eq!(
            entry.unique_id_for(ReaderAPIVariant::TheOldReader),
            "5f2a9b0c1d2e3f4a5b6c7d8e"
        );
        assert_eq!(
            item_id_parameter(ReaderAPIVariant::TheOldReader, "5f2a9b0c1d2e3f4a5b6c7d8e").unwrap(),
            "tag:google.com,2005:reader/item/5f2a9b0c1d2e3f4a5b6c7d8e"
        );
        // FreshRSS and BazQux use the numeric form, as Inoreader does.
        let numeric = make_entry("tag:google.com,2005:reader/item/000000000004c608");
        assert_eq!(numeric.unique_id_for(ReaderAPIVariant::FreshRSS), "312840");
        assert_eq!(
            item_id_parameter(ReaderAPIVariant::BazQux, "312840").unwrap(),
            "tag:google.com,2005:reader/item/000000000004c608"
        );
    }
}
