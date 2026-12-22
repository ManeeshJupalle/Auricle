//! The user's own ChatGPT plan, through OpenAI's Sign in with ChatGPT for
//! open-source, locally run apps (developers.openai.com/siwc). There is no
//! key: the user signs in in their browser, and requests count against their
//! plan's usage, which they can cap per app in ChatGPT's settings.
//!
//! The protocol is OpenAI's documented one (OAuth with PKCE from a public
//! client, an HTTP callback on 127.0.0.1, a 1-hour access token, a 30-day
//! rotating refresh token). Endpoints are those in
//! `https://auth.openai.com/.well-known/openid-configuration`.
//!
//! What is kept, and where: the credential store entry named in
//! `[llm.chatgpt].credential_name` holds one JSON record ([`Stored`]): this
//! install's host ID, kept for good, and while signed in the client ID OpenAI
//! issued, the account's email, and the refresh token. The access token lives
//! in memory only.
//!
//! The client ID is forgotten on sign-out and whenever a sign-in fails, so the
//! next sign-in registers again. OpenAI ties an issued client ID to the
//! workspace of the account that registered it: another account is refused
//! with `3p_login_workspace_scope_denied` on OpenAI's own page, and the
//! browser never comes back.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(not(test))]
use auricle_core::{secret_lookup, secret_set};
use auricle_core::{ChatGptConfig, Error, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::chat::{client_builder, error_text, http_error, read_body};
#[cfg(test)]
use tests::{secret_lookup, secret_set};

/// What OpenAI calls the API these tokens are for. Sent as `resource` on
/// every token request whatever `base_url` says: the tests point that at a
/// mock.
const RESOURCE: &str = "https://api.openai.com/v1";
/// Who the user is, and leave to use their plan.
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The scope that lets requests draw on the plan. A sign-in can succeed
/// without it, and then nothing may be asked on this path.
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
/// The client ID a first sign-in registers with. Never kept or exchanged.
const REGISTER: &str = "dynamic_agent_client";
/// The name OpenAI shows on its consent page at the first sign-in.
const APP_NAME: &str = "Auricle";
/// The callback's path. Across sign-ins only the port may change.
pub const CALLBACK_PATH: &str = "/auth/callback";
/// Where users see, and cap, what Auricle uses of their plan.
pub const MANAGE_USAGE_URL: &str = "https://chatgpt.com/settings/usage";
/// How long a token request may take.
const AUTH_TIMEOUT: Duration = Duration::from_secs(20);
/// Renew the access token this long before it runs out.
const REFRESH_MARGIN: Duration = Duration::from_secs(300);
/// Refresh errors that mean the sign-in is over (OpenAI's errors page).
const SIGNED_OUT_CODES: &[&str] = &[
    "invalid_grant",
    "invalid_refresh_token",
    "token_expired",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
];

/// The credential store's record. See the module docs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Stored {
    host_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
}

impl Stored {
    /// Signed out: only the host ID stays (module docs).
    fn forget_sign_in(&mut self) {
        self.client_id = None;
        self.email = None;
        self.refresh_token = None;
    }
}

fn load(cfg: &ChatGptConfig) -> Option<Stored> {
    secret_lookup(&cfg.credential_name).and_then(|s| serde_json::from_str(&s).ok())
}

fn save(cfg: &ChatGptConfig, stored: &Stored) -> Result<()> {
    let json = serde_json::to_string(stored).map_err(|e| Error::Config(e.to_string()))?;
    secret_set(&cfg.credential_name, &json)
        .map_err(|e| Error::Config(format!("the credential store refused the sign-in: {e}")))
}

/// The signed-in account's email, read from the credential store: no
/// network. `None` while signed out.
pub fn chatgpt_account(cfg: &ChatGptConfig) -> Option<String> {
    let stored = load(cfg)?;
    stored.refresh_token.as_ref()?;
    Some(stored.email.unwrap_or_default())
}

/// The access token in memory, per credential entry, and the lock that keeps
/// two refreshes of one sign-in from racing: a refresh token works once.
type Session = tokio::sync::Mutex<Option<Access>>;

struct Access {
    token: String,
    expires: Instant,
}

static SESSIONS: LazyLock<std::sync::Mutex<HashMap<String, Arc<Session>>>> =
    LazyLock::new(Default::default);

