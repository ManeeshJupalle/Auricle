//! The ChatGPT provider: OpenAI's Responses API (`POST {base}/responses`),
//! asked with the access token of a Sign in with ChatGPT session
//! ([`crate::chatgpt`]). The plan route takes streamed requests only
//! (`"Stream must be set to true"`) and refuses `temperature`, so `complete`
//! streams too and gathers the text. The system prompt goes as
//! `instructions`, as OpenAI's guide asks, with `store: false`.
//!
//! Wire types are from captured exchanges in `fixtures/llm/chatgpt_*`
//! (2026-12-20, a Plus plan). The stream comes with no content type, as
//! `event:` and `data:` lines, and ends after `response.completed` with no
//! `[DONE]`.

use std::time::Duration;

use async_trait::async_trait;
use auricle_core::{ChatGptConfig, Error, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};

use crate::chat::{client_builder, error_text, http_error};
use crate::chatgpt::{access_token, forget_access_token, MANAGE_USAGE_URL};
use crate::stream::{answer_too_long, SseParser, TokenUsage, MAX_ANSWER};
use crate::{LlmProvider, TRUNCATION_NOTICE};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Per read, as for the other cloud providers.
const READ_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_ATTEMPTS: u32 = 4;
const BASE_BACKOFF: Duration = Duration::from_secs(1);

#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    instructions: &'a str,
    input: [InputMessage<'a>; 1],
    store: bool,
    stream: bool,
}

#[derive(Serialize)]
struct InputMessage<'a> {
    role: &'a str,
    content: &'a str,
}

pub struct ChatGptProvider {
    cfg: ChatGptConfig,
    endpoint: String,
    client: reqwest::Client,
}

impl ChatGptProvider {
    pub fn new(cfg: &ChatGptConfig) -> Self {
        ChatGptProvider {
            cfg: cfg.clone(),
            endpoint: format!("{}/responses", cfg.base_url.trim_end_matches('/')),
            client: client_builder(&cfg.base_url)
                .connect_timeout(CONNECT_TIMEOUT)
                .read_timeout(READ_TIMEOUT)
                .build()
                .expect("building http client"),
        }
    }

    /// POST the request; a refusal before the stream opens comes back in
    /// words. When `patient`, a plan that is busy right now is waited out.
    async fn send(&self, system: &str, user: &str, patient: bool) -> Result<reqwest::Response> {
        let request = Request {
            model: &self.cfg.model,
            instructions: system,
            input: [InputMessage {
                role: "user",
                content: user,
            }],
            store: false,
            stream: true,
        };
        let mut attempt = 0;
        loop {
            attempt += 1;
            let token = access_token(&self.cfg).await?;
            let resp = self
                .client
                .post(&self.endpoint)
                .bearer_auth(token)
                .header("accept", "text/event-stream")
                .json(&request)
                .send()
                .await
                .map_err(|e| {
                    Error::Config(format!("the request to ChatGPT failed: {}", http_error(&e)))
                })?;
            let status = resp.status();
            if status.is_success() {
                return Ok(resp);
            }
            let body = error_text(resp).await;
            let refusal = Refusal::read(status.as_u16(), &body);
            // The token may have been ended early: renew it once and ask
            // again. A renewal that fails says the sign-in is over.
            if status == reqwest::StatusCode::UNAUTHORIZED && attempt == 1 {
                forget_access_token(&self.cfg).await;
                continue;
            }
            if patient && refusal.passing() && attempt < MAX_ATTEMPTS {
                tokio::time::sleep(BASE_BACKOFF * 2u32.pow(attempt - 1)).await;
                continue;
            }
            return Err(Error::Config(refusal.words()));
        }
    }

    async fn run(
        &self,
        system: &str,
        user: &str,
        patient: bool,
        tx: &tokio::sync::mpsc::Sender<String>,
    ) -> Result<Option<TokenUsage>> {
        let resp = self.send(system, user, patient).await?;
        let mut body = resp.bytes_stream();
        let mut parser = SseParser::new();
        let mut sent = 0;
        let broke_off = |why: String| Error::Config(format!("the ChatGPT answer broke off: {why}"));
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| broke_off(http_error(&e)))?;
            for payload in parser.push(&chunk).map_err(broke_off)? {
                match parse_event(&payload) {
                    Event::Delta(text) => {
                        sent += text.len();
                        if sent > MAX_ANSWER {
                            return Err(broke_off(answer_too_long()));
                        }
                        if tx.send(text).await.is_err() {
                            return Ok(None); // consumer gone: abandon quietly
                        }
                    }
                    Event::Completed(usage) => {
                        if sent == 0 {
                            return Err(Error::Config(
                                "ChatGPT gave back an empty answer".to_string(),
                            ));
                        }
                        return Ok(usage);
                    }
                    Event::Incomplete { reason, usage } => {
                        if sent == 0 {
                            return Err(Error::Config(format!(
                                "ChatGPT stopped before answering: {reason}"
                            )));
                        }
                        let _ = tx.send(format!("\n\n{TRUNCATION_NOTICE}")).await;
                        return Ok(usage);
                    }
                    Event::Failed(refusal) => return Err(Error::Config(refusal.words())),
                    Event::Other => {}
                }
            }
        }
        Err(Error::Config(
            "the ChatGPT answer ended before it finished".to_string(),
        ))
    }

    async fn gather(&self, system: &str, user: &str, patient: bool) -> Result<String> {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(256);
        let collect = async {
            let mut text = String::new();
            while let Some(piece) = rx.recv().await {
                text.push_str(&piece);
            }
            text
        };
        let run = async {
            let result = self.run(system, user, patient, &tx).await;
            drop(tx);
            result
        };
        let (result, text) = tokio::join!(run, collect);
        result?;
        Ok(text.trim().to_string())
    }
}

