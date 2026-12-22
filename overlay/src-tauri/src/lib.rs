//! Auricle Copilot overlay shell (COPILOT_ARCHITECTURE §2.3).
//!
//! A normal window, visible in alt-tab and, by default, in screen shares.
//! The one exception is opt-in: the tray's "Hide copilot from screen shares"
//! (`[overlay] hide_from_screen_share = true` in overlay.toml) keeps the
//! card out of captures. Global hotkeys come exclusively from the
//! global-shortcut plugin (RegisterHotKey underneath — no low-level
//! keyboard hooks).
//!
//! The overlay talks ONLY to the engine's public HTTP API. All requests
//! go through this Rust side (reqwest): the engine's same-origin defense
//! correctly rejects browser-origin fetches from the webview
//! (tauri.localhost), while a local process speaks plain HTTP without an
//! Origin header — exactly the trust model the engine documents.

mod ask;
mod autostart;
mod calls;
mod config;
mod dictate;
mod dictation;
mod engine;
mod listener;
mod offer;
mod pill;
mod sse;
mod ws;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::AbortHandle;
use serde::Deserialize;
use serde_json::json;
use tauri::ipc::Channel;
use tauri::menu::{CheckMenuItem, CheckMenuItemBuilder, MenuBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::webview::NewWindowResponse;
use tauri::{Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Shortcut, ShortcutState};
use tauri_plugin_updater::UpdaterExt;
use tokio::sync::mpsc::UnboundedSender;

use config::{Corner, OverlayConfig};

/// How often the engine watcher re-reads /health.
const WATCH_INTERVAL: Duration = Duration::from_secs(3);
/// How long the engine gets to exit cleanly when asked to.
const ENGINE_STOP_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a Windows session end may wait on the engine. Windows allows an
/// app about 5 s here before it starts offering to kill it.
const SESSION_END_BUDGET: Duration = Duration::from_secs(4);
/// How long a confirmed Quit waits for the engine to accept the stop.
const QUIT_STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// How long Quit waits for a dictation to let go of the mic.
const DICTATION_END_WAIT: Duration = Duration::from_secs(2);
/// How long the notice before the installer stays up. The overlay is gone
/// after the handoff, so this is the last thing it can tell anyone.
const INSTALL_NOTICE: Duration = Duration::from_secs(10);

/// The client for every call to the engine. Never proxied: the engine is on
/// this machine, and reqwest would otherwise follow the Windows proxy setting
/// or `HTTP_PROXY`, which exempt only the hosts they list by name. Behind a
/// proxy, the engine then looked like a stranger on its port, or not there.
pub fn engine_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("building http client")
}

struct AppState {
    cfg: OverlayConfig,
    http: reqwest::Client,
    hotkey_warnings: Mutex<Vec<String>>,
    asks: ask::AskSlot,
    /// Messages raised before the webview was listening: an event then
    /// would be lost, so get_init hands these over instead. None from that
    /// point on.
    early_notices: Mutex<Option<Vec<String>>>,
    /// Where the overlay last docked itself. A window found anywhere else
    /// was moved by the user.
    docked_at: Mutex<Option<PhysicalPosition<i32>>>,
    /// Set while the engine is being stopped on purpose, so the watcher
    /// does not recover it.
    engine_hold: AtomicBool,
    /// Wakes the watcher to bring an engine up now.
    engine_kick: tokio::sync::Notify,
    quit_guard: Mutex<engine::QuitGuard>,
    /// Whether the dictate hotkey is live, and why not, for the setup check.
    dictation_hotkey: Mutex<Result<(), String>>,
    /// The last text dictated, for the tray's Copy last dictation.
    last_dictation: Arc<Mutex<Option<String>>>,
    /// The way in to the running dictation, for Quit to end it.
    dictation: UnboundedSender<dictation::Input>,
}

impl AppState {
    fn base_url(&self) -> &str {
        &self.cfg.overlay.engine_url
    }
}

/// The engine's data dir, for its log and pid record.
fn engine_dir() -> PathBuf {
    config::data_dir().unwrap_or_else(std::env::temp_dir)
}

/// The top-left that keeps a window of `size` fully inside the work area,
/// moving it only as far as needed. A window bigger than the area keeps
/// its top-left corner on screen.
fn keep_on_screen(
    pos: (i32, i32),
    size: (i32, i32),
    origin: (i32, i32),
    area: (i32, i32),
) -> (i32, i32) {
    let fit = |p: i32, len: i32, start: i32, span: i32| p.min(start + span - len).max(start);
    (
        fit(pos.0, size.0, origin.0, area.0),
        fit(pos.1, size.1, origin.1, area.1),
    )
}

/// Dock the window to the configured corner of the current monitor's
/// work area (12 logical px margin). Once the user has moved it, it stays
/// where they put it for the session, and only growth that would run off
/// the screen moves it.
///
/// "Moved" is read off the window rather than from Moved events: those
/// also fire for our own docking and for minimizing. `docked_at` is never
/// locked across a window call: those can wait on the main thread, which
/// may itself be here waiting for the lock.
fn position_window(win: &WebviewWindow, state: &AppState) {
    if win.is_minimized().unwrap_or(false) {
        return;
    }
    let Ok(Some(monitor)) = win.current_monitor() else {
        return;
    };
    let Ok(size) = win.outer_size() else { return };
    let Ok(here) = win.outer_position() else {
        return;
    };
    let work = monitor.work_area();
    let docked_at = *state.docked_at.lock().unwrap();
    if docked_at.is_some_and(|docked| docked != here) {
        let (x, y) = keep_on_screen(
            (here.x, here.y),
            (size.width as i32, size.height as i32),
            (work.position.x, work.position.y),
            (work.size.width as i32, work.size.height as i32),
        );
        if (x, y) != (here.x, here.y) {
            let _ = win.set_position(PhysicalPosition::new(x, y));
        }
        return;
    }
    let corner = state.cfg.overlay.corner;
    let margin = (12.0 * monitor.scale_factor()) as i32;
    let x = match corner {
        Corner::TopLeft | Corner::BottomLeft => work.position.x + margin,
        Corner::TopRight | Corner::BottomRight => {
            work.position.x + work.size.width as i32 - size.width as i32 - margin
        }
    };
    let y = match corner {
        Corner::TopLeft | Corner::TopRight => work.position.y + margin,
        Corner::BottomLeft | Corner::BottomRight => {
            work.position.y + work.size.height as i32 - size.height as i32 - margin
        }
    };
    let _ = win.set_position(PhysicalPosition::new(x, y));
    // Read back, so the comparison above can never trip on rounding.
    *state.docked_at.lock().unwrap() = win.outer_position().ok();
}

/// Show + focus the overlay and tell the webview why. The hotkey press
/// itself grants foreground rights (Phase 7 finding 14: focus cannot be
/// stolen, only earned — RegisterHotKey earns it).
fn summon(app: &tauri::AppHandle, quick: bool) {
    let state = app.state::<AppState>();
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    // The overlay is a normal window with a taskbar button, so the user
    // can minimize it — the hotkey must recover from that state too.
    let _ = win.unminimize();
    position_window(&win, &state);
    let _ = win.set_ignore_cursor_events(false);
    let _ = win.show();
    let _ = win.set_focus();
    let _ = app.emit(if quick { "quick-assist" } else { "summon" }, ());
}

/// Tell the user something. The toast lives in the overlay, which is hidden
/// by default and which only this side can show.
fn notify(app: &tauri::AppHandle, message: impl Into<String>) {
    summon(app, false);
    let message = message.into();
    if let Some(early) = app
        .state::<AppState>()
        .early_notices
        .lock()
        .unwrap()
        .as_mut()
    {
        early.push(message);
        return;
    }
    let _ = app.emit("tray-error", message);
}

