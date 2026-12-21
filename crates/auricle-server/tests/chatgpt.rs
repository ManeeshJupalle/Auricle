//! Sign in with ChatGPT end to end against a wiremock OpenAI: the sign-in
//! (callback included), the plan's models, a summary through the Responses
//! API, the token's renewal, and the sign-out. Bodies are the ones OpenAI
//! really sent (`fixtures/llm/chatgpt_*`), tokens and email redacted.
//!
//! The sign-in is kept in the real credential store, under a name only this
//! test uses, and removed at the end. Without a credential store the tests
//! have nothing to check and pass.

use std::collections::HashMap;
use std::sync::Arc;

use auricle_core::{ChannelId, ChatGptConfig, Config};
use auricle_server::{build_router, Engine, EngineOptions};
use base64::Engine as _;
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/llm")
            .join(name),
    )
    .expect("fixture present")
}

/// The credential entry a test keeps its sign-in in, removed when dropped.
/// `None` when this machine has no credential store.
struct Credential(String);

impl Credential {
    fn new(test: &str) -> Option<Credential> {
        let name = format!("AURICLE_TEST_CHATGPT_{test}_{}", std::process::id());
        let usable = auricle_core::secret_set(&name, "{}").is_ok()
            && auricle_core::secret_delete(&name).is_ok();
        if !usable {
            eprintln!("no credential store here: skipping the ChatGPT {test} test");
            return None;
        }
        Some(Credential(name))
    }

    fn stored(&self) -> serde_json::Value {
        auricle_core::secret_lookup(&self.0)
            .map(|s| serde_json::from_str(&s).unwrap())
            .unwrap_or(serde_json::Value::Null)
    }
}

impl Drop for Credential {
    fn drop(&mut self) {
        let _ = auricle_core::secret_delete(&self.0);
    }
}

async fn spawn_server(cfg: Config, name: &str) -> (String, Arc<Engine>) {
    let data_root =
        std::env::temp_dir().join(format!("auricle-chatgpt-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data_root);
    std::fs::create_dir_all(&data_root).unwrap();
    let engine = Engine::new(EngineOptions {
        cfg,
        data_root,
        provider_override: None,
    })
    .unwrap();
    let app = build_router(engine.clone(), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), engine)
}

/// An ID token as OpenAI's token endpoint shapes one. Unsigned: the engine
/// takes it from the token endpoint over TLS and checks its claims only.
fn id_token(iss: &str, aud: &str, nonce: &str) -> String {
    let b64 = |v: serde_json::Value| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string())
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    format!(
        "{}.{}.c2ln",
        b64(serde_json::json!({"alg": "RS256", "typ": "JWT"})),
        b64(serde_json::json!({
            "iss": iss, "aud": [aud], "exp": now + 3600, "iat": now,
            "nonce": nonce, "email": "user@example.com", "sub": "user-1"
        }))
    )
}

/// The captured token answer, with this test's tokens in it.
fn token_body(id_token: Option<String>, refresh: &str, expires_in: u64) -> serde_json::Value {
    let mut body: serde_json::Value =
        serde_json::from_slice(&fixture("chatgpt_token.json")).unwrap();
    body["access_token"] = serde_json::json!(format!("access-for-{refresh}"));
    body["refresh_token"] = serde_json::json!(refresh);
    body["expires_in"] = serde_json::json!(expires_in);
    match id_token {
        Some(t) => body["id_token"] = serde_json::json!(t),
        None => {
            body.as_object_mut().unwrap().remove("id_token");
        }
    }
    body
}

fn chatgpt_config(auth: &str, api: &str, credential: &Credential) -> Config {
    let mut cfg = Config::default();
    cfg.llm.chatgpt = ChatGptConfig {
        auth_url: auth.to_string(),
        base_url: api.to_string(),
        model: String::new(),
        credential_name: credential.0.clone(),
    };
    cfg
}

