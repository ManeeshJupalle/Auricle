//! LLM summarization: one OpenAI-compatible chat client covers Ollama,
//! Groq, and any compatible endpoint (configurable base_url), and the
//! Responses API client covers the user's own ChatGPT plan. Response types
//! are derived from real captured payloads in `fixtures/llm/` (see
//! docs/PHASE6A_REPORT.md).

mod chat;
mod chatgpt;
mod mapreduce;
mod responses;
mod stream;
mod templates;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use auricle_core::{Config, Error, Result};

pub use chat::{OpenAiChatProvider, TRUNCATION_NOTICE};
pub use chatgpt::{
    begin_sign_in, chatgpt_account, chatgpt_models, finish_sign_in, sign_out, SignIn,
    CALLBACK_PATH, MANAGE_USAGE_URL,
};
pub use mapreduce::{chunk_by_lines, estimate_tokens, summarize, MAP_REDUCE_TOKEN_THRESHOLD};
pub use responses::ChatGptProvider;
pub use stream::{parse_stream_frame, FrameOut, SseParser, TokenUsage, DONE_SENTINEL};
pub use templates::{
    list_templates, load_template, TemplateInfo, DEFAULT_TEMPLATES, DICTATION_POLISH,
};

// PHASE-NEXT: native Anthropic variant — skipped in this build because no
// ANTHROPIC_API_KEY was available to capture a real payload against
// (payload-first rule); the trait below is where it plugs in.

#[async_trait]
pub trait LlmProvider: Send + Sync {
    fn id(&self) -> &str;
    fn model(&self) -> &str;
    /// One chat completion: system prompt + user content -> assistant text.
    async fn complete(&self, system: &str, user: &str) -> Result<String>;

    /// [`complete`](Self::complete) for work nobody sits waiting on, such as
    /// a portion of a long summary, where a provider may also wait out a
    /// passing server error that `complete` reports at once.
    async fn complete_patiently(&self, system: &str, user: &str) -> Result<String> {
        self.complete(system, user).await
    }

    /// Streaming chat completion: answer fragments are delivered through
    /// `tx` as they arrive; returns the provider-reported token usage (if
    /// any) once the stream ends. A closed receiver aborts the stream
    /// without error — the consumer walked away.
    ///
    /// Default: wraps [`complete`](Self::complete), delivering the whole
    /// answer as one fragment. Providers with native streaming override it.
    async fn chat_stream(
        &self,
        system: &str,
        user: &str,
        tx: tokio::sync::mpsc::Sender<String>,
    ) -> Result<Option<TokenUsage>> {
        let text = self.complete(system, user).await?;
        let _ = tx.send(text).await;
        Ok(None)
    }
}

/// Readiness of one LLM provider for the API/UI pickers.
#[derive(Debug, Clone)]
pub struct LlmProviderStatus {
    pub id: &'static str,
    pub model: String,
    pub ready: bool,
    pub detail: String,
    /// How much of the model Ollama holds in GPU memory, in percent, while
    /// it has the model loaded. `None` for every other provider.
    pub gpu_percent: Option<u8>,
}

pub fn llm_provider_ids() -> &'static [&'static str] {
    &["ollama", "groq", "openai-compat", "chatgpt"]
}

/// How long the Ollama check may take. A running Ollama answers in a few
/// milliseconds. Windows takes about two seconds to refuse a connection to a
/// closed local port, so an Ollama that isn't there shows up as this running
/// out, not as a refusal.
const OLLAMA_CHECK_TIMEOUT: Duration = Duration::from_millis(800);

/// What asking Ollama for its models came to.
enum OllamaModels {
    NotAnswering,
    /// Something answered, but not with a list this can read.
    Unreadable,
    Listed(Vec<String>),
}

/// The models behind an OpenAI-compatible `GET {base}/models`. The shape is
/// from Ollama's API documentation, not a captured payload, so anything that
/// doesn't parse is `Unreadable` rather than an empty list.
async fn ollama_models(base_url: &str) -> OllamaModels {
    #[derive(serde::Deserialize)]
    struct List {
        data: Vec<Entry>,
    }
    #[derive(serde::Deserialize)]
    struct Entry {
        id: String,
    }
    let Ok(client) = chat::client_builder(base_url).build() else {
        return OllamaModels::NotAnswering;
    };
    let Ok(resp) = client.get(format!("{base_url}/models")).send().await else {
        return OllamaModels::NotAnswering;
    };
    let body = chat::read_body(resp).await.unwrap_or_default();
    match serde_json::from_slice::<List>(&body) {
        Ok(list) => OllamaModels::Listed(list.data.into_iter().map(|m| m.id).collect()),
        Err(_) => OllamaModels::Unreadable,
    }
}

