use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// The config file's name under the data root, where it is found without
/// `--config`.
pub const CONFIG_FILE_NAME: &str = "auricle.toml";

/// Values `[stt].provider` accepts.
pub const STT_PROVIDER_IDS: &[&str] =
    &["whisper-local", "deepgram", "groq-whisper", "openai-compat"];

/// Values `[llm].provider` and `[copilot].provider` accept.
pub const LLM_PROVIDER_IDS: &[&str] = &["ollama", "groq", "openai-compat", "chatgpt"];

/// The `[audio]` section of `auricle.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct AudioConfig {
    /// Mic device: "default" or an exact device name from `auricle devices`.
    pub mic_device: String,
    /// Loopback device: "default" or an exact output device name.
    pub loopback_device: String,
    /// Keep per-channel raw WAVs alongside session data (privacy default: off).
    pub retain_raw_audio: bool,
}

impl Default for AudioConfig {
    fn default() -> Self {
        AudioConfig {
            mic_device: "default".to_string(),
            loopback_device: "default".to_string(),
            retain_raw_audio: false,
        }
    }
}

/// The `[stt]` section: default provider and per-provider settings.
/// API keys are named by env var only — never stored in config or on disk.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct SttConfig {
    /// Default provider id: "whisper-local", "deepgram", "groq-whisper",
    /// "openai-compat".
    pub provider: String,
    /// Spoken language hint passed to the provider, e.g. "en".
    pub language: String,
    /// Drop mic lines that repeat what loopback just played: the far side
    /// heard through the speakers. A wrong match deletes the user's own
    /// words, so it can be turned off. Each drop is counted in the session's
    /// `meta.dropped.bleed_finals`.
    pub drop_mic_bleed: bool,
    #[serde(rename = "whisper-local")]
    pub whisper_local: WhisperLocalConfig,
    pub deepgram: DeepgramConfig,
    #[serde(rename = "groq-whisper")]
    pub groq_whisper: GroqWhisperConfig,
    #[serde(rename = "openai-compat")]
    pub openai_compat: OpenAiCompatConfig,
}