/// Keep the copilot out of screen shares and recordings, or put it back
/// (`WDA_EXCLUDEFROMCAPTURE`): the card, and the dictation pill, which shows
/// what is being dictated. The error is written for the user.
fn hide_from_screen_share(app: &tauri::AppHandle, hide: bool) -> Result<(), String> {
    let result = match app.get_webview_window("main") {
        Some(win) => set_capture_excluded(&win, hide),
        None => Err("the card's window is missing".to_string()),
    };
    // The pill may not exist (it could not be built); the card is what counts.
    // The call offer exists only once its switch has been on.
    let result = [pill::LABEL, offer::LABEL]
        .into_iter()
        .filter_map(|label| app.get_webview_window(label))
        .fold(result, |result, win| {
            result.and(set_capture_excluded(&win, hide))
        });
    result.map_err(|e| {
        if hide {
            format!(
                "The card could not be hidden from screen shares ({e}). \
                 It is visible to anyone you share your screen with."
            )
        } else {
            format!("The card could not be put back into screen shares ({e}).")
        }
    })
}

/// Set straight through Windows, which says whether it took: Tauri's
/// `set_content_protected` drops that answer, so a failure read as success
/// and the tick claimed a hidden card that wasn't.
#[cfg(windows)]
fn set_capture_excluded(win: &tauri::WebviewWindow, hide: bool) -> Result<(), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    };
    let raw = win.hwnd().map_err(|e| e.to_string())?.0;
    let affinity = if hide {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    // SAFETY: a live window of this process, and a documented affinity value.
    unsafe { SetWindowDisplayAffinity(HWND(raw), affinity) }.map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn set_capture_excluded(win: &tauri::WebviewWindow, hide: bool) -> Result<(), String> {
    win.set_content_protected(hide).map_err(|e| e.to_string())
}

/// The tray's screen-share item was clicked. Windows has already flipped its
/// tick, so the tick is what was asked for. It takes effect now and is kept
/// in overlay.toml for the next launch.
fn toggle_hide_from_share(app: &tauri::AppHandle, item: &CheckMenuItem<tauri::Wry>) {
    let Ok(hide) = item.is_checked() else { return };
    if let Err(e) = hide_from_screen_share(app, hide) {
        // The tick must not claim what didn't happen.
        let _ = item.set_checked(!hide);
        notify(app, e);
        return;
    }
    if let Err(e) = config::save_hide_from_screen_share(hide) {
        notify(
            app,
            format!(
                "The card is {} screen shares until you quit, but that could not be \
                 saved for next time: {e}.",
                if hide { "hidden from" } else { "back in" }
            ),
        );
    }
}

/// The tray's Start with Windows item was clicked. Windows has already
/// flipped its tick, so the tick is what was asked for.
fn toggle_start_with_windows(app: &tauri::AppHandle, item: &CheckMenuItem<tauri::Wry>) {
    let Ok(on) = item.is_checked() else { return };
    if let Err(e) = autostart::set(on) {
        // The tick must not claim what didn't happen.
        let _ = item.set_checked(!on);
        let to = if on { "on" } else { "off" };
        notify(
            app,
            format!("Start with Windows could not be turned {to}: {e}"),
        );
    }
}

/// The tray's Offer to record calls item was clicked. Windows has already
/// flipped its tick, so the tick is what was asked for. It takes effect now
/// and is kept in overlay.toml for the next launch. Off the main thread,
/// where building the offer's window could hang.
fn toggle_offer_calls(
    app: &tauri::AppHandle,
    item: &CheckMenuItem<tauri::Wry>,
    hidden_from_share: bool,
) {
    let Ok(on) = item.is_checked() else { return };
    let (app, item) = (app.clone(), item.clone());
    tauri::async_runtime::spawn(async move {
        if let Err(e) = calls::switch(&app, on, hidden_from_share) {
            // The tick must not claim what didn't happen.
            let _ = item.set_checked(!on);
            notify(
                &app,
                format!("Offering to record calls could not be turned on: {e}."),
            );
            return;
        }
        if let Err(e) = config::save_offer_to_record_calls(on) {
            notify(
                &app,
                format!(
                    "Offering to record calls is {} until you quit, but that could not be \
                     saved for next time: {e}.",
                    if on { "on" } else { "off" }
                ),
            );
        }
    });
}

/// One of the call offer's buttons was pressed.
#[tauri::command]
async fn offer_answer(app: tauri::AppHandle, record: bool) {
    calls::answer(&app, record).await;
}

#[derive(Debug, Deserialize)]
struct AskRequest {
    question: String,
    include_screen: bool,
    include_transcript: bool,
    follow_up: bool,
}

/// Run one /ask against the engine, forwarding each SSE event to the
/// webview through `on_event`. Starting it cancels any ask still running.
/// The overlay's own HWND rides along as exclude_hwnd so the capture never
/// OCRs the overlay itself.
#[tauri::command]
async fn ask_stream(
    app: tauri::AppHandle,
    window: tauri::Window,
    req: AskRequest,
    on_event: Channel<serde_json::Value>,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    #[cfg(windows)]
    let exclude_hwnd = window.hwnd().ok().map(|h| h.0 as isize);
    #[cfg(not(windows))]
    let exclude_hwnd: Option<isize> = None;

    let body = json!({
        "question": req.question,
        "include_screen": req.include_screen,
        "include_transcript": req.include_transcript,
        "follow_up": req.follow_up,
        "exclude_hwnd": exclude_hwnd,
    });
    let registration = state.asks.begin();
    ask::stream(&state.http, state.base_url(), &body, registration, |v| {
        let _ = on_event.send(v);
    })
    .await
}

#[tauri::command]
async fn get_health(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let state = app.state::<AppState>();
    listener::check(state.base_url())?;
    let resp = state
        .http
        .get(format!("{}/api/v1/health", state.base_url()))
        .timeout(std::time::Duration::from_millis(1500))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("engine health returned HTTP {}", resp.status()));
    }
    // The attach guard only runs once; a process can squat the port after
    // the engine exits. Re-check the health shape on every poll so the
    // overlay never reports "connected" (or routes asks) to a squatter.
    let body: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    if !engine::is_engine_health(&body) {
        return Err("response on the engine port is not Auricle's health shape".to_string());
    }
    Ok(body)
}

#[tauri::command]
fn get_init(app: tauri::AppHandle) -> serde_json::Value {
    let state = app.state::<AppState>();
    let notices = state.early_notices.lock().unwrap().take();
    json!({
        "hotkey_warnings": *state.hotkey_warnings.lock().unwrap(),
        "notices": notices.unwrap_or_default(),
        "window_min": state.cfg.overlay.transcript_window_min,
        "theme": state.cfg.overlay.theme,
        "summon_hotkey": state.cfg.hotkeys.summon,
        "quick_hotkey": state.cfg.hotkeys.quick,
        // Opens the dictation setup check at launch when dictation can't work.
        "dictation_hotkey_failed": state.dictation_hotkey.lock().unwrap().is_err(),
    })
}

/// The dictation setup check: is the hotkey live, is the engine up, and
/// which provider will hear the user.
#[tauri::command]
async fn dictation_check(app: tauri::AppHandle) -> serde_json::Value {
    let state = app.state::<AppState>();
    let hotkey = state.dictation_hotkey.lock().unwrap().clone();
    let (http, base) = (&state.http, state.base_url());
    let engine_up = engine::health_ok(http, base).await;
    let provider = if engine_up {
        dictation::provider(http, base).await
    } else {
        None
    };
    json!({
        "hotkey": state.cfg.hotkeys.dictate,
        "mode": state.cfg.dictation.mode,
        "registered": hotkey.is_ok(),
        "hotkey_error": hotkey.err(),
        "engine_up": engine_up,
        "provider": provider,
        "starts_with_windows": autostart::is_on(),
    })
}

/// Dismiss: hide the window and abandon any ask still streaming into it.
#[tauri::command]
fn hide_overlay(app: tauri::AppHandle, window: tauri::Window) {
    app.state::<AppState>().asks.cancel();
    let _ = window.hide();
}

/// The webview reports its rendered card height; the window shrinks or
/// grows to match so no invisible (but click-blocking) region exists.
#[tauri::command]
fn resize_overlay(app: tauri::AppHandle, window: tauri::Window, height: f64) {
    let clamped = height.clamp(96.0, 720.0);
    let _ = window.set_size(tauri::LogicalSize::new(420.0, clamped));
    let state = app.state::<AppState>();
    if let Some(win) = app.get_webview_window("main") {
        position_window(&win, &state);
    }
}