/// Ollama lists every model with its tag, and reads a name without one as
/// `:latest`.
fn ollama_has_model(listed: &[String], model: &str) -> bool {
    listed.iter().any(|id| {
        id == model || (!model.contains(':') && id.strip_suffix(":latest") == Some(model))
    })
}

/// How much of `model` Ollama holds in GPU memory, in percent, from
/// `GET /api/ps` on its own API root (the base URL without `/v1`). The shape
/// is a captured response, `fixtures/llm/ollama_ps.json`. `None` when the
/// model isn't loaded, as Ollama unloads one after a few idle minutes, or
/// when nothing readable comes back.
async fn ollama_gpu_percent(base_url: &str, model: &str) -> Option<u8> {
    #[derive(serde::Deserialize)]
    struct Running {
        models: Vec<Loaded>,
    }
    #[derive(serde::Deserialize)]
    struct Loaded {
        name: String,
        size: u64,
        size_vram: u64,
    }
    let root = base_url.strip_suffix("/v1").unwrap_or(base_url);
    let client = chat::client_builder(base_url).build().ok()?;
    let resp = client.get(format!("{root}/api/ps")).send().await.ok()?;
    let running: Running = serde_json::from_slice(&chat::read_body(resp).await.ok()?).ok()?;
    let loaded = running
        .models
        .into_iter()
        .find(|m| ollama_has_model(std::slice::from_ref(&m.name), model))?;
    (loaded.size > 0).then(|| (loaded.size_vram.min(loaded.size) * 100 / loaded.size) as u8)
}