impl Default for SttConfig {
    fn default() -> Self {
        SttConfig {
            provider: "whisper-local".to_string(),
            language: "en".to_string(),
            drop_mic_bleed: true,
            whisper_local: WhisperLocalConfig::default(),
            deepgram: DeepgramConfig::default(),
            groq_whisper: GroqWhisperConfig::default(),
            openai_compat: OpenAiCompatConfig::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct WhisperLocalConfig {
    pub model: String,
    /// Run inference on a dedicated GPU when the build has the `vulkan`
    /// feature and finds one; integrated graphics and every other build stay
    /// on the CPU. `false` keeps it on the CPU regardless.
    pub use_gpu: bool,
}

impl Default for WhisperLocalConfig {
    fn default() -> Self {
        WhisperLocalConfig {
            // base.en keeps up with real time on ordinary laptop CPUs;
            // small.en measurably cannot (benches/RESULTS.md, Phase 2
            // report) and live sessions degrade into shedding. Users who
            // want small.en's accuracy for offline-ish use opt in via
            // config or the Settings view.
            model: "base.en".to_string(),
            use_gpu: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct DeepgramConfig {
    pub api_key_env: String,
    pub model: String,
}

impl Default for DeepgramConfig {
    fn default() -> Self {
        DeepgramConfig {
            api_key_env: "DEEPGRAM_API_KEY".to_string(),
            model: "nova-3".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct GroqWhisperConfig {
    pub api_key_env: String,
    pub model: String,
    pub base_url: String,
}

impl Default for GroqWhisperConfig {
    fn default() -> Self {
        GroqWhisperConfig {
            api_key_env: "GROQ_API_KEY".to_string(),
            model: "whisper-large-v3-turbo".to_string(),
            base_url: "https://api.groq.com/openai/v1".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct OpenAiCompatConfig {
    pub api_key_env: String,
    pub model: String,
    pub base_url: String,
}

impl Default for OpenAiCompatConfig {
    fn default() -> Self {
        OpenAiCompatConfig {
            api_key_env: "OPENAI_API_KEY".to_string(),
            model: "whisper-1".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
        }
    }
}

/// The `[llm]` section: default LLM provider for summaries and
/// per-provider settings. One OpenAI-compatible client covers Ollama, Groq
/// and any compatible endpoint (configurable base_url); keys via env only.
/// ChatGPT is the user's own ChatGPT plan, signed in from Settings.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct LlmConfig {
    /// Default provider id: "ollama", "groq", "openai-compat", "chatgpt".
    pub provider: String,
    pub ollama: OllamaConfig,
    pub groq: GroqLlmConfig,
    #[serde(rename = "openai-compat")]
    pub openai_compat: OpenAiLlmConfig,
    pub chatgpt: ChatGptConfig,
}

impl Default for LlmConfig {
    fn default() -> Self {
        LlmConfig {
            provider: "ollama".to_string(),
            ollama: OllamaConfig::default(),
            groq: GroqLlmConfig::default(),
            openai_compat: OpenAiLlmConfig::default(),
            chatgpt: ChatGptConfig::default(),
        }
    }
}

/// `[llm.chatgpt]`: the user's ChatGPT plan, through OpenAI's Sign in with
/// ChatGPT. There is no key: the sign-in is kept in the OS credential store
/// under `credential_name`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct ChatGptConfig {
    /// Where sign-in, token refresh and sign-out go.
    pub auth_url: String,
    /// Where the models are listed and asked.
    pub base_url: String,
    /// The model's slug, as `GET {base_url}/models` lists it. The default is
    /// the one that plan's list called its fast everyday model when captured
    /// (`fixtures/llm/chatgpt_models.json`). Empty means none: the dashboard
    /// then saves the first one the plan lists.
    pub model: String,
    /// The credential-store entry that holds the sign-in.
    pub credential_name: String,
}

impl Default for ChatGptConfig {
    fn default() -> Self {
        ChatGptConfig {
            auth_url: "https://auth.openai.com".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-6.2-sol".to_string(),
            credential_name: "AURICLE_CHATGPT_SIGN_IN".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct OllamaConfig {
    pub base_url: String,
    pub model: String,
}

impl Default for OllamaConfig {
    fn default() -> Self {
        OllamaConfig {
            // Not `localhost`: Ollama listens on 127.0.0.1 only, and that name
            // tries [::1] first, where another user's program could answer.
            base_url: "http://127.0.0.1:11434/v1".to_string(),
            model: "llama3.1".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct GroqLlmConfig {
    pub api_key_env: String,
    pub base_url: String,
    pub model: String,
}

impl Default for GroqLlmConfig {
    fn default() -> Self {
        GroqLlmConfig {
            api_key_env: "GROQ_API_KEY".to_string(),
            base_url: "https://api.groq.com/openai/v1".to_string(),
            // Groq shut down llama-3.3-70b-versatile on 2026-08-16. Qwen 3.8
            // answers without a thinking pass unless asked for one, so a
            // copilot answer starts fast and a short reply such as a title
            // isn't spent on reasoning. Its sibling qwen3.6-27b thinks by
            // default and puts the thinking in the answer.
            model: "qwen/qwen3.8-27b".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct OpenAiLlmConfig {
    pub api_key_env: String,
    pub base_url: String,
    pub model: String,
}

impl Default for OpenAiLlmConfig {
    fn default() -> Self {
        OpenAiLlmConfig {
            api_key_env: "OPENAI_API_KEY".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-4o-mini".to_string(),
        }
    }
}

/// The `[copilot]` section: the screen-aware assistant layer
/// (COPILOT_ARCHITECTURE §3). The hotkey keys are accepted but unused: the
/// overlay reads its hotkeys from its own `overlay.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct CopilotConfig {
    /// Rolling in-memory transcript window fed to asks, in minutes.
    pub transcript_window_min: u64,
    /// The window for an ask answered on this machine (Ollama, or any
    /// endpoint on localhost), when shorter. A local model's wait is mostly
    /// reading the prompt: llama3.1 on a 2019 laptop with a GTX 1660 Ti gave
    /// its first word in about 3.5 s with 2 minutes of transcript and 20 s
    /// with 10.
    pub local_transcript_window_min: u64,
    /// Screen OCR text is truncated to this many characters before it
    /// enters the prompt.
    pub max_screen_chars: usize,
    /// Persist asks (question + screen context + answer) to the database.
    /// Default OFF: nothing screen- or question-derived is stored.
    pub retain_context: bool,
    pub hotkey_summon: String,
    pub hotkey_quick: String,
    /// LLM provider for asks; None falls back to `[llm].provider`.
    pub provider: Option<String>,
}

impl Default for CopilotConfig {
    fn default() -> Self {
        CopilotConfig {
            transcript_window_min: 10,
            local_transcript_window_min: 2,
            max_screen_chars: 6_000,
            retain_context: false,
            hotkey_summon: "Ctrl+Shift+Space".to_string(),
            hotkey_quick: "Ctrl+Shift+A".to_string(),
            provider: None,
        }
    }
}

/// The `[server]` section.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Listen address. Non-localhost binds require the bearer token env var.
    pub bind: String,
    /// Env var holding the bearer token (read only for non-localhost binds;
    /// the token itself is never stored in config).
    pub token_env: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            bind: "127.0.0.1:4820".to_string(),
            token_env: "AURICLE_TOKEN".to_string(),
        }
    }
}

/// What [`Config::discover`] came back with.
#[derive(Debug)]
pub struct LoadedConfig {
    pub config: Config,
    /// The file it was read from, or None for the built-in defaults.
    pub path: Option<PathBuf>,
    /// Anything wrong that didn't stop the load, for the caller to show.
    pub warnings: Vec<String>,
}

/// Root configuration. Unknown keys never fail a load, so future additions
/// don't break older builds; [`Config::discover`] reports them as warnings.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub audio: AudioConfig,
    pub stt: SttConfig,
    pub llm: LlmConfig,
    pub copilot: CopilotConfig,
    pub server: ServerConfig,
}

impl Config {
    /// Load configuration from a TOML file.
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Config(format!("cannot read {}: {e}", path.display())))?;
        Config::parse(&text)
    }

    /// Parse configuration from a TOML string.
    pub fn parse(text: &str) -> Result<Config> {
        toml::from_str(text).map_err(|e| Error::Config(format!("invalid TOML: {e}")))
    }

    /// Find and check the config: `explicit` if given (it must exist), else
    /// `auricle.toml` under `data_root` if there is one, else the built-in
    /// defaults. `required` lists the keys the command can't run without, as
    /// in [`validate`](Self::validate): a bad value there is an error, and
    /// anything else wrong is a warning, so a typo in `[llm]` can't stop a
    /// command that never reaches it.
    ///
    /// A file found on its own never stops a command. Nobody asked for it, and
    /// builds that predate this lookup never read it, so whatever is in it must
    /// not stop what used to start: it is set aside with a warning, leaving the
    /// defaults, which keep everything local.
    pub fn discover(
        explicit: Option<&Path>,
        data_root: Option<&Path>,
        required: &[&str],
    ) -> Result<LoadedConfig> {
        let default_file = data_root.map(|root| root.join(CONFIG_FILE_NAME));
        let path = match (explicit, &default_file) {
            (Some(path), _) => path,
            (None, Some(path)) if path.is_file() => path.as_path(),
            _ => {
                return Ok(LoadedConfig {
                    config: Config::default(),
                    path: None,
                    warnings: Vec::new(),
                })
            }
        };

        match Config::read_checked(path, required) {
            Ok((config, warnings)) => Ok(LoadedConfig {
                config,
                path: Some(path.to_path_buf()),
                warnings,
            }),
            Err(e) if explicit.is_some() => Err(e),
            Err(e) => Ok(LoadedConfig {
                config: Config::default(),
                path: None,
                warnings: vec![format!("{e}; ignoring this file and using the defaults")],
            }),
        }
    }

    fn read_checked(path: &Path, required: &[&str]) -> Result<(Config, Vec<String>)> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Config(format!("cannot read {}: {e}", path.display())))?;
        let cfg: Config = toml::from_str(&text)
            .map_err(|e| Error::Config(format!("{}: invalid TOML: {e}", path.display())))?;
        let (fatal, others): (Vec<_>, Vec<_>) = cfg
            .problems()
            .into_iter()
            .partition(|problem| is_required(problem, required));
        if !fatal.is_empty() {
            let fatal = fatal.join("; ");
            return Err(Error::Config(format!("{}: {fatal}", path.display())));
        }
        let unknown = unknown_keys(&text)
            .into_iter()
            .map(|key| format!("unknown key `{key}` is ignored, check its spelling"));
        let warnings = others
            .into_iter()
            .chain(cfg.unencrypted())
            .chain(unknown)
            .map(|warning| format!("{}: {warning}", path.display()))
            .collect();
        Ok((cfg, warnings))
    }

    /// Check the values a typo would otherwise turn into a confusing failure
    /// much later. Anything needing a provider or device to answer (model
    /// names, whether a key is set) is left to those code paths. `required`
    /// holds dotted keys or their prefixes, like `server.bind` or `audio.`;
    /// values outside it aren't checked.
    pub fn validate(&self, required: &[&str]) -> Result<()> {
        let problems: Vec<_> = self
            .problems()
            .into_iter()
            .filter(|problem| is_required(problem, required))
            .collect();
        if problems.is_empty() {
            Ok(())
        } else {
            Err(Error::Config(problems.join("; ")))
        }
    }

    /// Endpoints on another machine reached over plain `http://`. Kept out of
    /// [`problems`](Self::problems), where one the command requires would stop
    /// it: a server on the user's own network has to keep working.
    fn unencrypted(&self) -> Vec<String> {
        let (stt, llm) = (&self.stt, &self.llm);
        [
            ("stt.groq-whisper.base_url", &stt.groq_whisper.base_url),
            ("stt.openai-compat.base_url", &stt.openai_compat.base_url),
            ("llm.ollama.base_url", &llm.ollama.base_url),
            ("llm.groq.base_url", &llm.groq.base_url),
            ("llm.openai-compat.base_url", &llm.openai_compat.base_url),
            ("llm.chatgpt.auth_url", &llm.chatgpt.auth_url),
            ("llm.chatgpt.base_url", &llm.chatgpt.base_url),
        ]
        .into_iter()
        .filter(|(_, value)| {
            url::Url::parse(value).is_ok_and(|url| url.scheme() == "http")
                && !is_loopback_url(value)
        })
        .map(|(key, _)| {
            format!(
                "{key} is http:// to another machine, so what is sent there, \
                 any API key included, travels unencrypted"
            )
        })
        .collect()
    }

    /// Each one starts with its dotted key, which [`is_required`] relies on.
    fn problems(&self) -> Vec<String> {
        let (stt, llm) = (&self.stt, &self.llm);
        [
            not_empty("audio.mic_device", &self.audio.mic_device),
            not_empty("audio.loopback_device", &self.audio.loopback_device),
            one_of("stt.provider", &stt.provider, STT_PROVIDER_IDS),
            language_tag("stt.language", &stt.language),
            not_empty("stt.whisper-local.model", &stt.whisper_local.model),
            env_name("stt.deepgram.api_key_env", &stt.deepgram.api_key_env),
            not_empty("stt.deepgram.model", &stt.deepgram.model),
            env_name(
                "stt.groq-whisper.api_key_env",
                &stt.groq_whisper.api_key_env,
            ),
            not_empty("stt.groq-whisper.model", &stt.groq_whisper.model),
            http_url("stt.groq-whisper.base_url", &stt.groq_whisper.base_url),
            env_name(
                "stt.openai-compat.api_key_env",
                &stt.openai_compat.api_key_env,
            ),
            not_empty("stt.openai-compat.model", &stt.openai_compat.model),
            http_url("stt.openai-compat.base_url", &stt.openai_compat.base_url),
            one_of("llm.provider", &llm.provider, LLM_PROVIDER_IDS),
            http_url("llm.ollama.base_url", &llm.ollama.base_url),
            not_empty("llm.ollama.model", &llm.ollama.model),
            env_name("llm.groq.api_key_env", &llm.groq.api_key_env),
            http_url("llm.groq.base_url", &llm.groq.base_url),
            not_empty("llm.groq.model", &llm.groq.model),
            env_name(
                "llm.openai-compat.api_key_env",
                &llm.openai_compat.api_key_env,
            ),
            http_url("llm.openai-compat.base_url", &llm.openai_compat.base_url),
            not_empty("llm.openai-compat.model", &llm.openai_compat.model),
            http_url("llm.chatgpt.auth_url", &llm.chatgpt.auth_url),
            http_url("llm.chatgpt.base_url", &llm.chatgpt.base_url),
            not_empty("llm.chatgpt.credential_name", &llm.chatgpt.credential_name),
            (self.copilot.transcript_window_min == 0)
                .then(|| "copilot.transcript_window_min = 0 gives asks no transcript".to_string()),
            self.copilot
                .provider
                .as_deref()
                .and_then(|p| one_of("copilot.provider", p, LLM_PROVIDER_IDS)),
            socket_addr("server.bind", &self.server.bind),
            env_name("server.token_env", &self.server.token_env),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

fn is_required(problem: &str, required: &[&str]) -> bool {
    required.iter().any(|key| problem.starts_with(key))
}

/// The host a request to `url` goes to, an IPv6 one without its brackets.
/// Read by the parser the HTTP client uses, so the two can't disagree over
/// `https:///host` or `https://host\@localhost`. `None` when it can't be read.
pub fn url_host(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    let host = url.host_str()?.trim_matches(['[', ']']);
    (!host.is_empty()).then(|| host.to_string())
}

/// Whether a base URL points at this machine. One whose host can't be read
/// counts as remote.
pub fn is_loopback_url(url: &str) -> bool {
    url_host(url).is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

/// `url` without the `user:password@` it may carry, for a message. Works on
/// the text, as a value worth reporting may not be a URL at all.
pub fn without_credentials(url: &str) -> String {
    let slashes = ['/', '\\'];
    // The HTTP client takes `https:/host` and `https:host` too.
    let start = match url.split_once(':') {
        Some((scheme, rest))
            if rest.starts_with(slashes)
                || scheme.eq_ignore_ascii_case("http")
                || scheme.eq_ignore_ascii_case("https") =>
        {
            url.len() - rest.trim_start_matches(slashes).len()
        }
        _ => 0,
    };
    let (scheme, rest) = url.split_at(start);
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or_default();
    // One of those in a password ends the authority inside it, and what comes
    // before can still read as a host and a port. So a password is taken to
    // run from a `:` there to the last `@` of all: a wrong address in a
    // message is better than part of a password.
    let within = if authority.contains(':') {
        rest
    } else {
        authority
    };
    match within.rfind('@') {
        Some(at) => format!("{scheme}{}", &rest[at + 1..]),
        None => url.to_string(),
    }
}

fn not_empty(key: &str, value: &str) -> Option<String> {
    value
        .trim()
        .is_empty()
        .then(|| format!("{key} must not be empty"))
}

fn one_of(key: &str, value: &str, allowed: &[&str]) -> Option<String> {
    (!allowed.contains(&value))
        .then(|| format!("{key} = \"{value}\" is not one of: {}", allowed.join(", ")))
}

/// Strict because the value lands in a provider's URL unescaped.
fn language_tag(key: &str, value: &str) -> Option<String> {
    let valid = !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    (!valid).then(|| format!("{key} = \"{value}\" is not a language tag like \"en\" or \"pt-BR\""))
}

/// The message never echoes the value: the likely mistake here is pasting
/// the API key itself, and this error ends up in terminals and logs.
fn env_name(key: &str, value: &str) -> Option<String> {
    let mut chars = value.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    (!valid)
        .then(|| format!("{key} must be the name of an environment variable, not the key itself"))
}

/// What to call the variable that config key `key` names, in a message: its
/// name, `value`, if that is written the way variables are, or else the key.
/// `value` can be the API key itself, pasted there by mistake, and one like
/// `gsk_...` passes for a name.
pub fn env_name_shown<'a>(key: &'a str, value: &'a str) -> &'a str {
    let conventional = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if conventional {
        value
    } else {
        key
    }
}

fn http_url(key: &str, value: &str) -> Option<String> {
    let rest = value
        .strip_prefix("http://")
        .or_else(|| value.strip_prefix("https://"));
    let valid = rest.is_some_and(|r| !r.is_empty() && !r.contains(char::is_whitespace));
    (!valid).then(|| {
        let shown = without_credentials(value);
        format!("{key} = \"{shown}\" is not an http:// or https:// URL")
    })
}

/// Matches how `serve` parses it: a literal address, no host names.
fn socket_addr(key: &str, value: &str) -> Option<String> {
    value
        .parse::<std::net::SocketAddr>()
        .is_err()
        .then(|| format!("{key} = \"{value}\" is not an ip:port address like \"127.0.0.1:4820\""))
}

/// Dotted paths of the keys in `text` that no config field reads. An unknown
/// table is reported once, not key by key.
fn unknown_keys(text: &str) -> Vec<String> {
    let Ok(user) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    // The serialized defaults are the schema, so a new field can't be left
    // out of it. A None serializes to nothing, so optional fields are filled
    // in here.
    let mut schema = Config::default();
    schema.copilot.provider = Some(String::new());
    let Ok(known) = toml::Table::try_from(schema) else {
        return Vec::new();
    };
    let mut unknown = Vec::new();
    collect_unknown(&user, &known, "", &mut unknown);
    unknown
}

fn collect_unknown(user: &toml::Table, known: &toml::Table, prefix: &str, out: &mut Vec<String>) {
    for (key, value) in user {
        let path = format!("{prefix}{key}");
        match (known.get(key), value) {
            (None, _) => out.push(path),
            (Some(toml::Value::Table(known)), toml::Value::Table(user)) => {
                collect_unknown(user, known, &format!("{path}."), out);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A fresh temp directory acting as the data root, removed on drop.
    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("auricle-config-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempRoot(dir)
        }

        fn write_config(&self, text: &str) -> PathBuf {
            let path = self.0.join(CONFIG_FILE_NAME);
            std::fs::write(&path, text).unwrap();
            path
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Matches every key.
    const ALL: &[&str] = &[""];

    fn problem(text: &str) -> String {
        Config::parse(text)
            .unwrap()
            .validate(ALL)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn a_gpu_is_used_unless_turned_off() {
        assert!(Config::parse("").unwrap().stt.whisper_local.use_gpu);
        let cfg = Config::parse("[stt.whisper-local]\nuse_gpu = false\n").unwrap();
        assert!(!cfg.stt.whisper_local.use_gpu);
    }

    #[test]
    fn dropping_mic_bleed_is_on_unless_turned_off() {
        assert!(Config::parse("").unwrap().stt.drop_mic_bleed);
        let cfg = Config::parse("[stt]\ndrop_mic_bleed = false\n").unwrap();
        assert!(!cfg.stt.drop_mic_bleed);
    }

    #[test]
    fn stt_language_defaults_to_english() {
        assert_eq!(Config::parse("").unwrap().stt.language, "en");
        let cfg = Config::parse("[stt]\nlanguage = \"de\"\n").unwrap();
        assert_eq!(cfg.stt.language, "de");
    }

    #[test]
    fn defaults_are_valid() {
        Config::default().validate(ALL).unwrap();
    }

    #[test]
    fn invalid_values_name_the_key_and_the_fix() {
        let msg = problem("[stt]\nprovider = \"deepgrm\"\n");
        assert!(msg.contains("stt.provider = \"deepgrm\""), "{msg}");
        assert!(msg.contains("deepgram"), "lists the valid ids: {msg}");

        let msg = problem("[llm]\nprovider = \"gpt\"\n");
        assert!(msg.contains("llm.provider"), "{msg}");

        let msg = problem("[copilot]\nprovider = \"gpt\"\n");
        assert!(msg.contains("copilot.provider"), "{msg}");

        let msg = problem("[copilot]\ntranscript_window_min = 0\n");
        assert!(msg.contains("copilot.transcript_window_min"), "{msg}");

        let msg = problem("[server]\nbind = \"localhost\"\n");
        assert!(msg.contains("server.bind"), "{msg}");

        let msg = problem("[audio]\nmic_device = \" \"\n");
        assert!(msg.contains("audio.mic_device"), "{msg}");

        let msg = problem("[llm.ollama]\nbase_url = \"localhost:11434\"\n");
        assert!(msg.contains("llm.ollama.base_url"), "{msg}");
    }

    #[test]
    fn language_must_be_safe_to_put_in_a_url() {
        for ok in ["en", "de", "pt-BR", "multi"] {
            let cfg = Config::parse(&format!("[stt]\nlanguage = \"{ok}\"\n")).unwrap();
            cfg.validate(ALL).unwrap();
        }
        for bad in ["", "en&model=x", "en us"] {
            let msg = problem(&format!("[stt]\nlanguage = \"{bad}\"\n"));
            assert!(msg.contains("stt.language"), "{msg}");
        }
    }

    #[test]
    fn a_pasted_api_key_is_rejected_without_being_echoed() {
        let msg = problem("[stt.deepgram]\napi_key_env = \"sk-abc123secret\"\n");
        assert!(msg.contains("stt.deepgram.api_key_env"), "{msg}");
        assert!(!msg.contains("abc123secret"), "leaked the value: {msg}");
    }

    #[test]
    fn every_problem_is_reported_at_once() {
        let msg = problem("[stt]\nprovider = \"x\"\n[llm]\nprovider = \"y\"\n");
        assert!(msg.contains("stt.provider"), "{msg}");
        assert!(msg.contains("llm.provider"), "{msg}");
    }

    #[test]
    fn unknown_keys_are_found_at_every_depth() {
        let text = r#"
typo_top = 1

[stt]
languge = "de"

[stt.deepgram]
modle = "nova-3"

[stt.deepgrm]
model = "nova-3"
api_key_env = "X"

[integrations]
obsidian = true
"#;
        let mut keys = unknown_keys(text);
        keys.sort();
        assert_eq!(
            keys,
            [
                "integrations",
                "stt.deepgram.modle",
                "stt.deepgrm",
                "stt.languge",
                "typo_top",
            ]
        );
    }

    #[test]
    fn every_real_key_is_known() {
        let text = r#"
[audio]
mic_device = "default"
loopback_device = "default"
retain_raw_audio = true

[stt]
provider = "deepgram"
language = "en"
drop_mic_bleed = false
[stt.whisper-local]
model = "base.en"
use_gpu = true
[stt.deepgram]
api_key_env = "A"
model = "nova-3"
[stt.groq-whisper]
api_key_env = "B"
model = "m"
base_url = "https://example.test/v1"
[stt.openai-compat]
api_key_env = "C"
model = "m"
base_url = "http://localhost:8080/v1"

[llm]
provider = "groq"
[llm.ollama]
base_url = "http://localhost:11434/v1"
model = "m"
[llm.groq]
api_key_env = "D"
base_url = "https://example.test/v1"
model = "m"
[llm.openai-compat]
api_key_env = "E"
base_url = "https://example.test/v1"
model = "m"
[llm.chatgpt]
auth_url = "https://auth.example.test"
base_url = "https://example.test/v1"
model = "m"
credential_name = "F"

[copilot]
transcript_window_min = 5
local_transcript_window_min = 1
max_screen_chars = 100
retain_context = true
hotkey_summon = "Ctrl+Shift+Space"
hotkey_quick = "Ctrl+Shift+A"
provider = "groq"

[server]
bind = "127.0.0.1:4820"
token_env = "AURICLE_TOKEN"
"#;
        assert_eq!(unknown_keys(text), Vec::<String>::new());
    }

    #[test]
    fn no_file_anywhere_means_defaults_without_warnings() {
        let root = TempRoot::new("no-file");
        let loaded = Config::discover(None, Some(&root.0), &[]).unwrap();
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.warnings.is_empty());
        assert_eq!(loaded.path, None);

        // No data root (its env var unset) is the same situation.
        let loaded = Config::discover(None, None, &[]).unwrap();
        assert_eq!(loaded.config, Config::default());
    }

    #[test]
    fn the_file_under_the_data_root_is_picked_up_without_a_flag() {
        let root = TempRoot::new("default-file");
        let path = root.write_config("[stt]\nlanguage = \"de\"\n");
        let loaded = Config::discover(None, Some(&root.0), &[]).unwrap();
        assert_eq!(loaded.config.stt.language, "de");
        assert!(loaded.warnings.is_empty());
        assert_eq!(loaded.path, Some(path), "the caller says what it loaded");
    }

    #[test]
    fn an_explicit_path_wins_and_must_exist() {
        let root = TempRoot::new("explicit");
        root.write_config("[stt]\nlanguage = \"de\"\n");
        let explicit = root.0.join("other.toml");

        let err = Config::discover(Some(&explicit), Some(&root.0), &[]).unwrap_err();
        assert!(err.to_string().contains("other.toml"), "{err}");

        std::fs::write(&explicit, "[stt]\nlanguage = \"fr\"\n").unwrap();
        let loaded = Config::discover(Some(&explicit), Some(&root.0), &[]).unwrap();
        assert_eq!(loaded.config.stt.language, "fr");
        assert_eq!(loaded.path, Some(explicit));
    }

    #[test]
    fn a_typoed_key_warns_and_still_loads() {
        let root = TempRoot::new("typo");
        let path = root.write_config("[audio]\nmic_devcie = \"Mic\"\nmic_device = \"Real\"\n");
        let loaded = Config::discover(None, Some(&root.0), &[]).unwrap();
        let warnings = loaded.warnings;
        assert_eq!(loaded.config.audio.mic_device, "Real");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("audio.mic_devcie"), "{warnings:?}");
        assert!(
            warnings[0].contains(&path.display().to_string()),
            "{warnings:?}"
        );
    }

    #[test]
    fn a_value_the_command_needs_fails_naming_the_file_and_key() {
        let root = TempRoot::new("invalid");
        let path = root.write_config("[server]\nbind = \"localhost\"\n");
        let msg = Config::discover(Some(&path), None, &["server.bind"])
            .unwrap_err()
            .to_string();
        assert!(msg.contains(&path.display().to_string()), "{msg}");
        assert!(msg.contains("server.bind"), "{msg}");
    }

    #[test]
    fn a_value_the_command_never_uses_only_warns() {
        let root = TempRoot::new("unused");
        let path = root.write_config("[llm]\nprovider = \"gpt\"\n");
        let loaded = Config::discover(Some(&path), None, &["server.bind"]).unwrap();
        assert_eq!(loaded.config.llm.provider, "gpt", "left for its own error");
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
        assert!(loaded.warnings[0].contains("llm.provider"));
        assert!(loaded.warnings[0].contains(&path.display().to_string()));
    }

    #[test]
    fn a_required_prefix_covers_its_section_and_nothing_else() {
        let cfg = Config::parse("[audio]\nmic_device = \" \"\n[llm]\nprovider = \"x\"\n").unwrap();
        assert!(cfg.validate(&["audio."]).is_err());
        cfg.validate(&["server.bind", "stt."]).unwrap();
    }

    #[test]
    fn every_problem_starts_with_its_key() {
        let text = r#"
[audio]
mic_device = ""
loopback_device = ""
[stt]
provider = "x"
language = ""
[stt.whisper-local]
model = ""
[stt.deepgram]
api_key_env = "1"
model = ""
[stt.groq-whisper]
api_key_env = "1"
model = ""
base_url = "x"
[stt.openai-compat]
api_key_env = "1"
model = ""
base_url = "x"
[llm]
provider = "x"
[llm.ollama]
base_url = "x"
model = ""
[llm.groq]
api_key_env = "1"
base_url = "x"
model = ""
[llm.openai-compat]
api_key_env = "1"
base_url = "x"
model = ""
[copilot]
transcript_window_min = 0
provider = "x"
[server]
bind = "x"
token_env = "1"
"#;
        let problems = Config::parse(text).unwrap().problems();
        assert_eq!(problems.len(), 26, "{problems:#?}");
        let sections = ["audio.", "stt.", "llm.", "copilot.", "server."];
        for problem in &problems {
            assert!(is_required(problem, &sections), "{problem}");
        }
    }

    #[test]
    fn a_zero_transcript_window_still_starts() {
        let root = TempRoot::new("window");
        let path = root.write_config("[copilot]\ntranscript_window_min = 0\n");
        let loaded = Config::discover(Some(&path), None, &["server.bind"]).unwrap();
        assert_eq!(loaded.config.copilot.transcript_window_min, 0);
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
    }

    #[test]
    fn broken_toml_in_an_explicit_file_fails_naming_it() {
        let root = TempRoot::new("broken");
        let path = root.write_config("[audio\n");
        let msg = Config::discover(Some(&path), None, &[])
            .unwrap_err()
            .to_string();
        assert!(msg.contains(&path.display().to_string()), "{msg}");
    }

    /// Older builds never read this file, so nothing in it may stop what
    /// used to start, not even a value the command needs.
    #[test]
    fn a_file_nobody_asked_for_can_never_stop_a_command() {
        for (name, text) in [
            ("found-toml", "[audio\n"),
            ("found-type", "[audio]\nretain_raw_audio = \"yes\"\n"),
            ("found-bind", "[server]\nbind = \"localhost\"\n"),
        ] {
            let root = TempRoot::new(name);
            let path = root.write_config(text);
            let loaded = Config::discover(None, Some(&root.0), &["server.bind"]).unwrap();
            assert_eq!(loaded.config, Config::default(), "{name}");
            assert_eq!(loaded.path, None, "{name}: not reported as loaded");
            assert_eq!(loaded.warnings.len(), 1, "{name}: {:?}", loaded.warnings);
            assert!(loaded.warnings[0].contains(&path.display().to_string()));
            assert!(loaded.warnings[0].contains("ignoring this file"));
        }
    }

    #[test]
    fn loopback_urls_are_told_from_everything_else() {
        for url in [
            "http://localhost:11434/v1",
            "http://LOCALHOST/v1",
            "http://127.0.0.1:8080/v1",
            "http://[::1]:8080/v1",
            "http://[::1]/v1",
        ] {
            assert!(is_loopback_url(url), "{url}");
        }
        for url in [
            "https://api.groq.com/openai/v1",
            "http://192.168.1.20:8080/v1",
            "http://127.0.0.1.evil.test/v1",
            "http://localhost.evil.test/v1",
            "http://localhost:1@api.groq.com/openai/v1",
            "",
        ] {
            assert!(!is_loopback_url(url), "{url}");
        }
        assert!(is_loopback_url("http://user:pw@localhost:11434/v1"));
    }

    #[test]
    fn a_host_is_read_as_the_http_client_reads_it() {
        for (url, host) in [
            ("https://api.groq.com/openai/v1", "api.groq.com"),
            ("http://[::1]:11434/v1", "::1"),
            ("https://user:pw@llm.example/v1", "llm.example"),
            ("https:///llm.example/v1", "llm.example"),
            ("https:/llm.example/v1", "llm.example"),
            ("https:llm.example/v1", "llm.example"),
            (r"https://llm.example\@localhost/v1", "llm.example"),
        ] {
            assert_eq!(url_host(url).as_deref(), Some(host), "{url}");
        }
        for url in ["https:///llm.example/v1", r"https://llm.example\@localhost"] {
            assert!(!is_loopback_url(url), "{url}");
        }
        for url in ["", "localhost:11434/v1", "http://", "http://host:port/v1"] {
            assert_eq!(url_host(url), None, "{url}");
            assert!(!is_loopback_url(url), "{url}");
        }
    }

    #[test]
    fn a_password_in_a_url_is_left_out_of_messages() {
        for (url, shown) in [
            ("https://user:pw@llm.example/v1", "https://llm.example/v1"),
            ("https://user:p@w@llm.example", "https://llm.example"),
            ("https:///user:pw@llm.example/v1", "https:///llm.example/v1"),
            ("https:user:pw@llm.example/v1", "https:llm.example/v1"),
            ("htps://user:pw@llm.example/v1", "htps://llm.example/v1"),
            ("user:pw@llm.example:8080/v1", "llm.example:8080/v1"),
            // One that ends the host early. The last four still parse, with
            // `user` or `ss` as the host.
            (
                "https://user:pa/ss@llm.example/v1",
                "https://llm.example/v1",
            ),
            (
                "https://user:pa?ss@llm.example/v1",
                "https://llm.example/v1",
            ),
            (
                "https://user:pa#ss@llm.example/v1",
                "https://llm.example/v1",
            ),
            (r"https://user:pa\ss@llm.example", "https://llm.example"),
            ("user:pa/ss@llm.example/v1", "llm.example/v1"),
            ("https://user:#ss@llm.example/v1", "https://llm.example/v1"),
            ("https://user:/ss@llm.example/v1", "https://llm.example/v1"),
            (
                "https://user:12/ss@llm.example/v1",
                "https://llm.example/v1",
            ),
            (
                "https://user:p@ss/w@llm.example/v1",
                "https://llm.example/v1",
            ),
            // Nothing to hide: as it was written.
            ("http://127.0.0.1:11434/v1", "http://127.0.0.1:11434/v1"),
            ("https://llm.example/@v1", "https://llm.example/@v1"),
            (
                r"https://llm.example\@localhost/v1",
                r"https://llm.example\@localhost/v1",
            ),
            ("", ""),
        ] {
            assert_eq!(without_credentials(url), shown);
        }
        let msg = problem("[llm.groq]\nbase_url = \"htps://user:s3cret@llm.example/v1\"\n");
        assert!(msg.contains("htps://llm.example/v1"), "{msg}");
        assert!(!msg.contains("s3cret"), "{msg}");
    }

    #[test]
    fn a_key_pasted_where_its_name_goes_is_not_shown() {
        let key = "llm.groq.api_key_env";
        assert_eq!(env_name_shown(key, "GROQ_API_KEY"), "GROQ_API_KEY");
        assert_eq!(env_name_shown(key, "MY_KEY_2"), "MY_KEY_2");
        for pasted in ["gsk_Ab3dEfGh1j", "sk-abc123", "a1b2c3d4e5", ""] {
            assert_eq!(env_name_shown(key, pasted), key);
        }
    }

    #[test]
    fn plain_http_to_another_machine_warns_and_still_runs() {
        let root = TempRoot::new("plain-http");
        let path = root.write_config(
            "[stt.openai-compat]\nbase_url = \"http://192.168.1.20:8080/v1\"\n\
             [llm.ollama]\nbase_url = \"http://localhost:11434/v1\"\n\
             [llm.openai-compat]\nbase_url = \"https://llm.example/v1\"\n",
        );
        // Even for a command that needs that very provider.
        let loaded = Config::discover(Some(&path), None, &["stt.openai-compat."]).unwrap();
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
        let warning = &loaded.warnings[0];
        assert!(warning.contains("stt.openai-compat.base_url"), "{warning}");
        assert!(warning.contains("unencrypted"), "{warning}");
        loaded.config.validate(ALL).unwrap();
    }

    #[test]
    fn a_utf8_bom_does_not_break_loading() {
        // Windows PowerShell's `Out-File -Encoding utf8` writes one.
        let root = TempRoot::new("bom");
        root.write_config("\u{feff}[stt]\nlanguage = \"de\"\n");
        let loaded = Config::discover(None, Some(&root.0), &[]).unwrap();
        assert_eq!(loaded.config.stt.language, "de");
    }

    #[test]
    fn defaults_when_empty() {
        let cfg = Config::parse("").unwrap();
        assert_eq!(cfg.audio.mic_device, "default");
        assert_eq!(cfg.audio.loopback_device, "default");
        assert!(!cfg.audio.retain_raw_audio);
    }

    #[test]
    fn partial_audio_section_fills_defaults() {
        let cfg = Config::parse("[audio]\nmic_device = \"Microphone (USB)\"\n").unwrap();
        assert_eq!(cfg.audio.mic_device, "Microphone (USB)");
        assert_eq!(cfg.audio.loopback_device, "default");
        assert!(!cfg.audio.retain_raw_audio);
    }

    #[test]
    fn full_audio_section() {
        let text = r#"
[audio]
mic_device = "Mic A"
loopback_device = "Speakers B"
retain_raw_audio = true
"#;
        let cfg = Config::parse(text).unwrap();
        assert_eq!(cfg.audio.mic_device, "Mic A");
        assert_eq!(cfg.audio.loopback_device, "Speakers B");
        assert!(cfg.audio.retain_raw_audio);
    }

    #[test]
    fn unknown_sections_are_ignored() {
        // Sections from future versions must not break parsing.
        let text = r#"
[audio]
mic_device = "Mic A"

[integrations]
obsidian = true
"#;
        let cfg = Config::parse(text).unwrap();
        assert_eq!(cfg.audio.mic_device, "Mic A");
    }

    #[test]
    fn llm_defaults_and_overrides() {
        let cfg = Config::parse("").unwrap();
        assert_eq!(cfg.llm.provider, "ollama");
        assert_eq!(cfg.llm.ollama.base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(cfg.llm.groq.api_key_env, "GROQ_API_KEY");
        assert_eq!(cfg.llm.groq.model, "qwen/qwen3.8-27b");

        let cfg = Config::parse("[llm]\nprovider = \"groq\"\n[llm.ollama]\nmodel = \"qwen3:8b\"\n")
            .unwrap();
        assert_eq!(cfg.llm.provider, "groq");
        assert_eq!(cfg.llm.ollama.model, "qwen3:8b");
        assert_eq!(cfg.llm.openai_compat.model, "gpt-4o-mini");
    }

    #[test]
    fn stt_defaults() {
        let cfg = Config::parse("").unwrap();
        assert_eq!(cfg.stt.provider, "whisper-local");
        assert_eq!(cfg.stt.whisper_local.model, "base.en");
        assert_eq!(cfg.stt.deepgram.api_key_env, "DEEPGRAM_API_KEY");
        assert_eq!(cfg.stt.deepgram.model, "nova-3");
        assert_eq!(cfg.stt.groq_whisper.api_key_env, "GROQ_API_KEY");
        assert_eq!(
            cfg.stt.groq_whisper.base_url,
            "https://api.groq.com/openai/v1"
        );
        assert_eq!(cfg.stt.openai_compat.api_key_env, "OPENAI_API_KEY");
    }

    #[test]
    fn stt_section_parses_dashed_provider_tables() {
        let text = r#"
[stt]
provider = "deepgram"

[stt.deepgram]
api_key_env = "MY_DG_KEY"

[stt.groq-whisper]
model = "whisper-large-v3"

[stt.openai-compat]
base_url = "http://localhost:8080/v1"
"#;
        let cfg = Config::parse(text).unwrap();
        assert_eq!(cfg.stt.provider, "deepgram");
        assert_eq!(cfg.stt.deepgram.api_key_env, "MY_DG_KEY");
        assert_eq!(cfg.stt.groq_whisper.model, "whisper-large-v3");
        assert_eq!(cfg.stt.openai_compat.base_url, "http://localhost:8080/v1");
    }

    #[test]
    fn copilot_defaults_and_overrides() {
        let cfg = Config::parse("").unwrap();
        assert_eq!(cfg.copilot.transcript_window_min, 10);
        assert_eq!(cfg.copilot.local_transcript_window_min, 2);
        let cfg = Config::parse("[copilot]\nlocal_transcript_window_min = 5\n").unwrap();
        assert_eq!(cfg.copilot.local_transcript_window_min, 5);
        let cfg = Config::parse("").unwrap();
        assert_eq!(cfg.copilot.max_screen_chars, 6_000);
        assert!(!cfg.copilot.retain_context, "privacy default: off");
        assert_eq!(cfg.copilot.hotkey_summon, "Ctrl+Shift+Space");
        assert_eq!(cfg.copilot.hotkey_quick, "Ctrl+Shift+A");
        assert_eq!(cfg.copilot.provider, None, "falls back to [llm].provider");

        let cfg = Config::parse(
            "[copilot]\ntranscript_window_min = 5\nretain_context = true\nprovider = \"groq\"\n",
        )
        .unwrap();
        assert_eq!(cfg.copilot.transcript_window_min, 5);
        assert!(cfg.copilot.retain_context);
        assert_eq!(cfg.copilot.provider.as_deref(), Some("groq"));
        assert_eq!(cfg.copilot.max_screen_chars, 6_000);
    }

    #[test]
    fn invalid_toml_is_a_clean_error() {
        let err = Config::parse("[audio\nmic_device=").unwrap_err();
        assert!(matches!(err, Error::Config(_)));
    }

    #[test]
    fn wrong_type_is_a_clean_error() {
        let err = Config::parse("[audio]\nretain_raw_audio = \"yes\"").unwrap_err();
        assert!(matches!(err, Error::Config(_)));
    }
}