async fn run_tray_action(http: &reqwest::Client, base: &str, action: &str) -> Result<(), String> {
    listener::check(base)?;
    match action {
        "start" => {
            let resp = http
                .post(format!("{base}/api/v1/sessions"))
                .json(&json!({}))
                .send()
                .await
                .map_err(|e| format!("engine unreachable: {e}"))?;
            let status = resp.status();
            if status.is_success() {
                Ok(())
            } else {
                let v: serde_json::Value = resp.json().await.unwrap_or_default();
                Err(v["error"].as_str().unwrap_or("start failed").to_string())
            }
        }
        "stop" => {
            let health: serde_json::Value = http
                .get(format!("{base}/api/v1/health"))
                .send()
                .await
                .map_err(|e| format!("engine unreachable: {e}"))?
                .json()
                .await
                .unwrap_or_default();
            let Some(id) = health["active_session"].as_str() else {
                return Err("no active recording session".to_string());
            };
            let resp = http
                .post(format!("{base}/api/v1/sessions/{id}/stop"))
                .send()
                .await
                .map_err(|e| format!("engine unreachable: {e}"))?;
            if resp.status().is_success() {
                Ok(())
            } else {
                let v: serde_json::Value = resp.json().await.unwrap_or_default();
                Err(v["error"].as_str().unwrap_or("stop failed").to_string())
            }
        }
        _ => Ok(()),
    }
}

/// Stop whatever session is recording, if one is. An engine of ours that has
/// gone silent since is not one that stopped.
async fn stop_recording(
    http: &reqwest::Client,
    base: &str,
    dir: &std::path::Path,
) -> Result<(), String> {
    match engine::probe(http, base).await {
        engine::Probe::Engine(health) if health["state"] == "recording" => {
            run_tray_action(http, base, "stop").await
        }
        engine::Probe::Engine(_) => Ok(()),
        probe if engine::owner(dir, &probe) == engine::Owned::Alive => {
            Err("The engine is not answering.".to_string())
        }
        _ => Ok(()),
    }
}