#[async_trait]
impl LlmProvider for ChatGptProvider {
    fn id(&self) -> &str {
        "chatgpt"
    }

    fn model(&self) -> &str {
        &self.cfg.model
    }

    async fn complete(&self, system: &str, user: &str) -> Result<String> {
        self.gather(system, user, false).await
    }

    async fn complete_patiently(&self, system: &str, user: &str) -> Result<String> {
        self.gather(system, user, true).await
    }

    async fn chat_stream(
        &self,
        system: &str,
        user: &str,
        tx: tokio::sync::mpsc::Sender<String>,
    ) -> Result<Option<TokenUsage>> {
        self.run(system, user, false, &tx).await
    }
}

/// What one streamed event contributes.
#[derive(Debug, PartialEq)]
enum Event {
    Delta(String),
    Completed(Option<TokenUsage>),
    Incomplete {
        reason: String,
        usage: Option<TokenUsage>,
    },
    Failed(Refusal),
    Other,
}

#[derive(Deserialize)]
struct RawEvent {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    delta: Option<String>,
    #[serde(default)]
    response: Option<RawResponse>,
    /// `error` events carry these at the top level.
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
struct RawResponse {
    #[serde(default)]
    usage: Option<serde_json::Value>,
    #[serde(default)]
    error: Option<RawError>,
    #[serde(default)]
    incomplete_details: Option<serde_json::Value>,
}

#[derive(Deserialize, Default)]
struct RawError {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    param: Option<String>,
}

#[derive(Deserialize)]
struct RawUsage {
    input_tokens: u64,
    output_tokens: u64,
    total_tokens: u64,
}

fn usage_of(response: &Option<RawResponse>) -> Option<TokenUsage> {
    let raw: RawUsage = serde_json::from_value(response.as_ref()?.usage.clone()?).ok()?;
    Some(TokenUsage {
        prompt_tokens: raw.input_tokens,
        completion_tokens: raw.output_tokens,
        total_tokens: raw.total_tokens,
    })
}

fn parse_event(payload: &str) -> Event {
    let Ok(event) = serde_json::from_str::<RawEvent>(payload) else {
        return Event::Other;
    };
    match event.kind.as_str() {
        "response.output_text.delta" => match event.delta {
            Some(d) if !d.is_empty() => Event::Delta(d),
            _ => Event::Other,
        },
        "response.completed" => Event::Completed(usage_of(&event.response)),
        "response.incomplete" => {
            let reason = event
                .response
                .as_ref()
                .and_then(|r| r.incomplete_details.as_ref())
                .and_then(|d| d.get("reason"))
                .and_then(|r| r.as_str())
                .unwrap_or("no reason given")
                .to_string();
            Event::Incomplete {
                reason,
                usage: usage_of(&event.response),
            }
        }
        "response.failed" => {
            let error = event.response.and_then(|r| r.error).unwrap_or_default();
            Event::Failed(Refusal {
                status: None,
                code: error.code,
                message: error.message,
                param: error.param,
            })
        }
        "error" => Event::Failed(Refusal {
            status: None,
            code: event.code,
            message: event.message,
            param: None,
        }),
        _ => Event::Other,
    }
}

/// A request ChatGPT refused, before the stream or in it.
#[derive(Debug, PartialEq)]
struct Refusal {
    status: Option<u16>,
    code: Option<String>,
    message: Option<String>,
    param: Option<String>,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    error: Option<RawError>,
    #[serde(default)]
    detail: Option<serde_json::Value>,
}

impl Refusal {
    fn read(status: u16, body: &str) -> Refusal {
        let parsed: Option<ErrorBody> = serde_json::from_str(body).ok();
        let (code, message, param) = match parsed {
            Some(ErrorBody { error: Some(e), .. }) => (e.code, e.message, e.param),
            Some(ErrorBody {
                detail: Some(d), ..
            }) => (
                None,
                Some(d.as_str().map_or_else(|| d.to_string(), str::to_string)),
                None,
            ),
            _ => (None, Some(body.chars().take(300).collect()), None),
        };
        Refusal {
            status: Some(status),
            code,
            message,
            param,
        }
    }

