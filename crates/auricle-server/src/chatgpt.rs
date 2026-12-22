//! Signing in to ChatGPT from the dashboard (the protocol is in
//! `auricle_llm::chatgpt`). `POST /api/v1/llm/chatgpt/sign-in` starts a
//! one-off listener on 127.0.0.1, opens the sign-in page in the default
//! browser, and returns at once; the browser comes back to the listener,
//! which finishes the sign-in, shows the outcome in that tab, and closes.
//! `GET /api/v1/llm/chatgpt` says where things stand.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

use crate::api::{internal, off_runtime, AppState};

/// How long a sign-in waits for the browser to come back.
const SIGN_IN_WAIT: Duration = Duration::from_secs(600);

/// The sign-in in progress, if any, and how the last one ended badly.
#[derive(Default)]
pub(crate) struct SignInStatus {
    inner: Mutex<Attempts>,
}

#[derive(Default)]
struct Attempts {
    /// Counts attempts, so a finished one can't clear a newer one's state.
    last_id: u64,
    running: Option<Running>,
    error: Option<String>,
}

struct Running {
    id: u64,
    url: String,
    task: tokio::task::AbortHandle,
}

impl SignInStatus {
    fn lock(&self) -> std::sync::MutexGuard<'_, Attempts> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// End whatever attempt is running. Its listener closes with it.
    fn cancel(&self) {
        if let Some(running) = self.lock().running.take() {
            running.task.abort();
        }
    }

    fn finish(&self, id: u64, error: Option<String>) {
        let mut attempts = self.lock();
        if attempts.running.as_ref().is_some_and(|r| r.id == id) {
            attempts.running = None;
            attempts.error = error;
        }
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct SignInBody {
    /// False for a client that opens the page itself.
    #[serde(default = "default_true")]
    open_browser: bool,
}

fn default_true() -> bool {
    true
}

/// POST /api/v1/llm/chatgpt/sign-in — start a sign-in. 202 with the page's
/// URL; a sign-in already in progress is replaced.
pub(crate) async fn sign_in(
    State(state): State<AppState>,
    body: Option<Json<SignInBody>>,
) -> Response {
    let open_browser = body.is_none_or(|Json(b)| b.open_browser);
    let cfg = state.engine.config().llm.chatgpt.clone();
    let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
        Ok(l) => l,
        Err(e) => return internal(format!("opening the sign-in listener failed: {e}")),
    };
    let port = match listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(e) => return internal(format!("opening the sign-in listener failed: {e}")),
    };
    let redirect_uri = format!("http://127.0.0.1:{port}{}", auricle_llm::CALLBACK_PATH);
    let attempt = match auricle_llm::begin_sign_in(&cfg, &redirect_uri) {
        Ok(a) => a,
        Err(e) => return internal(e.to_string()),
    };
    let attempt = Arc::new(attempt);
    let url = attempt.url.clone();
    {
        // Held while spawning, so the task can't report before it is known.
        let mut attempts = state.chatgpt.lock();
        if let Some(old) = attempts.running.take() {
            old.task.abort();
        }
        attempts.last_id += 1;
        attempts.error = None;
        let id = attempts.last_id;
        let status = state.chatgpt.clone();
        let task = tokio::spawn(async move {
            let outcome = wait_for_browser(listener, &cfg, &attempt).await;
            status.finish(id, outcome.err());
        });
        attempts.running = Some(Running {
            id,
            url: url.clone(),
            task: task.abort_handle(),
        });
    }
    if open_browser {
        open_in_browser(&url);
    }
    (StatusCode::ACCEPTED, Json(json!({"url": url}))).into_response()
}