fn session(cfg: &ChatGptConfig) -> Arc<Session> {
    let mut sessions = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    sessions
        .entry(cfg.credential_name.clone())
        .or_default()
        .clone()
}

fn random_b64(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("the OS random source");
    b64url(&buf)
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// `urn:uuid:` and a random (version 4) UUID: an opaque ID for this install.
fn new_host_id() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("the OS random source");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

fn auth(cfg: &ChatGptConfig, path: &str) -> String {
    format!("{}{path}", cfg.auth_url.trim_end_matches('/'))
}

fn http(base_url: &str) -> reqwest::Client {
    client_builder(base_url)
        .timeout(AUTH_TIMEOUT)
        .build()
        .expect("building http client")
}

/// One sign-in attempt. Open [`SignIn::url`] in a browser; after the user
/// approves, OpenAI sends the browser to the attempt's redirect URI with the
/// query [`finish_sign_in`] takes.
pub struct SignIn {
    pub url: String,
    redirect_uri: String,
    /// The issued client ID, when this install has one.
    client_id: Option<String>,
    state: String,
    nonce: String,
    verifier: String,
}

impl SignIn {
    /// Whether a callback's query answers this attempt. OAuth has `state` sent
    /// back with a refusal as well as an approval (RFC 6749, 4.1.2.1), so
    /// anything without it came from somewhere else.
    pub fn is_answered_by(&self, query: &HashMap<String, String>) -> bool {
        query.get("state") == Some(&self.state)
    }
}

/// Start a sign-in whose callback is `redirect_uri`, a listener on
/// 127.0.0.1 that the caller has already started. Gives this install a host
/// ID first if it has none: OpenAI wants it kept from before the first
/// sign-in.
pub fn begin_sign_in(cfg: &ChatGptConfig, redirect_uri: &str) -> Result<SignIn> {
    let stored = match load(cfg) {
        Some(stored) if !stored.host_id.is_empty() => stored,
        _ => {
            let stored = Stored {
                host_id: new_host_id(),
                ..Stored::default()
            };
            save(cfg, &stored)?;
            stored
        }
    };
    let verifier = random_b64(32);
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
    let state = random_b64(16);
    let nonce = random_b64(16);
    let mut url = reqwest::Url::parse(&auth(cfg, "/api/accounts/authorize"))
        .map_err(|e| Error::Config(format!("llm.chatgpt.auth_url: {e}")))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", stored.client_id.as_deref().unwrap_or(REGISTER))
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", SCOPE)
            .append_pair("resource", RESOURCE)
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &challenge)
            .append_pair("ext_agent_host_id", &stored.host_id);
        if stored.client_id.is_none() {
            q.append_pair("agent_name_hint", APP_NAME);
        }
    }
    Ok(SignIn {
        url: url.to_string(),
        redirect_uri: redirect_uri.to_string(),
        client_id: stored.client_id,
        state,
        nonce,
        verifier,
    })
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    id_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Deserialize, Default)]
struct OAuthError {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

/// Finish the sign-in `attempt` with the callback's query. Returns the
/// account's email. Every refusal comes back in words a user can act on.
pub async fn finish_sign_in(
    cfg: &ChatGptConfig,
    attempt: &SignIn,
    query: &HashMap<String, String>,
) -> Result<String> {
    let refuse = |why: &str| Err(Error::Config(why.to_string()));
    if !attempt.is_answered_by(query) {
        return refuse("the sign-in came back for a different attempt; try again");
    }
    if let Some(error) = query.get("error") {
        if error == "access_denied" {
            return refuse("Auricle wasn't approved in ChatGPT, so nothing changed");
        }
        let detail = query.get("error_description").map_or("", String::as_str);
        return Err(Error::Config(format!(
            "ChatGPT didn't sign you in: {error} {detail}"
        )));
    }
    if let Some(iss) = query.get("iss") {
        if iss.trim_end_matches('/') != cfg.auth_url.trim_end_matches('/') {
            return refuse("the sign-in came back from an unexpected issuer");
        }
    }
    let client_id = match (query.get("client_id"), &attempt.client_id) {
        (Some(got), Some(kept)) if got != kept => {
            return refuse("the sign-in came back for a different app registration")
        }
        (Some(got), _) => got.clone(),
        (None, Some(kept)) => kept.clone(),
        (None, None) => return refuse("ChatGPT didn't register Auricle; try again"),
    };
    if client_id == REGISTER {
        return refuse("ChatGPT didn't register Auricle; try again");
    }
    let Some(code) = query.get("code") else {
        return refuse("the sign-in came back without a code; try again");
    };

    let resp = http(&cfg.auth_url)
        .post(auth(cfg, "/api/accounts/oauth/token"))
        .header("accept", "application/json")
        .form(&[
            ("grant_type", "authorization_code"),
            ("client_id", &client_id),
            ("code", code),
            ("code_verifier", &attempt.verifier),
            ("redirect_uri", &attempt.redirect_uri),
            ("resource", RESOURCE),
        ])
        .send()
        .await
        .map_err(|e| Error::Config(format!("signing in to ChatGPT failed: {}", http_error(&e))))?;
    let status = resp.status();
    if !status.is_success() {
        let body = error_text(resp).await;
        let err: OAuthError = serde_json::from_str(&body).unwrap_or_default();
        if err.error == "invalid_grant" {
            // Seen with a Free plan: the consent page let it through, then
            // the code was refused.
            return refuse(
                "OpenAI didn't accept this sign-in. A ChatGPT plan has to be Plus or Pro \
                 (or another plan OpenAI allows) to be used by other apps; with one, sign in again",
            );
        }
        let head: String = body.chars().take(300).collect();
        return Err(Error::Config(format!(
            "signing in to ChatGPT failed: HTTP {status}: {head}"
        )));
    }
    let tokens: TokenResponse = read_json(resp)
        .await
        .map_err(|e| Error::Config(format!("ChatGPT's sign-in answer could not be read: {e}")))?;
    let scopes: Vec<&str> = tokens.scope.as_deref().unwrap_or("").split(' ').collect();
    if !scopes.contains(&PLAN_SCOPE) {
        return refuse(
            "ChatGPT signed you in but didn't let Auricle use your plan. Sign in again and \
             allow plan usage",
        );
    }
    let Some(refresh_token) = tokens.refresh_token else {
        return refuse("ChatGPT gave no way to stay signed in; try again");
    };
    let email = match &tokens.id_token {
        Some(id_token) => check_id_token(cfg, id_token, &client_id, &attempt.nonce)?,
        None => return refuse("ChatGPT's sign-in answer had no ID token"),
    };
    // Loaded and saved under the lock a renewal and a sign-out hold, so none
    // of them writes an older record over another's.
    let session = session(cfg);
    let mut access = session.lock().await;
    // A sign-out stops this attempt before it takes the lock, and a stopped
    // task only ends where it waits.
    tokio::task::yield_now().await;
    // The client ID is kept only with a sign-in that worked (module docs).
    let mut stored = load(cfg).unwrap_or_default();
    if stored.host_id.is_empty() {
        return refuse("this install's ChatGPT host ID was lost; try again");
    }
    stored.client_id = Some(client_id);
    stored.email = Some(email.clone());
    stored.refresh_token = Some(refresh_token);
    save(cfg, &stored)?;
    *access = Some(Access {
        token: tokens.access_token,
        expires: expiry(tokens.expires_in),
    });
    Ok(email)
}

async fn read_json<T: serde::de::DeserializeOwned>(
    resp: reqwest::Response,
) -> std::result::Result<T, String> {
    serde_json::from_slice(&read_body(resp).await?).map_err(|e| e.to_string())
}

#[derive(Deserialize)]
struct IdClaims {
    iss: String,
    aud: Audience,
    exp: u64,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    email: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

/// The ID token's claims, checked. Its signature is not: the token came
/// straight from the token endpoint over HTTPS, which OpenID Connect accepts
/// in place of the signature (Core 1.0, 3.1.3.7, step 6).
fn check_id_token(
    cfg: &ChatGptConfig,
    id_token: &str,
    client_id: &str,
    nonce: &str,
) -> Result<String> {
    let unreadable = || Error::Config("ChatGPT's ID token could not be read".to_string());
    let payload = id_token.split('.').nth(1).ok_or_else(unreadable)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .map_err(|_| unreadable())?;
    let claims: IdClaims = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
    let audience_ok = match &claims.aud {
        Audience::One(a) => a == client_id,
        Audience::Many(all) => all.iter().any(|a| a == client_id),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let problem = if claims.iss.trim_end_matches('/') != cfg.auth_url.trim_end_matches('/') {
        Some("its issuer")
    } else if !audience_ok {
        Some("its audience")
    } else if claims.exp <= now {
        Some("its expiry")
    } else if claims.nonce.as_deref() != Some(nonce) {
        Some("its nonce")
    } else {
        None
    };
    if let Some(what) = problem {
        return Err(Error::Config(format!(
            "ChatGPT's ID token failed its check of {what}; try again"
        )));
    }
    Ok(claims.email.unwrap_or_default())
}

/// At most a day out: `Instant` can't hold just any number of seconds.
fn expiry(expires_in: Option<u64>) -> Instant {
    Instant::now() + Duration::from_secs(expires_in.unwrap_or(3600).min(86_400))
}

/// A working access token, renewed when it is close to running out.
pub(crate) async fn access_token(cfg: &ChatGptConfig) -> Result<String> {
    // Waited for here, where a caller that goes away, as a closed tab's
    // request does, leaves the queue.
    let access = session(cfg).lock_owned().await;
    if let Some(a) = access.as_ref() {
        if a.expires > Instant::now() + REFRESH_MARGIN {
            return Ok(a.token.clone());
        }
    }
    // A task of its own, so such a caller can't end the renewal between
    // spending the refresh token and saving its replacement.
    let cfg = cfg.clone();
    tokio::spawn(async move { renew(&cfg, access).await })
        .await
        .map_err(|e| Error::Config(format!("renewing the ChatGPT sign-in failed: {e}")))?
}

/// Spend the refresh token on a new access token. A refusal that says the
/// sign-in is over signs this install out.
async fn renew(
    cfg: &ChatGptConfig,
    mut access: tokio::sync::OwnedMutexGuard<Option<Access>>,
) -> Result<String> {
    let signed_out = || Error::Config(signed_out_message());
    let mut stored = load(cfg).ok_or_else(signed_out)?;
    let (Some(refresh_token), Some(client_id)) =
        (stored.refresh_token.clone(), stored.client_id.clone())
    else {
        return Err(signed_out());
    };
    let resp = http(&cfg.auth_url)
        .post(auth(cfg, "/api/accounts/oauth/token"))
        .header("accept", "application/json")
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", &client_id),
            ("refresh_token", &refresh_token),
            ("resource", RESOURCE),
        ])
        .send()
        .await
        .map_err(|e| {
            Error::Config(format!(
                "renewing the ChatGPT sign-in failed: {}",
                http_error(&e)
            ))
        })?;
    let status = resp.status();
    if !status.is_success() {
        let err: OAuthError = serde_json::from_str(&error_text(resp).await).unwrap_or_default();
        // Another Auricle on this account shares the record but not the lock.
        // If it renewed first, the refusal is about a token already replaced.
        let current = load(cfg).and_then(|s| s.refresh_token) == Some(refresh_token);
        if SIGNED_OUT_CODES.contains(&err.error.as_str()) && current {
            stored.forget_sign_in();
            save(cfg, &stored)?;
            *access = None;
            return Err(signed_out());
        }
        let detail = err.error_description.unwrap_or(err.error);
        return Err(Error::Config(format!(
            "renewing the ChatGPT sign-in failed: HTTP {status} {detail}"
        )));
    }
    let tokens: TokenResponse = read_json(resp)
        .await
        .map_err(|e| Error::Config(format!("ChatGPT's renewal answer could not be read: {e}")))?;
    // The other Auricle may also have signed out meanwhile, or in as someone
    // else. Its record stands. One that can't be read is not a sign-out: that
    // keeps the host ID.
    if load(cfg).is_some_and(|now| now.refresh_token != stored.refresh_token) {
        return Err(Error::Config(
            "the ChatGPT sign-in changed while it was being renewed; try again".to_string(),
        ));
    }
    // A refresh token works once: keep its replacement before using the
    // new access token, or the sign-in is lost with the next restart.
    if let Some(next) = tokens.refresh_token {
        stored.refresh_token = Some(next);
        save(cfg, &stored)?;
    }
    let token = tokens.access_token.clone();
    *access = Some(Access {
        token: tokens.access_token,
        expires: expiry(tokens.expires_in),
    });
    Ok(token)
}

#[derive(Deserialize)]
struct ModelList {
    models: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    slug: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
}

/// The models the signed-in plan offers, as (slug, name to show), in the
/// order ChatGPT lists them: `GET {base}/models`, keeping those it marks
/// `visibility: "list"` (captured: `fixtures/llm/chatgpt_models.json`).
pub async fn chatgpt_models(cfg: &ChatGptConfig) -> Result<Vec<(String, String)>> {
    let token = access_token(cfg).await?;
    let base = cfg.base_url.trim_end_matches('/');
    let failed =
        |why: String| Error::Config(format!("asking ChatGPT for its models failed: {why}"));
    let resp = http(base)
        .get(format!("{base}/models"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| failed(http_error(&e)))?;
    let status = resp.status();
    if !status.is_success() {
        let head: String = error_text(resp).await.chars().take(300).collect();
        return Err(failed(format!("HTTP {status}: {head}")));
    }
    let list: ModelList = read_json(resp)
        .await
        .map_err(|e| failed(format!("the list could not be read: {e}")))?;
    Ok(list
        .models
        .into_iter()
        .filter(|m| m.visibility.as_deref() == Some("list"))
        .map(|m| {
            let name = m.display_name.unwrap_or_else(|| m.slug.clone());
            (m.slug, name)
        })
        .collect())
}

/// Drop the access token in memory, so the next request renews it first:
/// for one OpenAI refused.
pub(crate) async fn forget_access_token(cfg: &ChatGptConfig) {
    *session(cfg).lock().await = None;
}

/// What to tell a user whose sign-in has ended.
pub(crate) fn signed_out_message() -> String {
    "Auricle isn't signed in to ChatGPT. Sign in again under Settings".to_string()
}

/// Sign this install out: OpenAI is asked to revoke the refresh token, and
/// the record keeps only the host ID. Returns whether OpenAI confirmed the
/// revocation; the sign-in is cleared here either way, and also if the caller
/// doesn't wait for it.
pub async fn sign_out(cfg: &ChatGptConfig) -> Result<bool> {
    let cfg = cfg.clone();
    tokio::spawn(async move { end_sign_in(&cfg).await })
        .await
        .map_err(|e| Error::Config(format!("signing out of ChatGPT failed: {e}")))?
}

async fn end_sign_in(cfg: &ChatGptConfig) -> Result<bool> {
    let session = session(cfg);
    let mut access = session.lock().await;
    *access = None;
    let Some(mut stored) = load(cfg) else {
        return Ok(true);
    };
    let mut revoked = true;
    if let (Some(token), Some(client_id)) = (&stored.refresh_token, &stored.client_id) {
        revoked = http(&cfg.auth_url)
            .post(auth(cfg, "/api/accounts/oauth/revoke"))
            .form(&[
                ("token", token.as_str()),
                ("token_type_hint", "refresh_token"),
                ("client_id", client_id.as_str()),
            ])
            .send()
            .await
            .is_ok_and(|r| r.status().is_success());
    }
    stored.forget_sign_in();
    save(cfg, &stored)?;
    Ok(revoked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// The credential store of these tests, in memory.
    static SECRETS: LazyLock<std::sync::Mutex<HashMap<String, String>>> =
        LazyLock::new(Default::default);

    pub(super) fn secret_lookup(name: &str) -> Option<String> {
        SECRETS.lock().unwrap().get(name).cloned()
    }

    pub(super) fn secret_set(name: &str, value: &str) -> std::result::Result<(), String> {
        let mut secrets = SECRETS.lock().unwrap();
        secrets.insert(name.to_string(), value.to_string());
        Ok(())
    }

    fn record(refresh_token: Option<&str>) -> Stored {
        Stored {
            host_id: "urn:uuid:test".to_string(),
            client_id: refresh_token.map(|_| "app_issued".to_string()),
            email: refresh_token.map(|t| format!("{t}@example.com")),
            refresh_token: refresh_token.map(str::to_string),
        }
    }

    /// Signed in with `refresh-1` and no access token yet, against an OpenAI
    /// that takes half a second to answer.
    async fn signed_in(asked: &str, answer: ResponseTemplate) -> (MockServer, ChatGptConfig) {
        let openai = MockServer::start().await;
        Mock::given(path(format!("/api/accounts/oauth/{asked}")))
            .respond_with(answer.set_delay(Duration::from_millis(500)))
            .mount(&openai)
            .await;
        let cfg = ChatGptConfig {
            auth_url: openai.uri(),
            credential_name: openai.uri(),
            ..ChatGptConfig::default()
        };
        save(&cfg, &record(Some("refresh-1"))).unwrap();
        (openai, cfg)
    }

    async fn first_request(openai: &MockServer) {
        while openai.received_requests().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn callers_that_go_away_do_not_queue_renewals() {
        let (openai, cfg) = signed_in("token", ResponseTemplate::new(500)).await;
        for _ in 0..3 {
            let gone = tokio::time::timeout(Duration::from_millis(100), access_token(&cfg)).await;
            assert!(gone.is_err());
        }

        access_token(&cfg).await.unwrap_err();

        // The first one's, which had started, and this one's own.
        assert_eq!(openai.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_sign_out_ends_the_sign_in_without_its_caller() {
        let (openai, cfg) = signed_in("revoke", ResponseTemplate::new(200)).await;
        let caller = tokio::spawn({
            let cfg = cfg.clone();
            async move { sign_out(&cfg).await }
        });
        first_request(&openai).await;
        caller.abort();

        for _ in 0..200 {
            if chatgpt_account(&cfg).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let left: Stored = load(&cfg).unwrap();
        assert_eq!(left.refresh_token, None);
        assert_eq!(left.host_id, "urn:uuid:test");
    }

    #[tokio::test]
    async fn a_renewal_does_not_undo_what_another_auricle_did_meanwhile() {
        let renewed = ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "access-2", "refresh_token": "refresh-2", "expires_in": 3600
        }));
        // Signed out there, and signed in as someone else.
        for theirs in [record(None), record(Some("refresh-theirs"))] {
            let (openai, cfg) = signed_in("token", renewed.clone()).await;
            let (result, ()) = tokio::join!(access_token(&cfg), async {
                first_request(&openai).await;
                save(&cfg, &theirs).unwrap();
            });

            let err = result.unwrap_err().to_string();
            assert!(err.contains("changed while"), "{err}");
            let kept = load(&cfg).unwrap();
            assert_eq!(kept.refresh_token, theirs.refresh_token);
            assert_eq!(kept.email, theirs.email);
            assert!(session(&cfg).lock().await.is_none());
        }

        // Nothing changed, or the record can't be read just then: refresh-1 is
        // spent, so its replacement is kept.
        for unreadable in [false, true] {
            let (openai, cfg) = signed_in("token", renewed.clone()).await;
            let (result, ()) = tokio::join!(access_token(&cfg), async {
                first_request(&openai).await;
                if unreadable {
                    SECRETS.lock().unwrap().remove(&cfg.credential_name);
                }
            });

            assert_eq!(result.unwrap(), "access-2");
            let kept = load(&cfg).unwrap();
            assert_eq!(kept.refresh_token.as_deref(), Some("refresh-2"));
        }
    }

    #[test]
    fn host_ids_are_opaque_version_4_uuids() {
        let id = new_host_id();
        let uuid = id.strip_prefix("urn:uuid:").expect("urn:uuid: prefix");
        let parts: Vec<&str> = uuid.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            [8, 4, 4, 4, 12]
        );
        assert!(parts[2].starts_with('4'), "{id}");
        assert!("89ab".contains(&parts[3][..1]), "{id}");
        assert_ne!(id, new_host_id());
    }

    #[test]
    fn a_token_may_claim_any_lifetime() {
        let now = Instant::now();
        assert!(expiry(None) >= now + Duration::from_secs(3600));
        assert!(expiry(Some(u64::MAX)) >= now + Duration::from_secs(86_400));
    }

    #[test]
    fn the_pkce_challenge_is_the_rfc_7636_one() {
        // RFC 7636, appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            b64url(&Sha256::digest(verifier.as_bytes())),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
