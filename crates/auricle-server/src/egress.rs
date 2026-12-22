//! Egress ledger: classify where a provider sends data, and record it.
//!
//! The ledger records only metadata — provider, host, rough size — never
//! the audio, prompt, or answer. A provider counts as `"local"` when its
//! endpoint is loopback (on-device Whisper, or an Ollama / OpenAI-compatible
//! server on localhost); anything reachable off the machine is `"cloud"`, and
//! so is an endpoint whose host can't be read, and an Ollama cloud model,
//! which the local server only passes on.

use auricle_core::{is_loopback_url, url_host, Config};

use crate::store::{EgressEntry, Store};

fn classify(base_url: &str) -> (&'static str, Option<String>) {
    let destination = if is_loopback_url(base_url) {
        "local"
    } else {
        "cloud"
    };
    (destination, url_host(base_url))
}

/// Whether Ollama runs `model` on its cloud: the name's tag is `cloud` or ends
/// in `-cloud`, read as Ollama reads it. A cloud model the user copied under
/// another name can't be told from its name.
fn is_ollama_cloud_model(model: &str) -> bool {
    model.rsplit_once(':').is_some_and(|(_, tag)| {
        let tag = tag.trim().to_ascii_lowercase();
        tag == "cloud" || (tag.ends_with("-cloud") && !tag.contains('/'))
    })
}

/// [`classify`] for a server that may be the local Ollama, which sends what a
/// cloud model is asked to ollama.com.
fn classify_model(base_url: &str, model: &str) -> (&'static str, Option<String>) {
    match classify(base_url) {
        ("local", _) if is_ollama_cloud_model(model) => ("cloud", Some("ollama.com".to_string())),
        dest => dest,
    }
}

/// Destination + host for an STT provider given the active config.
pub(crate) fn stt_egress(id: &str, cfg: &Config) -> (&'static str, Option<String>) {
    match id {
        "deepgram" => ("cloud", Some("api.deepgram.com".to_string())),
        "groq-whisper" => classify(&cfg.stt.groq_whisper.base_url),
        "openai-compat" => classify(&cfg.stt.openai_compat.base_url),
        _ => ("local", None), // whisper-local and any local/unknown provider
    }
}

/// Destination + host for an LLM provider given the active config.
pub(crate) fn llm_egress(id: &str, cfg: &Config) -> (&'static str, Option<String>) {
    let llm = &cfg.llm;
    match id {
        "ollama" => classify_model(&llm.ollama.base_url, &llm.ollama.model),
        "groq" => classify(&llm.groq.base_url),
        // The user may point this one at Ollama too.
        "openai-compat" => classify_model(&llm.openai_compat.base_url, &llm.openai_compat.model),
        "chatgpt" => classify(&llm.chatgpt.base_url),
        _ => ("local", None),
    }
}

/// Ledger write that surfaces its error.
///
/// Every caller records just before the data leaves, so a send that then fails
/// leaves a row for something that never went. The ledger can over-report, and
/// that is the safe direction for it: a row too many misleads nobody about what
/// might have left. A row too few would, so an unwritable ledger stops the
/// send; [`record`] does that for a cloud destination only, and the MCP tools,
/// which disclose even a local read, use this directly.
pub(crate) fn record_checked(
    store: &Store,
    session_id: Option<&str>,
    kind: &str,
    dest: (&str, Option<String>),
    provider: &str,
    items: Option<i64>,
    detail: Option<&str>,
) -> auricle_core::Result<()> {
    let (destination, host) = dest;
    store.record_egress(&EgressEntry {
        ts: crate::engine::unix_secs(),
        session_id,
        destination,
        provider,
        host: host.as_deref(),
        kind,
        items,
        detail,
    })
}