/// Serve the callback until it comes, finish the sign-in, show the outcome
/// in the browser, and close. Any page the browser has open can reach the
/// listener, so a request that doesn't belong to this attempt is turned away
/// and changes nothing.
async fn wait_for_browser(
    listener: tokio::net::TcpListener,
    cfg: &auricle_core::ChatGptConfig,
    attempt: &Arc<auricle_llm::SignIn>,
) -> Result<(), String> {
    type Callback = (HashMap<String, String>, oneshot::Sender<String>);
    let (tx, mut rx) = mpsc::channel::<Callback>(1);
    let expected = attempt.clone();
    let app = Router::new().route(
        auricle_llm::CALLBACK_PATH,
        get(move |Query(query): Query<HashMap<String, String>>| {
            let tx = tx.clone();
            let ours = expected.is_answered_by(&query);
            async move {
                if !ours {
                    return Html(page_html(
                        "This isn't the sign-in Auricle is waiting for. Go back to Auricle \
                         and start it again.",
                    ));
                }
                let (reply, page) = oneshot::channel();
                if tx.try_send((query, reply)).is_err() {
                    return Html(page_html(
                        "This sign-in is already finished. You can close this tab.",
                    ));
                }
                Html(page.await.unwrap_or_else(|_| {
                    page_html("The sign-in was cancelled in Auricle. You can close this tab.")
                }))
            }
        }),
    );
    let (done_tx, done_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = done_rx.await;
            })
            .await;
    });
    let first = tokio::time::timeout(SIGN_IN_WAIT, rx.recv()).await;
    // A second callback, from a reload say, is told the sign-in is finished.
    // Left in the channel it would wait for a page nobody sends, and the
    // listener would never close.
    drop(rx);
    let outcome = match first {
        Ok(Some((query, reply))) => {
            let result = auricle_llm::finish_sign_in(cfg, attempt, &query)
                .await
                .map_err(|e| e.to_string());
            let page = match &result {
                Ok(email) if email.is_empty() => {
                    page_html("Auricle is signed in to ChatGPT. You can close this tab.")
                }
                Ok(email) => page_html(&format!(
                    "Auricle is signed in to ChatGPT as {email}. You can close this tab."
                )),
                Err(e) => page_html(&format!("Auricle couldn't sign in to ChatGPT: {e}.")),
            };
            let _ = reply.send(page);
            result.map(|_| ())
        }
        Ok(None) => Err("the sign-in listener stopped".to_string()),
        Err(_) => Err("no sign-in came back from the browser within 10 minutes".to_string()),
    };
    // Graceful: the page above is delivered before the listener closes.
    let _ = done_tx.send(());
    let _ = server.await;
    outcome
}

/// The page the browser lands on: one sentence, escaped.
fn page_html(text: &str) -> String {
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Auricle</title>\
         <p style=\"font-family:system-ui,sans-serif;font-size:16px;margin:48px auto;max-width:36em\">\
         {escaped}</p>"
    )
}

/// The default browser, as Windows opens a link: no shell, so nothing in the
/// URL is interpreted.
fn open_in_browser(url: &str) {
    #[cfg(windows)]
    {
        if let Err(e) = std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()
        {
            eprintln!("opening the ChatGPT sign-in page failed: {e}");
        }
    }
    #[cfg(not(windows))]
    let _ = url;
}

/// GET /api/v1/llm/chatgpt — the sign-in, and the attempt in progress.
pub(crate) async fn status(State(state): State<AppState>) -> Response {
    let mut cfg = state.engine.config().clone();
    let store = state.engine.store();
    let read = off_runtime(move || {
        crate::api::overlay_llm_settings(&mut cfg, &store);
        Ok(cfg.llm.chatgpt)
    })
    .await;
    let cfg = match read {
        Ok(cfg) => cfg,
        Err(e) => return internal(e.to_string()),
    };
    let account = auricle_llm::chatgpt_account(&cfg);
    let attempts = state.chatgpt.lock();
    Json(json!({
        "signed_in": account.is_some(),
        "email": account.filter(|e| !e.is_empty()),
        "model": cfg.model,
        "signing_in": attempts.running.is_some(),
        "sign_in_url": attempts.running.as_ref().map(|r| r.url.clone()),
        "error": attempts.error,
        "manage_usage_url": auricle_llm::MANAGE_USAGE_URL,
    }))
    .into_response()
}

/// POST /api/v1/llm/chatgpt/sign-out — end the sign-in here and ask OpenAI
/// to revoke it. `revoked` says whether OpenAI confirmed that.
pub(crate) async fn sign_out(State(state): State<AppState>) -> Response {
    state.chatgpt.cancel();
    match auricle_llm::sign_out(&state.engine.config().llm.chatgpt).await {
        Ok(revoked) => Json(json!({"signed_in": false, "revoked": revoked})).into_response(),
        Err(e) => internal(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_landing_page_escapes_what_it_shows() {
        let page = page_html("a <b> & \"c\"");
        assert!(page.contains("a &lt;b&gt; &amp; &quot;c&quot;"), "{page}");
    }
}
