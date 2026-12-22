//! POST /api/v1/ask — the assistant service (COPILOT_ARCHITECTURE §2.2).
//!
//! Builds a prompt from question + on-demand screen OCR + the rolling
//! transcript window, streams the LLM answer as SSE on the response, and
//! mirrors every fragment as `answer_delta` / `answer_done` / `ask_error`
//! events on /ws/live. Ask history is in-memory only; a row reaches the
//! database only when `copilot.retain_context = true` (default off).

use std::collections::HashMap;
use std::sync::Mutex;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::api::{internal, off_runtime, overlay_llm_settings, AppState};
use crate::assemble::{
    assemble_user_prompt, AskPromptParts, QaPair, TranscriptWindow, CONTEXT_IS_DATA,
};
use crate::engine::{unix_ms, unix_secs};
use crate::events::WsEvent;

/// Follow-up memory per history key (the session the ask resolved to, or one
/// global bucket when there is none). In-memory only, bounded,
/// process-lifetime.
#[derive(Default)]
pub struct AskHistory {
    inner: Mutex<HashMap<String, Vec<QaPair>>>,
}

/// Prior Q/A pairs kept per key; the assembler further narrows to the
/// newest few that fit the prompt budget.
const HISTORY_KEEP: usize = 8;
const GLOBAL_HISTORY_KEY: &str = "";

impl AskHistory {
    fn get(&self, key: &str) -> Vec<QaPair> {
        self.inner
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .unwrap_or_default()
    }

    fn push(&self, key: &str, pair: QaPair) {
        let mut inner = self.inner.lock().unwrap();
        let entries = inner.entry(key.to_string()).or_default();
        entries.push(pair);
        if entries.len() > HISTORY_KEEP {
            let excess = entries.len() - HISTORY_KEEP;
            entries.drain(..excess);
        }
    }

    pub(crate) fn clear(&self, key: &str) {
        self.inner.lock().unwrap().remove(key);
    }
}

#[derive(serde::Deserialize)]
pub struct AskBody {
    question: String,
    #[serde(default)]
    include_screen: bool,
    #[serde(default)]
    include_transcript: bool,
    provider: Option<String>,
    session_id: Option<String>,
    #[serde(default)]
    follow_up: bool,
    /// PHASE-9: the overlay passes its own HWND so the capture never OCRs
    /// the copilot's previous answer. Plumbed through to auricle-vision;
    /// nothing sets it until the overlay exists.
    exclude_hwnd: Option<isize>,
}

/// Minutes of transcript an ask reads. A model on this machine spends most
/// of its wait reading the prompt, so it gets the shorter local window.
fn transcript_window(copilot: &auricle_core::CopilotConfig, local: bool) -> u64 {
    if local {
        copilot
            .local_transcript_window_min
            .min(copilot.transcript_window_min)
    } else {
        copilot.transcript_window_min
    }
}