/// Ledger write for data about to leave. A row that can't be written stops a
/// send to the cloud, as nothing goes there without one; for data that stays
/// on this machine the failure is only logged, and the request goes ahead.
pub(crate) fn record(
    store: &Store,
    session_id: Option<&str>,
    kind: &str,
    dest: (&str, Option<String>),
    provider: &str,
    items: Option<i64>,
    detail: Option<&str>,
) -> auricle_core::Result<()> {
    let cloud = dest.0 == "cloud";
    match record_checked(store, session_id, kind, dest, provider, items, detail) {
        // A database failure, reported as one: nothing about it is the
        // user's configuration.
        Err(e) if cloud => Err(auricle_core::Error::Io(std::io::Error::other(format!(
            "the egress ledger couldn't be written, so nothing was sent: {e}"
        )))),
        Err(e) => {
            eprintln!("recording egress: {e}");
            Ok(())
        }
        Ok(()) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cloud(host: &str) -> (&'static str, Option<String>) {
        ("cloud", Some(host.to_string()))
    }

    fn local(host: &str) -> (&'static str, Option<String>) {
        ("local", Some(host.to_string()))
    }

    #[test]
    fn an_endpoint_is_its_host_without_scheme_port_and_path() {
        assert_eq!(
            classify("https://api.groq.com/openai/v1"),
            cloud("api.groq.com")
        );
        assert_eq!(classify("http://localhost:11434/v1"), local("localhost"));
        // Bracketed IPv6 loopback, with and without a port.
        assert_eq!(classify("http://[::1]:11434/v1"), local("::1"));
        assert_eq!(classify("http://[::1]/v1"), local("::1"));
    }

    #[test]
    fn credentials_in_a_url_are_not_its_host() {
        assert_eq!(
            classify("https://user:pw@llm-proxy.example/v1"),
            cloud("llm-proxy.example")
        );
        // Looks local, goes to Groq.
        assert_eq!(
            classify("http://localhost:1@api.groq.com/openai/v1"),
            cloud("api.groq.com")
        );
    }

    #[test]
    fn a_url_that_only_looks_local_or_empty_is_where_it_really_goes() {
        for url in [
            "https:///llm.example/v1",
            "https:/llm.example/v1",
            "http:llm.example/v1",
            r"https://llm.example\@localhost/v1",
        ] {
            assert_eq!(classify(url), cloud("llm.example"), "{url}");
        }
        // Nothing says this stays here.
        assert_eq!(classify(""), ("cloud", None));
    }

    #[test]
    fn an_ollama_cloud_model_leaves_the_machine() {
        let mut cfg = Config::default();
        for model in [
            "kimi-k2.6:cloud",
            "gpt-oss:120b-cloud",
            "someone/model:Cloud ",
        ] {
            cfg.llm.ollama.model = model.to_string();
            assert_eq!(llm_egress("ollama", &cfg), cloud("ollama.com"), "{model}");
        }
        for model in ["llama3.1", "cloud", "my-cloud", "qwen3:8b", "cloud:8b"] {
            cfg.llm.ollama.model = model.to_string();
            assert_eq!(llm_egress("ollama", &cfg).0, "local", "{model}");
        }

        // The other client can be pointed at the same Ollama.
        cfg.llm.openai_compat.model = "kimi-k2.6:cloud".to_string();
        cfg.llm.openai_compat.base_url = "http://localhost:11434/v1".to_string();
        assert_eq!(llm_egress("openai-compat", &cfg), cloud("ollama.com"));
        // Elsewhere, the ledger names the server the request goes to.
        cfg.llm.openai_compat.base_url = "https://llm.example/v1".to_string();
        assert_eq!(llm_egress("openai-compat", &cfg), cloud("llm.example"));
    }

    #[test]
    fn local_endpoints_classify_as_local() {
        let cfg = Config::default();
        // Ollama defaults to loopback.
        assert_eq!(llm_egress("ollama", &cfg).0, "local");
        // Groq/OpenAI default to real hosts.
        assert_eq!(llm_egress("groq", &cfg).0, "cloud");
        assert_eq!(
            llm_egress("chatgpt", &cfg),
            ("cloud", Some("api.openai.com".to_string()))
        );
        assert_eq!(stt_egress("deepgram", &cfg).0, "cloud");
        // whisper-local never touches the network.
        assert_eq!(stt_egress("whisper-local", &cfg), ("local", None));
    }
}