/// Sign in through the engine's routes, as the browser would come back.
/// Returns the issued client ID, and whether the sign-in registered.
async fn sign_in(base: &str, auth: &MockServer, expires_in: u64) -> (String, bool) {
    let client = reqwest::Client::new();
    let started = client
        .post(format!("{base}/api/v1/llm/chatgpt/sign-in"))
        .json(&serde_json::json!({"open_browser": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(started.status(), 202);
    let url: serde_json::Value = started.json().await.unwrap();
    let url = reqwest::Url::parse(url["url"].as_str().unwrap()).unwrap();
    assert_eq!(url.path(), "/api/accounts/authorize");
    let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["resource"], "https://api.openai.com/v1");
    assert!(q["scope"].contains("chatgpt.tokens.use.direct"), "{q:?}");
    assert!(q["ext_agent_host_id"].starts_with("urn:uuid:"), "{q:?}");
    let redirect = reqwest::Url::parse(&q["redirect_uri"]).unwrap();
    assert_eq!(redirect.host_str(), Some("127.0.0.1"));
    assert_eq!(redirect.path(), "/auth/callback");
    // Registered already: the issued client ID, and no name hint.
    let registered = q["client_id"] == "dynamic_agent_client";
    let client_id = if registered {
        assert_eq!(q["agent_name_hint"], "Auricle");
        "app_issued_for_this_install".to_string()
    } else {
        assert!(!q.contains_key("agent_name_hint"), "{q:?}");
        q["client_id"].clone()
    };

    let _token = Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains(format!("client_id={client_id}")))
        .and(body_string_contains("code=the-code"))
        .and(body_string_contains("code_verifier="))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body(
            Some(id_token(&auth.uri(), &client_id, &q["nonce"])),
            "refresh-1",
            expires_in,
        )))
        .expect(1)
        .mount_as_scoped(auth)
        .await;
    let page = reqwest::Client::new()
        .get(redirect)
        .query(&[
            ("code", "the-code"),
            ("scope", q["scope"].as_str()),
            ("state", q["state"].as_str()),
            ("iss", auth.uri().as_str()),
            ("client_id", client_id.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), 200);
    let page = page.text().await.unwrap();
    assert!(
        page.contains("signed in to ChatGPT as user@example.com"),
        "{page}"
    );
    (client_id, registered)
}