/// Ask the engine to exit if it is confirmed ours, and hold the session end
/// until it has, or until `budget` runs out: nothing past this point is ours
/// to wait for, and an engine still stopping is left for crash recovery.
/// `owner` runs off the runtime so that it counts against the budget, since
/// against an older engine it reads the process list, which can't be cut short.
/// For the same reason this watches only the port, not `stop_engine`'s process.
async fn stop_engine_for_session_end(
    http: &reqwest::Client,
    base: &str,
    budget: Duration,
    owner: impl FnOnce(&engine::Probe) -> engine::Owned + Send + 'static,
) {
    let stop = async {
        let probe = engine::probe(http, base).await;
        let owned = tauri::async_runtime::spawn_blocking(move || owner(&probe)).await;
        if !matches!(owned, Ok(engine::Owned::Alive)) {
            return;
        }
        let asked = http.post(format!("{base}/api/v1/shutdown")).send().await;
        if asked.is_ok_and(|resp| resp.status().is_success()) {
            while engine::probe(http, base).await != engine::Probe::Down {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    };
    let _ = tokio::time::timeout(budget, stop).await;
}

/// Windows is logging off or shutting down. An engine this overlay spawned is
/// a plain background process that gets killed without hearing about it, so
/// its recording would end as a crash. One that isn't ours is left alone: a
/// service hears these events itself, and may be meant to outlive the logoff.
fn on_session_end(app: &tauri::AppHandle) {
    let state = app.state::<AppState>();
    state.engine_hold.store(true, Ordering::SeqCst);
    let dir = engine_dir();
    tauri::async_runtime::block_on(stop_engine_for_session_end(
        &state.http,
        state.base_url(),
        SESSION_END_BUDGET,
        move |probe| engine::owner(&dir, probe),
    ));
}

/// One press of Quit, judged on what the engine says right now.
async fn quit_step(
    http: &reqwest::Client,
    base: &str,
    dir: &std::path::Path,
    guard: &Mutex<engine::QuitGuard>,
) -> engine::QuitStep {
    let probe = engine::probe(http, base).await;
    let seen = match &probe {
        engine::Probe::Engine(health) if health["state"] == "recording" => engine::Seen::Recording,
        engine::Probe::Engine(_) => engine::Seen::Idle,
        _ => engine::Seen::Silent,
    };
    let owned = engine::owner(dir, &probe);
    guard.lock().unwrap().press(owned, seen, Instant::now())
}

/// End the overlay's own dictation and wait for the mic to close: the engine
/// outlives this process, and would listen on with no pill to show it. Goes
/// through the dictation's own Esc, which does nothing when none is running,
/// so nobody else's can be ended by it.
async fn end_dictation(
    http: &reqwest::Client,
    base: &str,
    dictation: &UnboundedSender<dictation::Input>,
) {
    let _ = dictation.send(dictation::Input::Escape);
    let ended = async {
        loop {
            match engine::probe(http, base).await {
                engine::Probe::Engine(health) if health["dictating"] == true => {}
                // Perhaps too busy to answer. A cancel it hasn't read yet is
                // lost once this process is gone, so it gets all the time.
                engine::Probe::Down => {}
                _ => return,
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let _ = tokio::time::timeout(DICTATION_END_WAIT, ended).await;
}

async fn leave(app: &tauri::AppHandle) {
    let state = app.state::<AppState>();
    end_dictation(&state.http, state.base_url(), &state.dictation).await;
    app.exit(0);
}

/// Quit leaves the engine running by design, so a recording of ours has to
/// end first: nothing else would show it or be able to stop it. The stop only
/// has to be accepted; the engine finishes saving the session on its own.
async fn quit(app: tauri::AppHandle) {
    let state = app.state::<AppState>();
    let (http, base, dir) = (&state.http, state.base_url(), engine_dir());
    match quit_step(http, base, &dir, &state.quit_guard).await {
        engine::QuitStep::Exit => leave(&app).await,
        engine::QuitStep::Warn => notify(
            &app,
            format!(
                "A recording is running. Choose Quit overlay again within {} seconds to stop it \
                 and exit. Do nothing to keep recording.",
                engine::QUIT_CONFIRM_WINDOW.as_secs()
            ),
        ),
        engine::QuitStep::WarnSilent => notify(
            &app,
            format!(
                "The engine isn't answering, and it may still be recording. Choose Quit overlay \
                 again within {} seconds to exit and leave it running, with nothing to show it \
                 until you open Auricle again. Do nothing to stay.",
                engine::QUIT_CONFIRM_WINDOW.as_secs()
            ),
        ),
        engine::QuitStep::StopThenExit => {
            let stopped = tokio::time::timeout(QUIT_STOP_TIMEOUT, stop_recording(http, base, &dir))
                .await
                .unwrap_or_else(|_| Err("The engine did not answer.".to_string()));
            match stopped {
                Ok(()) => leave(&app).await,
                Err(e) => notify(
                    &app,
                    format!("Still recording, so Auricle stayed open. {e}"),
                ),
            }
        }
    }
}

/// Download `update`, get the engine out of its way, and install. The
/// engine must exit first: a running auricle.exe stays locked against the
/// installer, and the relaunched overlay would attach to the old version.
/// Download comes before the stop so a failed one costs the user nothing.
async fn install_update(
    app: &tauri::AppHandle,
    update: &tauri_plugin_updater::Update,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let (http, base, dir) = (&state.http, state.base_url(), engine_dir());
    let probe = engine::probe(http, base).await;
    if let engine::UpdatePlan::Refuse(why) =
        engine::plan_update(&probe, engine::owner(&dir, &probe))
    {
        return Err(why.to_string());
    }
    notify(app, format!("Downloading update {}…", update.version));
    let bytes = update
        .download(|_, _| {}, || {})
        .await
        .map_err(|e| e.to_string())?;

    state.engine_hold.store(true, Ordering::SeqCst);
    let stopped = match engine::stop_for_update(http, base, &dir, ENGINE_STOP_TIMEOUT).await {
        Ok(stopped) => stopped,
        Err(e) => {
            state.engine_hold.store(false, Ordering::SeqCst);
            return Err(e);
        }
    };
    // install() hands off to msiexec and ends this process, so a failure
    // past that point has nobody left to report it.
    notify(
        app,
        format!(
            "Installing update {}. Auricle will close and should reopen on its own. If it hasn't \
             after a few minutes, the install failed: start Auricle from the Start menu.",
            update.version
        ),
    );
    tokio::time::sleep(INSTALL_NOTICE).await;
    // The installer handoff ends this process without an Exit event.
    dictate::flush();
    let installed = update.install(bytes).map_err(|e| e.to_string());
    if installed.is_err() {
        // Staying on this version, so an engine we stopped has to come back.
        state.engine_hold.store(false, Ordering::SeqCst);
        if stopped {
            state.engine_kick.notify_one();
        }
    }
    installed
}

/// Check GitHub for a newer signed release. On the tray action
/// (`interactive`) this downloads, installs, and relaunches; on the silent
/// startup check it only nudges via a toast so nothing installs behind the
/// user's back. Update integrity is verified against the bundled public key
/// (tauri.conf.json → plugins.updater.pubkey); a tampered artifact is
/// rejected before it can run.
async fn check_for_updates(app: tauri::AppHandle, interactive: bool) {
    let updater = match app
        .updater_builder()
        .installer_args(install_scope_args())
        .build()
    {
        Ok(u) => u,
        Err(e) => {
            if interactive {
                notify(&app, format!("updater unavailable: {e}"));
            }
            return;
        }
    };
    match updater.check().await {
        Ok(Some(update)) => {
            let version = update.version.clone();
            if !interactive {
                notify(
                    &app,
                    format!("Update {version} is available — Tray → Check for updates to install."),
                );
                return;
            }
            match install_update(&app, &update).await {
                Ok(()) => app.restart(),
                Err(e) => notify(&app, format!("Update {version} was not installed: {e}")),
            }
        }
        Ok(None) => {
            if interactive {
                notify(&app, "You're on the latest version.");
            }
        }
        Err(e) => {
            if interactive {
                notify(&app, format!("update check failed: {e}"));
            }
        }
    }
}

/// What msiexec needs to update this copy in place. The updater passes it no
/// scope, so the MSI takes its default, a per-user install: for a copy
/// installed for all users (BUILDING.md) that missed the installed product
/// and failed in Program Files, after the overlay had already quit.
fn install_scope_args() -> Vec<&'static str> {
    let program_files: Vec<PathBuf> = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    let for_all_users =
        std::env::current_exe().is_ok_and(|exe| installed_for_all_users(&exe, &program_files));
    if for_all_users {
        // msiexec raises its own elevation prompt for this.
        vec!["ALLUSERS=1"]
    } else {
        Vec::new()
    }
}

/// A per-machine install lives under Program Files; a per-user one under
/// `%LOCALAPPDATA%\Programs`. Windows paths ignore case.
fn installed_for_all_users(exe: &std::path::Path, program_files: &[PathBuf]) -> bool {
    let exe = exe.to_string_lossy().to_lowercase();
    program_files.iter().any(|dir| {
        let dir = dir.to_string_lossy().to_lowercase();
        let dir = dir.trim_end_matches('\\');
        !dir.is_empty() && exe.starts_with(&format!("{dir}\\"))
    })
}

/// Runs once per healthy engine after an outage (and at launch): settle who
/// owns it and whether its version matches. True if it was stopped so that
/// the current binary can replace it. `warned` keeps a mismatch to one
/// message, since a health timeout under load also counts as an outage and
/// the warning takes focus.
async fn on_attach(
    app: &tauri::AppHandle,
    dir: &std::path::Path,
    health: &serde_json::Value,
    owned: engine::Owned,
    spawned_here: bool,
    warned: &mut Option<String>,
) -> bool {
    if owned == engine::Owned::Dead {
        // Our engine is gone and something else answers: not ours to manage.
        engine::clear_pid(dir);
    }
    let version = health["version"].as_str().unwrap_or_default();
    let overlay = app.package_info().version.to_string();
    let restartable = owned == engine::Owned::Alive && !spawned_here;
    match engine::check_version(version, &overlay, restartable, engine::is_busy(health)) {
        engine::VersionCheck::Match => false,
        engine::VersionCheck::Warn(message) => {
            if warned.as_deref() != Some(version) {
                *warned = Some(version.to_string());
                notify(app, message);
            }
            false
        }
        engine::VersionCheck::Restart => {
            let state = app.state::<AppState>();
            let (http, base) = (&state.http, state.base_url());
            match engine::stop_engine(http, base, dir, ENGINE_STOP_TIMEOUT).await {
                Ok(()) => true,
                Err(e) => {
                    notify(
                        app,
                        format!(
                            "The engine is version {version} but this overlay is {overlay}, \
                             and restarting it failed: {e}"
                        ),
                    );
                    false
                }
            }
        }
    }
}

/// The engine's supervisor, for the life of the overlay. It is the only
/// code that spawns, so launch, crash recovery, and relaunch can never race
/// each other for the port; the same health read keeps the tray honest.
async fn watch_engine(app: tauri::AppHandle) {
    let state = app.state::<AppState>();
    let (http, base, dir) = (&state.http, state.base_url(), engine_dir());
    let exe = engine::resolve_engine_exe(
        std::env::var_os("AURICLE_EXE")
            .filter(|_| cfg!(debug_assertions))
            .map(PathBuf::from),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .as_deref(),
    );
    // A record that is already dead here is from before a reboot or a
    // crash nobody saw: nothing to report, nothing to own.
    if engine::owned(&dir) == engine::Owned::Dead {
        engine::clear_pid(&dir);
    }

    let mut watch = engine::Watch::default();
    let mut attached = false;
    let mut spawned_here = false;
    let mut warned = None;
    let mut last_error = String::new();
    let mut tooltip = "";
    // As of the last probe that found the engine: what a crash would end.
    let mut was_recording = false;
    let mut notices: Option<(AbortHandle, Arc<AtomicBool>)> = None;
    let told = Arc::new(Mutex::new(HashMap::new()));

    loop {
        let probe = engine::probe(http, base).await;
        let wanted_tooltip = engine::tray_tooltip(&probe);
        if wanted_tooltip != tooltip {
            if let Some(tray) = app.tray_by_id("main") {
                let _ = tray.set_tooltip(Some(wanted_tooltip));
            }
            tooltip = wanted_tooltip;
        }
        if let engine::Probe::Engine(health) = &probe {
            was_recording = health["state"] == "recording";
            if notices
                .as_ref()
                .is_none_or(|(_, ended)| ended.load(Ordering::SeqCst))
            {
                notices = Some(listen_for_notices(
                    &app,
                    http.clone(),
                    base.to_string(),
                    told.clone(),
                ));
            }
        } else if let Some((listener, _)) = notices.take() {
            listener.abort();
        }

        if !state.engine_hold.load(Ordering::SeqCst) {
            if let engine::Probe::Engine(health) = &probe {
                watch.healthy(Instant::now());
                if !attached {
                    attached = true;
                    let owned = engine::owner(&dir, &probe);
                    if on_attach(&app, &dir, health, owned, spawned_here, &mut warned).await {
                        watch.kick();
                        attached = false;
                        continue;
                    }
                }
            } else {
                attached = false;
                let owned = engine::owned(&dir);
                let foreign = probe == engine::Probe::Foreign;
                let squatted = foreign || probe == engine::Probe::Squatter;
                match watch.unhealthy(squatted, owned, Instant::now()) {
                    engine::Step::Wait => {}
                    engine::Step::Squatted if foreign => notify(&app, listener::refusal(base)),
                    engine::Step::Squatted => notify(&app, engine::squatter_message(base)),
                    engine::Step::Hung => notify(&app, engine::HUNG_MESSAGE),
                    engine::Step::GaveUp => {
                        if owned == engine::Owned::Dead {
                            last_error = engine::log_tail(&dir);
                            engine::clear_pid(&dir);
                        }
                        notify(
                            &app,
                            format!(
                                "The engine could not be kept running after several tries. \
                                 {last_error} Launch Auricle again to retry."
                            ),
                        );
                    }
                    engine::Step::Spawn => {
                        if owned == engine::Owned::Dead {
                            // Before the respawn rotates the log away.
                            last_error = engine::log_tail(&dir);
                            engine::clear_pid(&dir);
                            if watch.notice_due(Instant::now()) {
                                notify(&app, engine::crash_notice(was_recording, &last_error));
                            }
                            was_recording = false;
                        }
                        spawned_here = true;
                        match engine::attach_or_spawn(http, base, &exe, &dir).await {
                            Ok(engine::Attach::Attached) => {}
                            Ok(engine::Attach::Spawned(pid)) => {
                                eprintln!("overlay spawned auricle serve (pid {pid})");
                            }
                            Err(e) => {
                                if watch.first_attempt() && watch.notice_due(Instant::now()) {
                                    notify(&app, format!("engine startup: {e}"));
                                }
                                last_error = e;
                            }
                        }
                    }
                }
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(WATCH_INTERVAL) => {}
            _ = state.engine_kick.notified() => {
                watch.kick();
                // Re-judge a running engine too: launching again is how a
                // user follows up on a version warning.
                attached = false;
            }
        }
    }
}

/// Hears the engine's events while it is up, for what a meeting loses on the
/// way: its transcription stopping by itself, a side not recorded from the
/// device asked for, or lines that can't be saved. The dashboard says so too,
/// but it may not be open, and the person is likely in the call rather than in
/// Auricle. Always on rather than per recording: a refused key can end a
/// meeting before a probe has seen it start. Returns the way to stop it, and
/// whether it has ended.
fn listen_for_notices(
    app: &tauri::AppHandle,
    http: reqwest::Client,
    base: String,
    told: Arc<Mutex<HashMap<String, engine::Told>>>,
) -> (AbortHandle, Arc<AtomicBool>) {
    let (handle, registration) = AbortHandle::new_pair();
    let ended = Arc::new(AtomicBool::new(false));
    let (app, done) = (app.clone(), ended.clone());
    tauri::async_runtime::spawn(async move {
        let _ = ws::listen(&http, &base, registration, |event| {
            let notice = engine::notice(&event, &mut told.lock().unwrap(), Instant::now());
            if let Some(notice) = notice {
                notify(&app, notice);
            }
        })
        .await;
        done.store(true, Ordering::SeqCst);
    });
    (handle, ended)
}

/// A dashboard is on its way: a second launch during the engine wait below
/// would otherwise build a second window, fail, and pop the card up instead.
static DASHBOARD_OPENING: AtomicBool = AtomicBool::new(false);

/// Clears [`DASHBOARD_OPENING`] however the opening ends.
struct DashboardOpening;

impl Drop for DashboardOpening {
    fn drop(&mut self) {
        DASHBOARD_OPENING.store(false, Ordering::SeqCst);
    }
}

/// Bring an open dashboard forward. False when there is none.
fn focus_dashboard(app: &tauri::AppHandle) -> bool {
    let Some(win) = app.get_webview_window("dashboard") else {
        return false;
    };
    let _ = win.unminimize();
    let _ = win.show();
    let _ = win.set_focus();
    true
}

/// Whether a link the dashboard opens in a new window goes to the browser:
/// only the sites it links to, by exact name and over https.
fn opens_in_browser(url: &tauri::Url) -> bool {
    url.scheme() == "https"
        && matches!(
            url.host_str(),
            Some("github.com" | "chatgpt.com" | "auth.openai.com")
        )
}

/// Open (or refocus) the dashboard window: the engine's web dashboard in
/// its own webview instead of a browser tab, so the whole product is one
/// app. The page keeps its engine origin (http://127.0.0.1:4820), so the
/// daemon's same-origin defense applies to it exactly as to a browser
/// tab; the webview gets no Tauri IPC, since that origin isn't the app's own
/// and no capability grants it any.
fn open_dashboard(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        if focus_dashboard(&app) || DASHBOARD_OPENING.swap(true, Ordering::SeqCst) {
            return;
        }
        let _opening = DashboardOpening;
        let (http, base) = {
            let state = app.state::<AppState>();
            (state.http.clone(), state.base_url().to_string())
        };
        // The engine may still be booting (attach_or_spawn allows 20 s
        // after a spawn) — don't point a webview at a dead port.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        while !engine::health_ok(&http, &base).await {
            if tokio::time::Instant::now() >= deadline {
                summon(&app, false);
                let why = listener::check(&base)
                    .err()
                    .unwrap_or_else(|| "dashboard: the engine is not answering".to_string());
                let _ = app.emit("tray-error", why);
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        let url: tauri::Url = match base.parse() {
            Ok(u) => u,
            Err(e) => {
                summon(&app, false);
                let _ = app.emit(
                    "tray-error",
                    format!("dashboard: bad engine URL {base}: {e}"),
                );
                return;
            }
        };
        if focus_dashboard(&app) {
            return;
        }
        let opener = app.clone();
        let built = WebviewWindowBuilder::new(&app, "dashboard", WebviewUrl::External(url))
            .title("Auricle Dashboard")
            .inner_size(1200.0, 800.0)
            // Nothing the page shows or is typed into it is written to disk,
            // and nothing planted at this address outlives the overlay.
            .incognito(true)
            .general_autofill_enabled(false)
            // The window opens no others. No shell, so nothing in the URL is
            // interpreted.
            .on_new_window(move |url, _| {
                if opens_in_browser(&url) {
                    let opened = std::process::Command::new("rundll32")
                        .args(["url.dll,FileProtocolHandler", url.as_str()])
                        .spawn();
                    if let Err(e) = opened {
                        notify(&opener, format!("{url} could not be opened: {e}"));
                    }
                }
                NewWindowResponse::Deny
            })
            .build();
        if let Err(e) = built {
            summon(&app, false);
            let _ = app.emit("tray-error", format!("dashboard window: {e}"));
        }
    });
}

/// True when the OS foreground window is this window (or a child of it,
/// like the WebView2 controller). Distinguishes "the user switched to
/// another app" from "focus moved inside our own window" on a host
/// Focused(false) event.
#[cfg(windows)]
fn foreground_is_window(window: &tauri::Window) -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> isize;
        fn GetAncestor(hwnd: isize, ga_flags: u32) -> isize;
    }
    const GA_ROOT: u32 = 2;
    let Ok(hwnd) = window.hwnd() else {
        return false;
    };
    // SAFETY: both calls take and return plain window handles.
    unsafe {
        let fg = GetForegroundWindow();
        fg != 0 && GetAncestor(fg, GA_ROOT) == hwnd.0 as isize
    }
}

#[cfg(not(windows))]
fn foreground_is_window(_window: &tauri::Window) -> bool {
    false
}

/// Tray actions hit the same public REST API as any other client.
/// Failures surface in the overlay itself (summon + toast event).
/// Put the last dictation back on the clipboard, kept out of clipboard
/// history as a dictation's text always is. Silent when it works, as a copy
/// is.
fn copy_last_dictation(app: tauri::AppHandle) {
    let text = app
        .state::<AppState>()
        .last_dictation
        .lock()
        .unwrap()
        .clone();
    let Some(text) = text else {
        notify(&app, "Nothing has been dictated since Auricle started.");
        return;
    };
    tauri::async_runtime::spawn_blocking(move || {
        if let dictate::Pasted::Lost(e) = dictate::paste_text(&text, None) {
            notify(&app, format!("The last dictation could not be copied. {e}"));
        }
    });
}

fn tray_action(app: tauri::AppHandle, action: &'static str) {
    tauri::async_runtime::spawn(async move {
        let (http, base) = {
            let state = app.state::<AppState>();
            (state.http.clone(), state.base_url().to_string())
        };
        if let Err(message) = run_tray_action(&http, &base, action).await {
            summon(&app, false);
            let _ = app.emit("tray-error", message);
        }
    });
}

pub fn run() {
    let (cfg, unread) = OverlayConfig::load();
    let mut warnings: Vec<String> = unread.into_iter().collect();

    // Parse hotkeys up front so registration failures are visible, not
    // silent no-ops (Global Rule: conflicts surface a warning).
    let summon_sc: Option<Shortcut> = match cfg.hotkeys.summon.parse() {
        Ok(sc) => Some(sc),
        Err(e) => {
            warnings.push(format!(
                "summon hotkey \"{}\" is invalid: {e}",
                cfg.hotkeys.summon
            ));
            None
        }
    };
    let quick_sc: Option<Shortcut> = match cfg.hotkeys.quick.parse() {
        Ok(sc) => Some(sc),
        Err(e) => {
            warnings.push(format!(
                "quick hotkey \"{}\" is invalid: {e}",
                cfg.hotkeys.quick
            ));
            None
        }
    };

    let dictate_sc: Option<Shortcut> = match cfg.hotkeys.dictate.parse() {
        Ok(sc) => Some(sc),
        Err(e) => {
            warnings.push(format!(
                "dictate hotkey \"{}\" is invalid: {e}",
                cfg.hotkeys.dictate
            ));
            None
        }
    };
    // Registered only while a dictation runs (dictation::run).
    let esc_sc = Shortcut::new(None, Code::Escape);

    let handler_summon = summon_sc;
    let handler_quick = quick_sc;
    let handler_dictate = dictate_sc;
    let (dictation_tx, dictation_rx) = tokio::sync::mpsc::unbounded_channel();
    let handler_dictation = dictation_tx.clone();

    let app = tauri::Builder::default()
        // Single instance, registered first: without it, users who launch
        // the app again stack up instances that fight over the hotkeys.
        // A relaunch focuses the dashboard, same as the first launch, and
        // is the user asking for a working app: the watcher brings an
        // engine up even if it had given up or the last one wasn't ours.
        // One by Windows at sign-in opens no window, as below.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            app.state::<AppState>().engine_kick.notify_one();
            if !args.iter().any(|arg| arg == autostart::FLAG) {
                open_dashboard(app.clone());
            }
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                // This runs with the plugin's shortcut table locked, so it
                // must never register or unregister one itself.
                .with_handler(move |app, shortcut, event| {
                    if handler_dictate.as_ref() == Some(shortcut) {
                        let input = match event.state() {
                            // First, before anything can move focus.
                            ShortcutState::Pressed => {
                                dictation::Input::Press(dictate::foreground_target())
                            }
                            ShortcutState::Released => dictation::Input::Release,
                        };
                        let _ = handler_dictation.send(input);
                        return;
                    }
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }
                    if *shortcut == esc_sc {
                        let _ = handler_dictation.send(dictation::Input::Escape);
                        return;
                    }
                    if handler_summon.as_ref() == Some(shortcut) {
                        summon(app, false);
                    } else if handler_quick.as_ref() == Some(shortcut) {
                        summon(app, true);
                    }
                })
                .build(),
        )
        .manage(AppState {
            cfg: cfg.clone(),
            http: engine_client(),
            hotkey_warnings: Mutex::new(warnings),
            asks: ask::AskSlot::default(),
            early_notices: Mutex::new(Some(Vec::new())),
            docked_at: Mutex::new(None),
            engine_hold: AtomicBool::new(false),
            engine_kick: tokio::sync::Notify::new(),
            quit_guard: Mutex::default(),
            dictation_hotkey: Mutex::new(match dictate_sc {
                Some(_) => Ok(()),
                None => Err(format!("\"{}\" is not a hotkey", cfg.hotkeys.dictate)),
            }),
            last_dictation: Arc::default(),
            dictation: dictation_tx.clone(),
        })
        .manage(calls::Calls::default())
        .manage(offer::OfferState::default())
        .setup(move |app| {
            // Hotkey registration: a conflict (another app owns the
            // combination) must be visible in the overlay, not silent.
            for (label, sc, text) in [
                ("summon", summon_sc, cfg.hotkeys.summon.clone()),
                ("quick-assist", quick_sc, cfg.hotkeys.quick.clone()),
                ("dictate", dictate_sc, cfg.hotkeys.dictate.clone()),
            ] {
                if let Some(sc) = sc {
                    if let Err(e) = app.global_shortcut().register(sc) {
                        let state = app.state::<AppState>();
                        if label == "dictate" {
                            *state.dictation_hotkey.lock().unwrap() = Err(e.to_string());
                        }
                        state.hotkey_warnings.lock().unwrap().push(format!(
                            "{label} hotkey {text} could not be registered: {e}"
                        ));
                    }
                }
            }
            // The dashboard's searches, titles and cached pages used to stay
            // in the web view's profile, which the card shares and keeps
            // nothing in.
            if let Some(card) = app.get_webview_window("main") {
                let _ = card.clear_all_browsing_data();
            }
            // Built now, hidden, so a dictation never waits on a webview.
            // Without it dictation still pastes, so it is no reason to stop.
            if let Err(e) = pill::build(app.handle(), &cfg.overlay.theme) {
                let warning = format!(
                    "The dictation pill could not be made ({e}). Dictation still pastes, \
                     without showing what it is doing."
                );
                let state = app.state::<AppState>();
                state.hotkey_warnings.lock().unwrap().push(warning);
            }
            // On unless switched off: watch for a call app on the microphone
            // and offer to record. Before the screen-share switch, which
            // covers its window.
            let mut offers_calls = false;
            if cfg.overlay.offer_to_record_calls {
                match calls::switch(app.handle(), true, false) {
                    Ok(()) => offers_calls = true,
                    Err(e) => {
                        let state = app.state::<AppState>();
                        state.hotkey_warnings.lock().unwrap().push(format!(
                            "Offering to record calls could not be turned on: {e}."
                        ));
                    }
                }
            }
            // Opt-in: keep the card out of screen shares and recordings. After
            // the pill, which it covers too.
            let mut hidden_from_share = false;
            if cfg.overlay.hide_from_screen_share {
                match hide_from_screen_share(app.handle(), true) {
                    Ok(()) => hidden_from_share = true,
                    Err(e) => {
                        let state = app.state::<AppState>();
                        state.hotkey_warnings.lock().unwrap().push(e);
                    }
                }
            }

            // The overlay starts hidden, and the warnings render inside it.
            let hotkeys_ok = app
                .state::<AppState>()
                .hotkey_warnings
                .lock()
                .unwrap()
                .is_empty();
            if !hotkeys_ok {
                summon(app.handle(), false);
            }

            // Tray: the persistent entry point. The tick says what the card
            // is doing now, so it starts from what actually took.
            let hide_item =
                CheckMenuItemBuilder::with_id("hide-from-share", "Hide copilot from screen shares")
                    .checked(hidden_from_share)
                    .build(app)?;
            let autostart_item =
                CheckMenuItemBuilder::with_id("start-with-windows", "Start with Windows")
                    .checked(autostart::is_on())
                    .build(app)?;
            let offer_item = CheckMenuItemBuilder::with_id("offer-calls", "Offer to record calls")
                .checked(offers_calls)
                .build(app)?;
            let menu = MenuBuilder::new(app)
                .text("start", "Start recording")
                .text("stop", "Stop recording")
                .separator()
                .text("dashboard", "Open dashboard")
                .text("summon", "Summon copilot")
                .text("dictation-setup", "Dictation setup")
                .text("copy-dictation", "Copy last dictation")
                .item(&hide_item)
                .item(&autostart_item)
                .item(&offer_item)
                .separator()
                .text("check-updates", "Check for updates")
                .text("quit", "Quit overlay")
                .build()?;
            TrayIconBuilder::with_id("main")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("Auricle Copilot")
                .menu(&menu)
                .on_menu_event(move |app, event| match event.id().as_ref() {
                    "hide-from-share" => toggle_hide_from_share(app, &hide_item),
                    "start-with-windows" => toggle_start_with_windows(app, &autostart_item),
                    "offer-calls" => {
                        let hidden = hide_item.is_checked().unwrap_or(false);
                        toggle_offer_calls(app, &offer_item, hidden);
                    }
                    "start" => tray_action(app.clone(), "start"),
                    "stop" => tray_action(app.clone(), "stop"),
                    "dashboard" => open_dashboard(app.clone()),
                    "summon" => summon(app, false),
                    "dictation-setup" => {
                        summon(app, false);
                        let _ = app.emit("dictation-setup", ());
                    }
                    "copy-dictation" => copy_last_dictation(app.clone()),
                    "check-updates" => {
                        tauri::async_runtime::spawn(check_for_updates(app.clone(), true));
                    }
                    "quit" => {
                        tauri::async_runtime::spawn(quit(app.clone()));
                    }
                    _ => {}
                })
                .build(app)?;

            // Attach to a running engine or spawn one, then keep it alive
            // (managed child; not lifetime-tied — an overlay crash must
            // never kill a recording).
            tauri::async_runtime::spawn(watch_engine(app.handle().clone()));

            let state = app.state::<AppState>();
            let driver = dictation::Driver {
                app: app.handle().clone(),
                mode: cfg.dictation.mode,
                hotkey: cfg.hotkeys.dictate.clone(),
                http: state.http.clone(),
                base: state.base_url().to_string(),
                esc: esc_sc,
                last_text: state.last_dictation.clone(),
            };
            tauri::async_runtime::spawn(dictation::run(driver, dictation_rx, dictation_tx));

            // Silent update check on launch: nudge (never auto-install) if a
            // newer signed release is waiting.
            let update_handle = app.handle().clone();
            tauri::async_runtime::spawn(check_for_updates(update_handle, false));

            // Launching the app shows the dashboard (it waits for the
            // engine spawned above to answer /health). The copilot overlay
            // stays hotkey-summoned — a tray-only launch looked like
            // nothing happened. A launch by Windows at sign-in is the
            // exception: nobody asked for a window, so it stays in the tray.
            if !std::env::args().any(|arg| arg == autostart::FLAG) {
                open_dashboard(app.handle().clone());
            }
            Ok(())
        })
        .on_window_event(|window, event| match event {
            // Both windows live under the tray, so close means hide: the
            // frameless overlay still gets close requests (Alt+F4), and
            // closing the dashboard must not quit the resident app.
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window.hide();
            }
            // Overlay only — click-through when idle, interactive when
            // focused: losing focus makes the visible overlay a
            // bystander; the summon hotkey (or alt-tab) makes it
            // interactive again.
            //
            // Focused(false) ALSO fires when focus merely moves into the
            // WebView2 child (the ask input autofocuses on summon) — the
            // overlay is still the foreground window then, and going
            // click-through would kill every mouse target (the × button)
            // while the caret blinks in the input. Keep the window
            // interactive while the OS foreground window is still us.
            tauri::WindowEvent::Focused(focused) if window.label() == "main" => {
                let interactive = *focused || foreground_is_window(window);
                let _ = window.set_ignore_cursor_events(!interactive);
            }
            _ => {}
        })
        // A window can call one only if permissions/commands.toml names it in
        // a permission that the window's capability lists.
        .invoke_handler(tauri::generate_handler![
            ask_stream,
            get_health,
            get_init,
            hide_overlay,
            resize_overlay,
            dictation_check,
            offer_answer
        ])
        .build(tauri::generate_context!())
        .expect("error while running the overlay");

    // Every exit of ours goes through ExitRequested. An Exit without one can
    // only be WM_ENDSESSION, which the event loop reports this way right
    // before it ends the process.
    let mut exit_requested = false;
    app.run(move |app, event| match event {
        tauri::RunEvent::ExitRequested { .. } => exit_requested = true,
        tauri::RunEvent::Exit => {
            // Dictated text still on offer would go with this process.
            dictate::flush();
            if !exit_requested {
                on_session_end(app);
            }
        }
        _ => {}
    });
}