pub async fn ask(State(state): State<AppState>, Json(body): Json<AskBody>) -> Response {
    let question = body.question.trim().to_string();
    if question.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "question must not be empty"})),
        )
            .into_response();
    }

    let mut cfg = state.engine.config().clone();
    let store = state.engine.store();
    let read = {
        let store = store.clone();
        off_runtime(move || {
            overlay_llm_settings(&mut cfg, &store);
            Ok(cfg)
        })
        .await
    };
    let cfg = match read {
        Ok(cfg) => cfg,
        Err(e) => return internal(e.to_string()),
    };
    // Provider precedence: request > [copilot].provider > settings/[llm].
    let provider_id = body
        .provider
        .clone()
        .or_else(|| cfg.copilot.provider.clone())
        .unwrap_or_else(|| cfg.llm.provider.clone());

    // No capability, no stream: a provider that cannot work right now
    // (missing key) is 409; a name that can never work is 400.
    if let Some(status) = auricle_llm::llm_provider_statuses(&cfg)
        .iter()
        .find(|s| s.id == provider_id)
    {
        if !status.ready {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": format!("llm provider \"{provider_id}\" is not ready: {}", status.detail)
                })),
            )
                .into_response();
        }
    }
    let provider = match auricle_llm::create_llm_provider(&provider_id, &cfg) {
        Ok(p) => p,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": e.to_string()})),
            )
                .into_response()
        }
    };

    let ask_id = format!("a{:x}", unix_ms());

    // Screen context: one frame, on demand, only because this request
    // asked for it. Failures are surfaced, not papered over — the /peek
    // status mapping applies (409 transient desktop state, 500 machine).
    let screen = if body.include_screen {
        let reader = state.screen_reader.clone();
        let exclude = body.exclude_hwnd;
        let result =
            tokio::task::spawn_blocking(move || reader.capture_active_window(exclude)).await;
        match result {
            Ok(Ok(ctx)) => Some(ctx),
            Ok(Err(e)) => {
                use auricle_vision::VisionError;
                let status = match e {
                    VisionError::NoWindow | VisionError::Minimized | VisionError::WindowGone => {
                        StatusCode::CONFLICT
                    }
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                };
                let message = format!("screen capture failed: {e}");
                state.engine.publish_important(WsEvent::AskError {
                    ask_id,
                    message: message.clone(),
                });
                return (status, Json(json!({"error": message}))).into_response();
            }
            Err(join_err) => return internal(format!("screen capture task failed: {join_err}")),
        }
    } else {
        None
    };

    // Session metadata: explicit session id (404 when unknown), otherwise
    // whatever session is live right now, otherwise none.
    let find = |id: String| {
        let store = store.clone();
        off_runtime(move || store.get_session(&id))
    };
    let resolved_session = match &body.session_id {
        Some(id) => match find(id.clone()).await {
            Ok(Some(s)) => Some(s),
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": format!("no session \"{id}\"")})),
                )
                    .into_response()
            }
            Err(e) => return internal(e.to_string()),
        },
        None => match state.engine.active_session() {
            Some(id) => find(id).await.ok().flatten(),
            None => None,
        },
    };

    // Keyed on the resolved session, not the request: the overlay never sends
    // session_id, and one meeting's Q&A must not reach the next one's prompt.
    let history_key = resolved_session
        .as_ref()
        .map_or(GLOBAL_HISTORY_KEY, |s| s.id.as_str())
        .to_string();
    let history = if body.follow_up {
        state.ask_history.get(&history_key)
    } else {
        // A new conversation, so the old one must not come back with the
        // next follow-up: this is what the overlay's New chat relies on.
        state.ask_history.clear(&history_key);
        Vec::new()
    };

    let templates_dir = state.engine.data_root().join("templates");
    let system = match auricle_llm::load_template(&templates_dir, "copilot") {
        // Added here, so a template of the user's own gets it too.
        Ok(t) => format!("{t}\n\n{CONTEXT_IS_DATA}"),
        Err(e) => return internal(format!("loading copilot template: {e}")),
    };

    // The window is a span of time, so just after one call it still holds that
    // call's last minutes. An ask about a meeting reads that meeting alone.
    let local = crate::egress::llm_egress(&provider_id, &cfg).0 == "local";
    let window_min = transcript_window(&cfg.copilot, local);
    let transcript_segments = body.include_transcript.then(|| {
        let mut segments = state.ring.snapshot_within(window_min);
        if let Some(session) = &resolved_session {
            segments.retain(|seg| seg.session == session.id);
        }
        segments
    });
    let user_prompt = assemble_user_prompt(
        &AskPromptParts {
            question: &question,
            history: &history,
            screen: screen.as_ref(),
            transcript: transcript_segments
                .as_ref()
                .map(|segments| TranscriptWindow {
                    segments,
                    window_min,
                }),
            session_title: resolved_session.as_ref().map(|s| s.title.as_str()),
        },
        cfg.copilot.max_screen_chars,
    );

    // Egress ledger: record the prompt leaving for the LLM (or staying
    // local), before anything streams, so a refusal is a plain error.
    // Metadata only — the question, screen text, and transcript are never
    // recorded here, just how much left and where it went.
    let mut parts: Vec<&str> = Vec::new();
    if body.include_screen {
        parts.push("screen");
    }
    if transcript_segments.is_some() {
        parts.push("transcript");
    }
    let detail = if parts.is_empty() {
        "ask".to_string()
    } else {
        format!("ask + {}", parts.join(" + "))
    };
    // With no meeting named or live, the lines sent can still all be one
    // meeting's, one that stopped a few minutes ago: the row goes under it,
    // and so does a retained ask, so that deleting the meeting deletes it.
    let row_session = resolved_session.as_ref().map(|s| s.id.clone()).or_else(|| {
        let segments = transcript_segments.as_ref()?;
        let first = &segments.first()?.session;
        segments
            .iter()
            .all(|seg| &seg.session == first)
            .then(|| first.clone())
    });
    let recorded = {
        let (session, provider_id) = (row_session.clone(), provider_id.clone());
        let dest = crate::egress::llm_egress(&provider_id, &cfg);
        let size = user_prompt.chars().count() as i64;
        off_runtime(move || {
            crate::egress::record(
                &store,
                session.as_deref(),
                "prompt",
                dest,
                &provider_id,
                Some(size),
                Some(&detail),
            )
        })
        .await
    };
    if let Err(e) = recorded {
        return internal(e.to_string());
    }

    // The SSE response streams from `event_rx`; the orchestrator below is
    // the single consumer of the provider's delta channel and fans out to
    // both surfaces, so a dropped SSE client never breaks the WS mirror.
    let (delta_tx, mut delta_rx) = tokio::sync::mpsc::channel::<String>(64);
    let (event_tx, event_rx) = tokio::sync::mpsc::channel::<Event>(64);

    let started = json!({
        "type": "ask_started",
        "ask_id": ask_id,
        "provider": provider_id.as_str(),
        "model": provider.model(),
        "screen": screen.as_ref().map(|s| json!({
            "window_title": s.window_title,
            "app_name": s.app_name,
            "ocr_ms": s.ocr_ms,
        })),
        "transcript_segments": transcript_segments.as_ref().map(|s| s.len()),
        "transcript_window_min": transcript_segments.as_ref().map(|_| window_min),
    });
    let _ = event_tx.try_send(Event::default().data(started.to_string()));

    let llm_task = {
        let provider = provider.clone();
        let system = system.clone();
        let user_prompt = user_prompt.clone();
        tokio::spawn(async move { provider.chat_stream(&system, &user_prompt, delta_tx).await })
    };

    let engine = state.engine.clone();
    let answers = state.answers.clone();
    let ask_history = state.ask_history.clone();
    let retain = cfg.copilot.retain_context;
    let screen_json = screen.as_ref().and_then(|s| serde_json::to_string(s).ok());
    tokio::spawn(async move {
        let mut answer = String::new();
        while let Some(delta) = delta_rx.recv().await {
            answer.push_str(&delta);
            // No receivers is not an error: nobody may be on the socket.
            let _ = answers.send(WsEvent::AnswerDelta {
                ask_id: ask_id.clone(),
                text: delta.clone(),
            });
            let frame = json!({"type": "answer_delta", "ask_id": ask_id, "text": delta});
            let _ = event_tx
                .send(Event::default().data(frame.to_string()))
                .await;
        }
        match llm_task.await {
            Ok(Ok(usage)) => {
                engine.publish_important(WsEvent::AnswerDone {
                    ask_id: ask_id.clone(),
                    usage: usage.clone(),
                });
                let frame = json!({"type": "answer_done", "ask_id": ask_id, "usage": usage});
                // A client that hung up abandoned the ask. It still finishes
                // for anyone on /ws/live, but it was never answered as far as
                // the user goes: no follow-up may cite it, and no row keeps it.
                let abandoned = event_tx
                    .send(Event::default().data(frame.to_string()))
                    .await
                    .is_err();
                if abandoned {
                    return;
                }
                ask_history.push(
                    &history_key,
                    QaPair {
                        question: question.clone(),
                        answer: answer.clone(),
                    },
                );
                if retain {
                    // The ONLY path that persists anything question- or
                    // screen-derived, and it is config-gated off by default.
                    let store = engine.store();
                    let saved = off_runtime(move || {
                        store.insert_ask(
                            row_session.as_deref(),
                            &question,
                            screen_json.as_deref(),
                            &answer,
                            &provider_id,
                            unix_secs(),
                        )
                    })
                    .await;
                    if let Err(e) = saved {
                        eprintln!("persisting ask: {e}");
                    }
                }
            }
            Ok(Err(e)) => {
                let message = e.to_string();
                engine.publish_important(WsEvent::AskError {
                    ask_id: ask_id.clone(),
                    message: message.clone(),
                });
                let frame = json!({"type": "ask_error", "ask_id": ask_id, "message": message});
                let _ = event_tx
                    .send(Event::default().data(frame.to_string()))
                    .await;
            }
            Err(join_err) => {
                let message = format!("ask stream task failed: {join_err}");
                engine.publish_important(WsEvent::AskError {
                    ask_id: ask_id.clone(),
                    message: message.clone(),
                });
                let frame = json!({"type": "ask_error", "ask_id": ask_id, "message": message});
                let _ = event_tx
                    .send(Event::default().data(frame.to_string()))
                    .await;
            }
        }
    });

    let stream = futures_util::stream::unfold(event_rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|ev| (Ok::<_, std::convert::Infallible>(ev), rx))
    });
    // Keep-alive comments bridge long silent stretches (a local reasoning
    // model can think for tens of seconds before its first answer token).
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_on_this_machine_reads_the_shorter_window() {
        let copilot = auricle_core::CopilotConfig::default();
        assert_eq!(transcript_window(&copilot, true), 2);
        assert_eq!(transcript_window(&copilot, false), 10);

        // The local window shortens the main one; it never lengthens it.
        let copilot = auricle_core::CopilotConfig {
            transcript_window_min: 1,
            ..Default::default()
        };
        assert_eq!(transcript_window(&copilot, true), 1);
    }
}