/// Whether Ollama is up and has the configured model, and how much of it is
/// on the GPU when it's loaded. It has no key to look for, so asking it is
/// the only way to know. Takes up to twice [`OLLAMA_CHECK_TIMEOUT`]. An
/// answer that can't be read counts as ready: this must not hide a setup
/// that works.
pub async fn ollama_status(cfg: &Config) -> LlmProviderStatus {
    let base_url = cfg.llm.ollama.base_url.trim_end_matches('/');
    let model = &cfg.llm.ollama.model;
    let models = tokio::time::timeout(OLLAMA_CHECK_TIMEOUT, ollama_models(base_url))
        .await
        .unwrap_or(OllamaModels::NotAnswering);
    let (ready, detail) = match models {
        OllamaModels::NotAnswering => (false, chat::ollama_not_answering(base_url, model)),
        OllamaModels::Listed(listed) if !ollama_has_model(&listed, model) => {
            (false, chat::ollama_model_missing(model))
        }
        OllamaModels::Listed(_) | OllamaModels::Unreadable => (true, ollama_endpoint(base_url)),
    };
    let gpu_percent = if ready {
        tokio::time::timeout(OLLAMA_CHECK_TIMEOUT, ollama_gpu_percent(base_url, model))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    LlmProviderStatus {
        id: "ollama",
        model: model.clone(),
        ready,
        detail,
        gpu_percent,
    }
}

fn ollama_endpoint(base_url: &str) -> String {
    let base_url = auricle_core::without_credentials(base_url);
    format!("local endpoint {base_url}")
}

/// How long asking Groq for its models may take. Settings waits on it.
const MODEL_LIST_TIMEOUT: Duration = Duration::from_secs(10);

/// The least context a cloud model needs: one summary call carries up to
/// [`MAP_REDUCE_TOKEN_THRESHOLD`] estimated tokens, which is sized for an 8k
/// window.
const MIN_CONTEXT_WINDOW: u64 = 8_192;

/// The models Groq offers `api_key` for summaries and answers, by id, sorted,
/// from its `GET {base}/models` (captured: `fixtures/llm/groq_models.json`).
/// That list also carries speech, transcription and moderation models, and
/// ones too small for a summary call. Kept: active, text in and text out, a
/// context of at least [`MIN_CONTEXT_WINDOW`], and no "guard" in the id, as
/// Groq lists its moderation models as text models too. A model listed
/// without one of these fields is left out.
pub async fn groq_chat_models(base_url: &str, api_key: &str) -> Result<Vec<String>> {
    #[derive(serde::Deserialize)]
    struct List {
        data: Vec<Entry>,
    }
    #[derive(serde::Deserialize)]
    struct Entry {
        id: String,
        #[serde(default)]
        active: bool,
        #[serde(default)]
        context_window: u64,
        #[serde(default)]
        input_modalities: Vec<String>,
        #[serde(default)]
        output_modalities: Vec<String>,
    }
    let base_url = base_url.trim_end_matches('/');
    let failed = |why: String| Error::Config(format!("asking Groq for its models failed: {why}"));
    let client = chat::client_builder(base_url)
        .timeout(MODEL_LIST_TIMEOUT)
        .build()
        .map_err(|e| failed(e.to_string()))?;
    let resp = client
        .get(format!("{base_url}/models"))
        .bearer_auth(api_key)
        .send()
        .await
        .map_err(|e| failed(chat::http_error(&e)))?;
    let status = resp.status();
    if !status.is_success() {
        let head: String = chat::error_text(resp).await.chars().take(300).collect();
        return Err(failed(format!("HTTP {status}: {head}")));
    }
    let list: List = chat::read_body(resp)
        .await
        .and_then(|body| serde_json::from_slice(&body).map_err(|e| e.to_string()))
        .map_err(|e| failed(format!("the list could not be read: {e}")))?;
    let text = |modalities: &[String]| modalities.iter().any(|m| m == "text");
    let mut ids: Vec<String> = list
        .data
        .into_iter()
        .filter(|m| {
            m.active
                && m.context_window >= MIN_CONTEXT_WINDOW
                && text(&m.input_modalities)
                && text(&m.output_modalities)
                && !m.id.contains("guard")
        })
        .map(|m| m.id)
        .collect();
    ids.sort();
    Ok(ids)
}

/// The config keys that name the variables holding the API keys.
const GROQ_KEY_ENV: &str = "llm.groq.api_key_env";
const OPENAI_KEY_ENV: &str = "llm.openai-compat.api_key_env";

/// Readiness without construction or network: key presence only. Ollama has
/// no key, so it is always ready here; [`ollama_status`] asks it.
pub fn llm_provider_statuses(cfg: &Config) -> Vec<LlmProviderStatus> {
    let key_status = |key: &str, var: &str| {
        let shown = auricle_core::env_name_shown(key, var);
        if auricle_core::secret_present(var) {
            (true, format!("key present ({shown})"))
        } else {
            (
                false,
                format!("{shown} not set (environment or credential store)"),
            )
        }
    };
    let groq = key_status(GROQ_KEY_ENV, &cfg.llm.groq.api_key_env);
    let openai = key_status(OPENAI_KEY_ENV, &cfg.llm.openai_compat.api_key_env);
    vec![
        LlmProviderStatus {
            id: "ollama",
            model: cfg.llm.ollama.model.clone(),
            ready: true,
            detail: ollama_endpoint(&cfg.llm.ollama.base_url),
            gpu_percent: None,
        },
        LlmProviderStatus {
            id: "groq",
            model: cfg.llm.groq.model.clone(),
            ready: groq.0,
            detail: groq.1,
            gpu_percent: None,
        },
        LlmProviderStatus {
            id: "openai-compat",
            model: cfg.llm.openai_compat.model.clone(),
            ready: openai.0,
            detail: openai.1,
            gpu_percent: None,
        },
        chatgpt_status(&cfg.llm.chatgpt),
    ]
}

/// ChatGPT is ready once signed in with a model to ask. From the credential
/// store only: whether the plan still answers shows on the first request.
fn chatgpt_status(cfg: &auricle_core::ChatGptConfig) -> LlmProviderStatus {
    let (ready, detail) = match chatgpt_account(cfg) {
        None => (false, "not signed in to ChatGPT".to_string()),
        Some(_) if cfg.model.trim().is_empty() => (
            false,
            "signed in to ChatGPT; no model picked yet".to_string(),
        ),
        Some(email) if email.is_empty() => (true, "signed in to ChatGPT".to_string()),
        Some(email) => (true, format!("signed in to ChatGPT as {email}")),
    };
    LlmProviderStatus {
        id: "chatgpt",
        model: cfg.model.clone(),
        ready,
        detail,
        gpu_percent: None,
    }
}

/// Construct a provider by id. Keys are read from the env var named in
/// config, held in memory only.
pub fn create_llm_provider(id: &str, cfg: &Config) -> Result<Arc<dyn LlmProvider>> {
    match id {
        "ollama" => Ok(Arc::new(OpenAiChatProvider::new(
            "ollama",
            &cfg.llm.ollama.base_url,
            &cfg.llm.ollama.model,
            None,
        ))),
        "groq" => {
            let key = auricle_core::secret_lookup(&cfg.llm.groq.api_key_env).ok_or_else(|| {
                Error::Config(format!(
                    "groq LLM key {} is not set (environment or credential store)",
                    auricle_core::env_name_shown(GROQ_KEY_ENV, &cfg.llm.groq.api_key_env)
                ))
            })?;
            Ok(Arc::new(OpenAiChatProvider::new(
                "groq",
                &cfg.llm.groq.base_url,
                &cfg.llm.groq.model,
                Some(key),
            )))
        }
        "openai-compat" => {
            let key = auricle_core::secret_lookup(&cfg.llm.openai_compat.api_key_env).ok_or_else(
                || {
                    Error::Config(format!(
                        "openai-compat LLM key {} is not set (environment or credential store)",
                        auricle_core::env_name_shown(
                            OPENAI_KEY_ENV,
                            &cfg.llm.openai_compat.api_key_env
                        )
                    ))
                },
            )?;
            Ok(Arc::new(OpenAiChatProvider::new(
                "openai-compat",
                &cfg.llm.openai_compat.base_url,
                &cfg.llm.openai_compat.model,
                Some(key),
            )))
        }
        "chatgpt" => {
            let chatgpt = &cfg.llm.chatgpt;
            if chatgpt_account(chatgpt).is_none() {
                return Err(Error::Config(chatgpt::signed_out_message()));
            }
            if chatgpt.model.trim().is_empty() {
                return Err(Error::Config(
                    "no ChatGPT model is picked yet. Pick one under Settings".to_string(),
                ));
            }
            Ok(Arc::new(ChatGptProvider::new(chatgpt)))
        }
        other => Err(Error::Config(format!(
            "unknown llm provider \"{other}\" (available: {})",
            llm_provider_ids().join(", ")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_cover_all_ids() {
        let statuses = llm_provider_statuses(&Config::default());
        let ids: Vec<_> = statuses.iter().map(|s| s.id).collect();
        assert_eq!(ids, llm_provider_ids());
        // Ollama never gates on a key.
        assert!(statuses[0].ready);
    }

    #[test]
    fn unknown_provider_and_missing_key_are_clean_errors() {
        let mut cfg = Config::default();
        cfg.llm.groq.api_key_env = "AURICLE_TEST_NO_KEY_LLM".to_string();

        let err = create_llm_provider("nope", &cfg).map(|_| ()).unwrap_err();
        assert!(err.to_string().contains("unknown llm provider"), "{err}");

        let err = create_llm_provider("groq", &cfg).map(|_| ()).unwrap_err();
        assert!(err.to_string().contains("AURICLE_TEST_NO_KEY_LLM"), "{err}");
    }

    #[test]
    fn a_key_pasted_where_its_name_goes_is_never_printed() {
        let pasted = "gsk_Ab3dEfGh1jKlMnOpQrStUvWxYz";
        let mut cfg = Config::default();
        cfg.llm.groq.api_key_env = pasted.to_string();
        cfg.llm.openai_compat.api_key_env = pasted.to_string();

        let mut said: Vec<String> = llm_provider_statuses(&cfg)
            .into_iter()
            .map(|s| s.detail)
            .collect();
        for id in ["groq", "openai-compat"] {
            let err = create_llm_provider(id, &cfg).map(|_| ()).unwrap_err();
            said.push(err.to_string());
        }
        let said = said.join("\n");
        assert!(!said.contains(pasted), "{said}");
        assert_eq!(said.matches("llm.groq.api_key_env").count(), 2, "{said}");
    }

    #[test]
    fn a_model_without_a_tag_means_latest() {
        let listed = ["llama3.1:latest".to_string(), "qwen3:8b".to_string()];
        assert!(ollama_has_model(&listed, "llama3.1"));
        assert!(ollama_has_model(&listed, "llama3.1:latest"));
        assert!(ollama_has_model(&listed, "qwen3:8b"));
        assert!(!ollama_has_model(&listed, "qwen3"), "qwen3 is qwen3:latest");
        assert!(!ollama_has_model(&listed, "llama3.1:70b"));
    }
}