#[cfg(test)]
mod install_scope_tests {
    use super::*;

    #[test]
    fn a_copy_under_program_files_updates_for_all_users() {
        let program_files = [
            PathBuf::from(r"C:\Program Files"),
            PathBuf::from(r"C:\Program Files (x86)"),
        ];
        let all_users =
            |exe: &str| installed_for_all_users(std::path::Path::new(exe), &program_files);
        assert!(all_users(
            r"C:\Program Files\Auricle Copilot\auricle-overlay.exe"
        ));
        assert!(all_users(
            r"c:\PROGRAM FILES\Auricle Copilot\auricle-overlay.exe"
        ));
        assert!(!all_users(
            r"C:\Users\a b\AppData\Local\Programs\Auricle Copilot\auricle-overlay.exe"
        ));
        // A sibling whose name only starts the same is not inside it.
        assert!(!all_users(
            r"C:\Program Files Extra\Auricle\auricle-overlay.exe"
        ));
        assert!(!installed_for_all_users(
            std::path::Path::new(r"C:\Program Files\x.exe"),
            &[PathBuf::new()]
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::tests::{
        closed_port, engine_process, fake_engine, record_pid, temp_dir, IDLE, OUR_PID, RECORDING,
        RECORDING_OURS,
    };
    use engine::{Owned, QuitStep};

    fn ours(_: &engine::Probe) -> Owned {
        Owned::Alive
    }

    #[test]
    fn a_window_inside_the_work_area_stays_put() {
        let moved = keep_on_screen((100, 200), (420, 300), (0, 0), (1920, 1040));
        assert_eq!(moved, (100, 200));
    }

    #[test]
    fn growth_past_the_bottom_edge_pushes_the_window_back_up() {
        let moved = keep_on_screen((1000, 900), (420, 300), (0, 0), (1920, 1040));
        assert_eq!(moved, (1000, 740));
    }

    #[test]
    fn a_second_monitor_left_of_the_primary_is_respected() {
        let moved = keep_on_screen((-2000, 100), (420, 300), (-1920, 0), (1920, 1040));
        assert_eq!(moved, (-1920, 100));
    }

    #[test]
    fn a_window_too_big_for_the_area_keeps_its_top_left_on_screen() {
        let moved = keep_on_screen((50, 50), (420, 900), (0, 0), (1920, 720));
        assert_eq!(moved, (50, 0));
    }

    #[tokio::test]
    async fn stopping_on_quit_stops_the_active_recording() {
        let engine = fake_engine(RECORDING, 202, false);
        let http = reqwest::Client::new();
        let dir = temp_dir("stop-rec");
        stop_recording(&http, &engine.base, &dir).await.unwrap();
        let posts = engine.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert!(
            posts[0].starts_with("POST /api/v1/sessions/s1/stop"),
            "{posts:?}"
        );
    }

    #[tokio::test]
    async fn stopping_on_quit_leaves_an_idle_engine_alone() {
        let engine = fake_engine(IDLE, 202, false);
        let http = reqwest::Client::new();
        let dir = temp_dir("stop-idle");
        stop_recording(&http, &engine.base, &dir).await.unwrap();
        assert!(engine.posts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn stopping_on_quit_is_fine_with_no_engine_at_all() {
        let http = reqwest::Client::new();
        let dir = temp_dir("stop-down");
        assert_eq!(stop_recording(&http, &closed_port(), &dir).await, Ok(()));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn quit_treats_our_engine_that_will_not_answer_as_possibly_recording() {
        let http = reqwest::Client::new();
        let dir = temp_dir("quit-silent");
        let mut child = engine_process(&dir);
        record_pid(&dir, child.id());
        let (guard, port) = (Mutex::default(), closed_port());

        let first = quit_step(&http, &port, &dir, &guard).await;
        let second = quit_step(&http, &port, &dir, &guard).await;
        // Gone silent between the confirm and the stop.
        let stopped = stop_recording(&http, &port, &dir).await;

        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!((first, second), (QuitStep::WarnSilent, QuitStep::Exit));
        assert!(stopped.unwrap_err().contains("not answering"));
    }

    /// An engine whose /health says a dictation runs for the first `polls`
    /// reads.
    fn dictating_engine(polls: usize) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for (n, mut s) in listener.incoming().flatten().enumerate() {
                let _ = s.read(&mut [0u8; 2048]);
                let body = json!({
                    "status": "ok", "version": "0.3.0", "state": "idle", "dictating": n < polls,
                })
                .to_string();
                let _ = s.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
        });
        base
    }

    #[tokio::test]
    async fn quitting_ends_a_dictation_and_waits_for_the_mic_to_close() {
        let http = reqwest::Client::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let base = dictating_engine(3);
        end_dictation(&http, &base, &tx).await;
        assert_eq!(rx.try_recv(), Ok(dictation::Input::Escape));
        let after = engine::probe(&http, &base).await;
        assert!(
            matches!(&after, engine::Probe::Engine(h) if h["dictating"] == false),
            "{after:?}"
        );

        // An engine that never lets go can't hold the exit up for long.
        let started = Instant::now();
        end_dictation(&http, &dictating_engine(usize::MAX), &tx).await;
        assert!(started.elapsed() < DICTATION_END_WAIT * 3);
    }

    #[tokio::test]
    async fn quitting_ends_a_dictation_of_an_engine_too_busy_to_answer() {
        let http = reqwest::Client::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        // Takes the connection and never gets to it.
        let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", busy.local_addr().unwrap());
        let started = Instant::now();
        end_dictation(&http, &base, &tx).await;
        assert_eq!(rx.try_recv(), Ok(dictation::Input::Escape));
        // The cancel is lost if this process is gone before it is read.
        assert!(started.elapsed() >= DICTATION_END_WAIT);
        assert!(started.elapsed() < DICTATION_END_WAIT * 3);
    }

    #[tokio::test]
    async fn quitting_without_a_dictation_changes_nothing_and_does_not_wait() {
        let mut idle = dictation::Dictation::new(config::DictationMode::Toggle);
        assert_eq!(idle.on(dictation::Input::Escape), []);

        let http = reqwest::Client::new();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let started = Instant::now();
        end_dictation(&http, &dictating_engine(0), &tx).await;
        // An engine from before `dictating` was reported.
        let old = fake_engine(IDLE, 202, false);
        end_dictation(&http, &old.base, &tx).await;
        assert!(old.posts.lock().unwrap().is_empty());
        assert!(started.elapsed() < DICTATION_END_WAIT);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn no_recording_is_started_through_another_accounts_program() {
        let http = reqwest::Client::new();
        let not_ours = listener::tests::NOT_OURS;
        for action in ["start", "stop"] {
            let err = run_tray_action(&http, not_ours, action).await.unwrap_err();
            assert!(err.contains("Another account's program"), "{err}");
        }
        let err = dictation::start(&http, not_ours).await.unwrap_err();
        assert!(err.contains("Another account's program"), "{err}");
        let err = dictation::stop(&http, not_ours, None).await.unwrap_err();
        let dictation::EndError::Failed(why) = err else {
            panic!("{err:?}");
        };
        assert!(why.contains("Another account's program"), "{why}");
    }

    #[test]
    fn only_the_dashboards_own_https_links_open_in_the_browser() {
        let opens = |url: &str| opens_in_browser(&url.parse().unwrap());
        assert!(opens("https://github.com/ManeeshJupalle/Auricle/issues"));
        assert!(opens("https://chatgpt.com/settings/usage"));
        assert!(opens("https://auth.openai.com/oauth/authorize?state=1"));
        for url in [
            "http://github.com/",
            "https://github.com.example.net/",
            "https://github.com@example.net/",
            "https://example.net/?https://github.com",
            "file:///C:/Windows/System32/calc.exe",
            "ms-settings:privacy",
            "http://127.0.0.1:4820/",
        ] {
            assert!(!opens(url), "{url}");
        }
    }

    #[tokio::test]
    async fn quit_leaves_a_recording_it_does_not_own_running_however_often_it_is_pressed() {
        let engine = fake_engine(RECORDING, 202, false);
        let http = reqwest::Client::new();
        let dir = temp_dir("quit-foreign");
        let guard = Mutex::default();
        for _ in 0..3 {
            let step = quit_step(&http, &engine.base, &dir, &guard).await;
            assert_eq!(step, QuitStep::Exit);
        }
        assert!(engine.posts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn quit_goes_by_the_engine_answering_not_a_stale_record() {
        let engine = fake_engine(RECORDING_OURS, 202, false);
        let http = reqwest::Client::new();
        let dir = temp_dir("quit-stale");
        record_pid(&dir, 7);
        let guard = Mutex::default();
        let step = quit_step(&http, &engine.base, &dir, &guard).await;
        assert_eq!(step, QuitStep::Exit);
    }

    #[tokio::test]
    async fn quit_warns_before_it_stops_a_recording_of_ours() {
        let engine = fake_engine(RECORDING_OURS, 202, false);
        let http = reqwest::Client::new();
        let dir = temp_dir("quit-ours");
        record_pid(&dir, OUR_PID);
        let guard = Mutex::default();

        let first = quit_step(&http, &engine.base, &dir, &guard).await;
        assert_eq!(first, QuitStep::Warn);
        assert!(engine.posts.lock().unwrap().is_empty());

        let second = quit_step(&http, &engine.base, &dir, &guard).await;
        assert_eq!(second, QuitStep::StopThenExit);
    }

    #[tokio::test]
    async fn quit_just_exits_when_nothing_answers() {
        let http = reqwest::Client::new();
        let dir = temp_dir("quit-down");
        let guard = Mutex::default();
        let step = quit_step(&http, &closed_port(), &dir, &guard).await;
        assert_eq!(step, QuitStep::Exit);
    }

    #[tokio::test]
    async fn a_session_end_stops_the_engine_and_waits_for_it_to_go() {
        let engine = fake_engine(RECORDING, 202, true);
        let http = reqwest::Client::new();

        stop_engine_for_session_end(&http, &engine.base, Duration::from_secs(10), ours).await;

        let after = engine::probe(&http, &engine.base).await;
        assert_eq!(after, engine::Probe::Down);
        let posts = engine.posts.lock().unwrap();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert!(posts[0].starts_with("POST /api/v1/shutdown"), "{posts:?}");
    }

    #[tokio::test]
    async fn a_session_end_never_outlasts_its_budget() {
        // Takes the request and keeps answering /health: it never exits.
        let engine = fake_engine(RECORDING, 202, false);
        let http = reqwest::Client::new();
        let budget = Duration::from_millis(300);

        let started = Instant::now();
        stop_engine_for_session_end(&http, &engine.base, budget, ours).await;

        assert!(started.elapsed() < budget * 4, "{:?}", started.elapsed());
        assert_eq!(engine.posts.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_session_end_does_not_wait_on_an_engine_that_refuses() {
        let engine = fake_engine(IDLE, 500, false);
        let http = reqwest::Client::new();

        let started = Instant::now();
        stop_engine_for_session_end(&http, &engine.base, Duration::from_secs(10), ours).await;

        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_session_end_is_fine_with_no_engine_at_all() {
        let http = reqwest::Client::new();
        let started = Instant::now();
        stop_engine_for_session_end(&http, &closed_port(), Duration::from_secs(10), ours).await;
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_session_end_only_stops_an_engine_confirmed_ours() {
        let http = reqwest::Client::new();
        for owned in [Owned::No, Owned::Dead] {
            let engine = fake_engine(RECORDING, 202, true);
            stop_engine_for_session_end(&http, &engine.base, Duration::from_secs(10), move |_| {
                owned
            })
            .await;
            assert!(engine.posts.lock().unwrap().is_empty(), "{owned:?}");
        }
    }

    #[tokio::test]
    async fn a_session_end_leaves_alone_an_engine_a_stale_record_does_not_name() {
        let engine = fake_engine(RECORDING_OURS, 202, true);
        let http = reqwest::Client::new();
        let dir = temp_dir("end-stale");
        record_pid(&dir, 7);

        stop_engine_for_session_end(&http, &engine.base, Duration::from_secs(10), move |probe| {
            engine::owner(&dir, probe)
        })
        .await;

        assert!(engine.posts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_slow_ownership_check_cannot_outlast_the_session_end_budget() {
        let engine = fake_engine(RECORDING, 202, true);
        let http = reqwest::Client::new();
        let budget = Duration::from_millis(300);

        let started = Instant::now();
        stop_engine_for_session_end(&http, &engine.base, budget, |_| {
            std::thread::sleep(Duration::from_secs(10));
            Owned::Alive
        })
        .await;

        assert!(started.elapsed() < budget * 4, "{:?}", started.elapsed());
        assert!(engine.posts.lock().unwrap().is_empty());
    }
}