async fn status(base: &str) -> serde_json::Value {
    reqwest::get(format!("{base}/api/v1/llm/chatgpt"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn chatgpt_row(base: &str) -> serde_json::Value {
    let providers: serde_json::Value = reqwest::get(format!("{base}/api/v1/providers"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    providers["llm"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "chatgpt")
        .unwrap()
        .clone()
}

#[tokio::test]
async fn sign_in_summarize_and_sign_out() {
    let Some(credential) = Credential::new("flow") else {
        return;
    };
    let auth = MockServer::start().await;
    let api = MockServer::start().await;
    let (base, engine) =
        spawn_server(chatgpt_config(&auth.uri(), &api.uri(), &credential), "flow").await;
    let client = reqwest::Client::new();

    let before = status(&base).await;
    assert_eq!(before["signed_in"], false);
    assert_eq!(
        before["manage_usage_url"],
        "https://chatgpt.com/settings/usage"
    );
    assert_eq!(chatgpt_row(&base).await["ready"], false);

    let (client_id, registered) = sign_in(&base, &auth, 3600).await;
    assert!(registered);
    let after = status(&base).await;
    assert_eq!(after["signed_in"], true, "{after}");
    assert_eq!(after["email"], "user@example.com");
    assert_eq!(after["signing_in"], false);
    let stored = credential.stored();
    assert_eq!(stored["client_id"], client_id.as_str());
    assert_eq!(stored["refresh_token"], "refresh-1");
    // Signed in, but no model picked yet.
    let row = chatgpt_row(&base).await;
    assert_eq!(row["ready"], false);
    assert!(
        row["detail"].as_str().unwrap().contains("no model"),
        "{row}"
    );

    // The plan's models, with the names ChatGPT shows.
    Mock::given(method("GET"))
        .and(path("/models"))
        .and(header("authorization", "Bearer access-for-refresh-1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("chatgpt_models.json"), "application/json"),
        )
        .mount(&api)
        .await;
    let models: serde_json::Value = reqwest::get(format!("{base}/api/v1/llm/chatgpt/models"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let listed = models["models"].as_array().unwrap();
    assert!(!listed.is_empty(), "{models}");
    let first = listed[0].as_str().unwrap().to_string();
    assert!(models["labels"][&first].is_string(), "{models}");

    let saved = client
        .put(format!("{base}/api/v1/settings"))
        .json(&serde_json::json!({"chatgpt_model": first}))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), 200);
    assert_eq!(chatgpt_row(&base).await["ready"], true);

    // A summary through the Responses API, streamed as OpenAI streams it.
    Mock::given(method("POST"))
        .and(path("/responses"))
        .and(header("authorization", "Bearer access-for-refresh-1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("chatgpt_stream.txt"), "text/event-stream"),
        )
        .mount(&api)
        .await;
    let store = engine.store();
    store
        .create_session(
            "sess1",
            "Planning sync",
            1_700_000_000,
            "deepgram",
            &serde_json::json!({}),
        )
        .unwrap();
    store
        .insert_segment(
            "sess1",
            ChannelId::Loopback,
            "Them",
            0,
            4000,
            "Can we ship Friday?",
            "deepgram",
        )
        .unwrap();
    store.end_session("sess1", 1_700_000_060).unwrap();
    let resp = client
        .post(format!("{base}/api/v1/sessions/sess1/summarize"))
        .json(&serde_json::json!({"provider": "chatgpt"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["model"], first.as_str());
    assert!(
        !body["content"].as_str().unwrap_or("").trim().is_empty(),
        "{body}"
    );

    // What went out is what the plan route takes.
    let sent = api
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.url.path() == "/responses")
        .unwrap();
    let sent: serde_json::Value = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!(sent["model"], first.as_str());
    assert_eq!(sent["store"], false);
    assert_eq!(sent["stream"], true);
    assert!(sent["instructions"].as_str().unwrap().len() > 10);
    assert_eq!(sent["input"][0]["role"], "user");
    assert!(sent.get("temperature").is_none(), "{sent}");

    // The egress ledger has it as a cloud send to OpenAI.
    let egress: serde_json::Value = reqwest::get(format!("{base}/api/v1/egress"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(egress.to_string().contains("chatgpt"), "{egress}");

    // Sign out: OpenAI is asked to revoke, and the registration stays.
    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/revoke"))
        .and(body_string_contains("token=refresh-1"))
        .and(body_string_contains("token_type_hint=refresh_token"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&auth)
        .await;
    let out: serde_json::Value = client
        .post(format!("{base}/api/v1/llm/chatgpt/sign-out"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        out,
        serde_json::json!({"signed_in": false, "revoked": true})
    );
    assert_eq!(status(&base).await["signed_in"], false);
    // Only the install's host ID stays: OpenAI ties a client ID to the
    // workspace that registered it, so the next sign-in registers again.
    let stored = credential.stored();
    let host_id = stored["host_id"].as_str().unwrap().to_string();
    assert!(host_id.starts_with("urn:uuid:"), "{stored}");
    assert!(stored.get("client_id").is_none(), "{stored}");
    assert!(stored.get("refresh_token").is_none(), "{stored}");
    assert!(stored.get("email").is_none(), "{stored}");

    // Summaries now say to sign in again, and OpenAI is not asked.
    let resp = client
        .post(format!("{base}/api/v1/sessions/sess1/summarize"))
        .json(&serde_json::json!({"provider": "chatgpt"}))
        .send()
        .await
        .unwrap();
    assert!(!resp.status().is_success());
    assert!(resp
        .text()
        .await
        .unwrap()
        .contains("isn't signed in to ChatGPT"));

    // A second sign-in registers again, as the same install.
    let (_, registered) = sign_in(&base, &auth, 3600).await;
    assert!(registered);
    assert_eq!(credential.stored()["host_id"], host_id.as_str());
}

#[tokio::test]
async fn a_renewal_rotates_the_refresh_token_and_a_refused_one_signs_out() {
    let Some(credential) = Credential::new("renew") else {
        return;
    };
    let auth = MockServer::start().await;
    let api = MockServer::start().await;
    let mut cfg = chatgpt_config(&auth.uri(), &api.uri(), &credential);
    cfg.llm.chatgpt.model = "test-model".to_string();
    let (base, _engine) = spawn_server(cfg, "renew").await;
    // A token that is already close to running out, so the next use renews.
    sign_in(&base, &auth, 60).await;

    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=refresh-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body(None, "refresh-2", 3600)))
        .expect(1)
        .mount(&auth)
        .await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .and(header("authorization", "Bearer access-for-refresh-2"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("chatgpt_models.json"), "application/json"),
        )
        .mount(&api)
        .await;
    let r = reqwest::get(format!("{base}/api/v1/llm/chatgpt/models"))
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(credential.stored()["refresh_token"], "refresh-2");

    // A sign-in OpenAI has ended: the renewal is refused, and it signs out.
    auth.reset().await;
    sign_in(&base, &auth, 60).await;
    Mock::given(method("POST"))
        .and(path("/api/accounts/oauth/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_raw(fixture("chatgpt_refresh_invalid.json"), "application/json"),
        )
        .mount(&auth)
        .await;
    let r = reqwest::get(format!("{base}/api/v1/llm/chatgpt/models"))
        .await
        .unwrap();
    assert_eq!(r.status(), 502);
    assert!(r
        .text()
        .await
        .unwrap()
        .contains("isn't signed in to ChatGPT"));
    assert_eq!(status(&base).await["signed_in"], false);
    assert!(credential.stored().get("refresh_token").is_none());
}
