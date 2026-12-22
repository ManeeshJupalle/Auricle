//! The Groq model picker's two halves against a wiremock Groq: the list
//! `GET /api/v1/llm/groq/models` serves, and the `groq_model` setting that
//! the pick is saved as.

use std::sync::Arc;

use auricle_core::{ChannelId, Config};
use auricle_server::{build_router, Engine, EngineOptions};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Holds the Groq key these tests give the engine. Nothing else reads it.
const KEY_ENV: &str = "AURICLE_TEST_GROQ_MODELS_KEY";

/// A config whose Groq is `base_url`, with a key to send it.
fn groq_config(base_url: &str) -> Config {
    std::env::set_var(KEY_ENV, "test-key");
    let mut cfg = Config::default();
    cfg.llm.groq.api_key_env = KEY_ENV.to_string();
    cfg.llm.groq.base_url = base_url.to_string();
    cfg
}

async fn spawn_server(cfg: Config, name: &str) -> (String, Arc<Engine>) {
    let data_root =
        std::env::temp_dir().join(format!("auricle-models-it-{name}-{}", std::process::id()));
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

#[tokio::test]
async fn groq_chat_models_are_listed() {
    let list = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/llm/groq_models.json"),
    )
    .expect("fixture present");
    let groq = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .and(header("authorization", "Bearer test-key"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(list, "application/json"))
        .mount(&groq)
        .await;
    let (base, _engine) = spawn_server(groq_config(&groq.uri()), "list").await;

    let resp = reqwest::get(format!("{base}/api/v1/llm/groq/models"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        body["models"],
        serde_json::json!([
            "openai/gpt-oss-120b",
            "openai/gpt-oss-20b",
            "qwen/qwen3.6-27b",
            "qwen/qwen3.8-27b",
        ])
    );
}

#[tokio::test]
async fn model_list_error_paths() {
    let groq = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(401).set_body_string(
            r#"{"error":{"message":"Invalid API Key","type":"invalid_request_error","code":"invalid_api_key"}}"#,
        ))
        .mount(&groq)
        .await;
    let (base, _engine) = spawn_server(groq_config(&groq.uri()), "errors").await;

    // Groq refuses the key -> 502 with its reason.
    let r = reqwest::get(format!("{base}/api/v1/llm/groq/models"))
        .await
        .unwrap();
    assert_eq!(r.status(), 502);
    assert!(r.text().await.unwrap().contains("Invalid API Key"));
    // Only Groq has a list -> 404.
    let r = reqwest::get(format!("{base}/api/v1/llm/ollama/models"))
        .await
        .unwrap();
    assert_eq!(r.status(), 404);

    // No key to ask with -> 409, and Groq is not asked.
    let mut cfg = groq_config(&groq.uri());
    cfg.llm.groq.api_key_env = "AURICLE_TEST_NO_SUCH_KEY_MODELS".to_string();
    let (base, _engine) = spawn_server(cfg, "no-key").await;
    let asked = groq.received_requests().await.unwrap().len();
    let r = reqwest::get(format!("{base}/api/v1/llm/groq/models"))
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    assert!(r
        .text()
        .await
        .unwrap()
        .contains("AURICLE_TEST_NO_SUCH_KEY_MODELS"));
    assert_eq!(groq.received_requests().await.unwrap().len(), asked);

    // The key itself where its name goes -> still 409, without repeating it.
    let mut cfg = groq_config(&groq.uri());
    cfg.llm.groq.api_key_env = "gsk_Ab3dEfGh1jKlMnOpQrSt".to_string();
    let (base, _engine) = spawn_server(cfg, "pasted-key").await;
    let r = reqwest::get(format!("{base}/api/v1/llm/groq/models"))
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    let said = r.text().await.unwrap();
    assert!(said.contains("llm.groq.api_key_env"), "{said}");
    assert!(!said.contains("gsk_"), "{said}");
}

/// Someone who moved from the config file's cloud provider to Ollama in
/// Settings must not be moved back by one failed read.
#[tokio::test]
async fn nothing_is_sent_while_the_provider_setting_cannot_be_read() {
    let groq = MockServer::start().await;
    let mut cfg = groq_config(&groq.uri());
    cfg.llm.provider = "groq".to_string();
    let (base, engine) = spawn_server(cfg, "unreadable").await;
    let store = engine.store();
    store
        .create_session("sess1", "t", 1_700_000_000, "x", &serde_json::json!({}))
        .unwrap();
    store
        .insert_segment("sess1", ChannelId::Mic, "You", 0, 900, "a secret", "x")
        .unwrap();
    store
        .set_setting("llm_provider", &serde_json::json!("ollama"))
        .unwrap();
    rusqlite::Connection::open(engine.data_root().join("auricle.db"))
        .unwrap()
        .execute_batch("ALTER TABLE settings RENAME TO settings_gone")
        .unwrap();

    let client = reqwest::Client::new();
    let summary = client
        .post(format!("{base}/api/v1/sessions/sess1/summarize"))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(summary.status(), 500);
    let ask = client
        .post(format!("{base}/api/v1/ask"))
        .json(&serde_json::json!({"question": "what was said?"}))
        .send()
        .await
        .unwrap();
    assert!(!ask.status().is_success(), "{}", ask.status());
    // The dashboard takes its choice for a summary from here.
    let providers = client
        .get(format!("{base}/api/v1/providers"))
        .send()
        .await
        .unwrap();
    assert_eq!(providers.status(), 500);

    assert!(groq.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn groq_model_setting_overrides_config() {
    let groq = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "c", "object": "chat.completion", "model": "openai/gpt-oss-120b",
            "choices": [{"index": 0, "finish_reason": "stop",
                "message": {"role": "assistant", "content": "ok"}}]
        })))
        .mount(&groq)
        .await;
    // The config still says the default Groq model.
    let (base, engine) = spawn_server(groq_config(&groq.uri()), "override").await;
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

    let client = reqwest::Client::new();
    let saved = client
        .put(format!("{base}/api/v1/settings"))
        .json(&serde_json::json!({"groq_model": "openai/gpt-oss-120b"}))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), 200);

    let resp = client
        .post(format!("{base}/api/v1/sessions/sess1/summarize"))
        .json(&serde_json::json!({"provider": "groq"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["model"], "openai/gpt-oss-120b");

    // The request actually carried the picked model.
    let reqs = groq.received_requests().await.unwrap();
    let sent: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(sent["model"], "openai/gpt-oss-120b");

    // And Settings is told the same, so the picker shows what is in use.
    let providers: serde_json::Value = client
        .get(format!("{base}/api/v1/providers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let row = providers["llm"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "groq")
        .unwrap();
    assert_eq!(row["model"], "openai/gpt-oss-120b");
}
