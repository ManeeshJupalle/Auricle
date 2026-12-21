//! The Groq model list behind the Settings picker, against a wiremock
//! endpoint serving the list Groq really sent (`fixtures/llm/groq_models.json`,
//! captured 2026-12-20).

use auricle_llm::groq_chat_models;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn captured_list() -> serde_json::Value {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/llm/groq_models.json"),
    )
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

async fn groq_listing(list: serde_json::Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .and(header("authorization", "Bearer test-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(list))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn only_models_that_can_write_a_summary_are_offered() {
    let server = groq_listing(captured_list()).await;
    let models = groq_chat_models(&server.uri(), "test-key").await.unwrap();
    // Left out of the twelve Groq listed: two Whisper models (audio in), two
    // Orpheus voices (speech out), two prompt guards and the safeguard model
    // (moderation), and allam-2-7b (a 4,096-token context).
    assert_eq!(
        models,
        [
            "openai/gpt-oss-120b",
            "openai/gpt-oss-20b",
            "qwen/qwen3.6-27b",
            "qwen/qwen3.8-27b",
        ]
    );
}

#[tokio::test]
async fn a_model_groq_has_turned_off_is_not_offered() {
    let mut list = captured_list();
    for model in list["data"].as_array_mut().unwrap() {
        if model["id"] == "qwen/qwen3.6-27b" {
            model["active"] = false.into();
        }
    }
    let server = groq_listing(list).await;
    let models = groq_chat_models(&server.uri(), "test-key").await.unwrap();
    assert!(
        !models.contains(&"qwen/qwen3.6-27b".to_string()),
        "{models:?}"
    );
    assert!(
        models.contains(&"qwen/qwen3.8-27b".to_string()),
        "{models:?}"
    );
}

#[tokio::test]
async fn a_refused_key_says_what_groq_said() {
    // Groq's answer to a made-up key, as it sent it.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(401).set_body_string(
            r#"{"error":{"message":"Invalid API Key","type":"invalid_request_error","code":"invalid_api_key"}}"#,
        ))
        .mount(&server)
        .await;
    let err = groq_chat_models(&server.uri(), "bad-key")
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("401"), "{err}");
    assert!(err.contains("Invalid API Key"), "{err}");
}

#[tokio::test]
async fn an_answer_that_is_not_a_model_list_is_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>hello</html>"))
        .mount(&server)
        .await;
    let err = groq_chat_models(&server.uri(), "test-key")
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("could not be read"), "{err}");
}
