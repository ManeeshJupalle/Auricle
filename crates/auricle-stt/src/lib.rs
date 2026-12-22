//! STT provider abstraction (architecture §4.5) and implementations:
//! `whisper-local` (always), plus `deepgram`, `groq-whisper`, and
//! `openai-compat` behind the default `cloud` feature.
//!
//! Inference/uploads never block capture: every session runs a worker with
//! a bounded chunk queue (drop-oldest-interim + counter).

mod hallucination;
mod language;
mod model;
mod queue;
mod registry;
mod repetition;
mod whisper_local;

#[cfg(feature = "cloud")]
mod deepgram;
#[cfg(feature = "cloud")]
mod openai_batch;

use async_trait::async_trait;
use auricle_core::{AudioChunk, Result, Segment, SttEvent};

pub use language::{check_language, english_only_warning, validate_language};
pub use model::{available_models, default_data_dir, ensure_model, file_sha256, ModelInfo};
pub use registry::{create_provider, provider_ids, provider_statuses, ProviderStatus};
pub use whisper_local::WhisperLocalProvider;

#[cfg(feature = "cloud")]
pub use deepgram::DeepgramProvider;
#[cfg(feature = "cloud")]
pub use openai_batch::OpenAiBatchProvider;

/// A request error in words: reqwest's own text for a timeout is only "error
/// sending request". Of the address it names, only the host stays: the rest
/// can be a password with a `/`, `?` or `#` in it.
fn http_error(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        return "timed out waiting for the server".to_string();
    }
    let text = e.to_string();
    match e.url() {
        Some(url) => text.replace(url.as_str(), &url.origin().ascii_serialization()),
        None => text,
    }
}

/// Longest text taken from one provider reply. A reply covers seconds of audio
/// and this is minutes of speech, so only a broken or hostile one is cut; the
/// checks that follow compare words with words, and stall on megabytes.
#[cfg(feature = "cloud")]
const MAX_TEXT_BYTES: usize = 4096;

/// At most `max` bytes of `text`, never splitting a character.
#[cfg(feature = "cloud")]
fn cut_text(text: &str, max: usize) -> &str {
    &text[..text.floor_char_boundary(max)]
}

/// How a provider processes audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SttKind {
    Local,
    CloudStreaming,
    CloudBatch,
}

impl std::fmt::Display for SttKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SttKind::Local => write!(f, "local"),
            SttKind::CloudStreaming => write!(f, "cloud-streaming"),
            SttKind::CloudBatch => write!(f, "cloud-batch"),
        }
    }
}

/// Per-session configuration handed to a provider.
#[derive(Debug, Clone)]
pub struct SessionCfg {
    pub session_id: String,
    /// "auto" or a language tag ("en", "pt-BR"): see [`validate_language`].
    pub language: String,
}

/// What a session has lost so far: chunks its queue shed, and finals whose
/// transcription failed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SttDrops {
    /// Every chunk lost, interim or final.
    pub chunks: u64,
    /// The finals among `chunks`: transcript lost, not a skipped partial. A
    /// stretch of streamed audio that went unanswered counts as one.
    pub finals: u64,
}

#[async_trait]
pub trait SttProvider: Send + Sync {
    fn id(&self) -> &'static str; // "whisper-local", "deepgram", ...
    fn kind(&self) -> SttKind;
    async fn start_session(&self, cfg: &SessionCfg) -> Result<Box<dyn SttSession>>;
    /// The graphics card this provider transcribes on, if it uses one.
    fn gpu(&self) -> Option<&str> {
        None
    }
}

#[async_trait]
pub trait SttSession: Send {
    async fn feed(&mut self, chunk: AudioChunk) -> Result<()>;
    async fn next_event(&mut self) -> Option<SttEvent>;
    /// Ask the worker to wind down, and wait for it. Cancel safe: the worker
    /// stays the session's, so dropping the session still ends it.
    async fn finish(&mut self) -> Result<Vec<Segment>>;
    /// Running totals of what this session lost; still valid after `finish`,
    /// and then with any final it was given and never got to.
    fn drops(&self) -> SttDrops {
        SttDrops::default()
    }
    /// Chunks waiting, plus the final being worked on. A caller in no hurry
    /// feeds while this is low, and so never fills a queue that sheds when
    /// full; at zero, every final fed has had its event sent. Always zero
    /// from a session that queues nothing.
    fn backlog(&self) -> usize {
        0
    }
}
