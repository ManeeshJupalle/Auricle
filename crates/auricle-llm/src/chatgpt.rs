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

use auricle_core::{ChatGptConfig, Error, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::chat::{client_builder, http_error};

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
    auricle_core::secret_lookup(&cfg.credential_name).and_then(|s| serde_json::from_str(&s).ok())
}

fn save(cfg: &ChatGptConfig, stored: &Stored) -> Result<()> {
    let json = serde_json::to_string(stored).map_err(|e| Error::Config(e.to_string()))?;
    auricle_core::secret_set(&cfg.credential_name, &json)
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
struct Session {
    access: tokio::sync::Mutex<Option<Access>>,
}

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
        .or_insert_with(|| {
            Arc::new(Session {
                access: tokio::sync::Mutex::new(None),
            })
        })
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
    if let Some(error) = query.get("error") {
        if error == "access_denied" {
            return refuse("Auricle wasn't approved in ChatGPT, so nothing changed");
        }
        let detail = query.get("error_description").map_or("", String::as_str);
        return Err(Error::Config(format!(
            "ChatGPT didn't sign you in: {error} {detail}"
        )));
    }
    if query.get("state") != Some(&attempt.state) {
        return refuse("the sign-in came back for a different attempt; try again");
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
    // The client ID is kept only with a sign-in that worked (module docs).
    let mut stored = load(cfg).unwrap_or_default();
    if stored.host_id.is_empty() {
        return refuse("this install's ChatGPT host ID was lost; try again");
    }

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
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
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
    let tokens: TokenResponse = serde_json::from_str(&body)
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
    stored.client_id = Some(client_id);
    stored.email = Some(email.clone());
    stored.refresh_token = Some(refresh_token);
    save(cfg, &stored)?;
    *session(cfg).access.lock().await = Some(Access {
        token: tokens.access_token,
        expires: expiry(tokens.expires_in),
    });
    Ok(email)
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

fn expiry(expires_in: Option<u64>) -> Instant {
    Instant::now() + Duration::from_secs(expires_in.unwrap_or(3600))
}

/// A working access token, renewed when it is close to running out. A
/// refresh that says the sign-in is over signs this install out.
pub(crate) async fn access_token(cfg: &ChatGptConfig) -> Result<String> {
    let session = session(cfg);
    let mut access = session.access.lock().await;
    if let Some(a) = access.as_ref() {
        if a.expires > Instant::now() + REFRESH_MARGIN {
            return Ok(a.token.clone());
        }
    }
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
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let err: OAuthError = serde_json::from_str(&body).unwrap_or_default();
        if SIGNED_OUT_CODES.contains(&err.error.as_str()) {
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
    let tokens: TokenResponse = serde_json::from_str(&body)
        .map_err(|e| Error::Config(format!("ChatGPT's renewal answer could not be read: {e}")))?;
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
    let body = resp.text().await.map_err(|e| failed(http_error(&e)))?;
    if !status.is_success() {
        let head: String = body.chars().take(300).collect();
        return Err(failed(format!("HTTP {status}: {head}")));
    }
    let list: ModelList = serde_json::from_str(&body)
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
    *session(cfg).access.lock().await = None;
}

/// What to tell a user whose sign-in has ended.
pub(crate) fn signed_out_message() -> String {
    "Auricle isn't signed in to ChatGPT. Sign in again under Settings".to_string()
}

/// Sign this install out: OpenAI is asked to revoke the refresh token, and
/// the record keeps only the host ID and client ID. Returns whether OpenAI
/// confirmed the revocation; the sign-in is cleared here either way.
pub async fn sign_out(cfg: &ChatGptConfig) -> Result<bool> {
    let session = session(cfg);
    let mut access = session.access.lock().await;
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
    fn the_pkce_challenge_is_the_rfc_7636_one() {
        // RFC 7636, appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            b64url(&Sha256::digest(verifier.as_bytes())),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