    /// Busy right now, so worth waiting out for work nobody sits waiting on.
    fn passing(&self) -> bool {
        matches!(
            self.code.as_deref(),
            Some(
                "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable"
            )
        ) || (self.code.is_none() && self.status == Some(503))
    }

    fn words(&self) -> String {
        match self.code.as_deref() {
            Some("subscription_sharing_usage_limit_exceeded") => format!(
                "Auricle has used what it may of your ChatGPT plan for now. See or change \
                 that limit at {MANAGE_USAGE_URL}"
            ),
            Some("subscription_sharing_user_not_eligible") => {
                "Your ChatGPT plan can't be used by other apps. Plus and Pro plans can; \
                 or pick another provider under Settings"
                    .to_string()
            }
            Some("subscription_sharing_invalid_user") => crate::chatgpt::signed_out_message(),
            Some(
                "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable",
            ) => "ChatGPT plan usage is unavailable right now; try again shortly".to_string(),
            _ if self.status == Some(401) => crate::chatgpt::signed_out_message(),
            Some(code) => {
                let mut words = format!("ChatGPT refused the request ({code}");
                if let Some(param) = &self.param {
                    words.push_str(&format!(", {param}"));
                }
                words.push(')');
                if let Some(message) = &self.message {
                    words.push_str(&format!(": {message}"));
                }
                words
            }
            None => match (self.status, &self.message) {
                (Some(status), Some(message)) => {
                    format!("ChatGPT refused the request: HTTP {status}: {message}")
                }
                (Some(status), None) => format!("ChatGPT refused the request: HTTP {status}"),
                (None, Some(message)) => format!("the ChatGPT answer failed: {message}"),
                (None, None) => "the ChatGPT answer failed".to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/llm")
                .join(name),
        )
        .expect("fixture present")
    }

    #[test]
    fn the_captured_stream_reads_as_its_answer_and_usage() {
        let mut parser = SseParser::new();
        let events: Vec<Event> = parser
            .push(fixture("chatgpt_stream.txt").as_bytes())
            .unwrap()
            .iter()
            .map(|p| parse_event(p))
            .collect();
        let answer: String = events
            .iter()
            .filter_map(|e| match e {
                Event::Delta(d) => Some(d.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            answer,
            "A meeting transcription tool turns spoken conversation in a meeting into written text."
        );
        assert_eq!(
            events.last(),
            Some(&Event::Completed(Some(TokenUsage {
                prompt_tokens: 28,
                completion_tokens: 18,
                total_tokens: 46,
            })))
        );
    }

    #[test]
    fn a_failed_or_incomplete_answer_says_why() {
        let failed = parse_event(
            r#"{"type":"response.failed","response":{"error":{"code":"server_error","message":"boom"}}}"#,
        );
        let Event::Failed(refusal) = failed else {
            panic!("{failed:?}");
        };
        assert_eq!(
            refusal.words(),
            "ChatGPT refused the request (server_error): boom"
        );
        assert_eq!(
            parse_event(
                r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#
            ),
            Event::Incomplete {
                reason: "max_output_tokens".to_string(),
                usage: None
            }
        );
    }

    #[test]
    fn captured_refusals_come_back_in_words() {
        let temperature = Refusal::read(400, &fixture("chatgpt_error_temperature.json"));
        assert_eq!(
            temperature.words(),
            "ChatGPT refused the request: HTTP 400: Unsupported parameter: temperature"
        );
        let model = Refusal::read(400, &fixture("chatgpt_error_bad_model.json"));
        assert!(
            model.words().starts_with(
                "ChatGPT refused the request (model_not_found): The 'no-such-model' model"
            ),
            "{}",
            model.words()
        );
        let token = Refusal::read(401, &fixture("chatgpt_error_bad_token.json"));
        assert!(
            token.words().contains("isn't signed in to ChatGPT"),
            "{}",
            token.words()
        );
        assert!(!token.passing());
    }

    #[test]
    fn plan_refusals_follow_openais_error_codes() {
        let limit = Refusal::read(
            429,
            r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"m"}}"#,
        );
        assert!(
            limit.words().contains(MANAGE_USAGE_URL),
            "{}",
            limit.words()
        );
        assert!(!limit.passing());
        let busy = Refusal::read(
            503,
            r#"{"error":{"code":"subscription_sharing_usage_unavailable","message":"m"}}"#,
        );
        assert!(busy.passing());
        let plan = Refusal::read(
            403,
            r#"{"error":{"code":"subscription_sharing_user_not_eligible","message":"m"}}"#,
        );
        assert!(plan.words().contains("Plus and Pro"), "{}", plan.words());
    }
}
