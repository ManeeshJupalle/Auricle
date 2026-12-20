//! The offer to record a call: a small always-on-top window with two
//! buttons. Like the dictation pill it must not take focus, least of all
//! from a call being joined, so it is built non-focusable and shown the
//! pill's way. Unlike the pill it takes clicks. It is built the first time
//! the tray's switch is on, and hidden from then on when not in use.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde::Serialize;
use tauri::{Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindowBuilder};

use crate::config::Corner;
use crate::pill::{os, show_checked, Screen};
use crate::AppState;

pub(crate) const LABEL: &str = "offer";
const WIDTH: f64 = 372.0;
const HEIGHT: f64 = 116.0;
const MARGIN: f64 = 12.0;
/// How long the word that it is recording stays up.
const DONE_FOR: Duration = Duration::from_secs(3);

/// What the offer's page renders.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct View {
    /// Only `asking` has buttons.
    pub kind: &'static str,
    pub text: String,
    pub hint: String,
}

/// The question, naming the call app that brought it up.
pub fn asking(app: &str) -> View {
    View {
        kind: "asking",
        text: "Record this call?".to_string(),
        hint: format!("{app} is using the microphone."),
    }
}

pub fn starting() -> View {
    View {
        kind: "starting",
        text: "Starting the recording…".to_string(),
        hint: String::new(),
    }
}

pub fn recording() -> View {
    View {
        kind: "recording",
        text: "Recording.".to_string(),
        hint: "Stop it from the tray icon or the dashboard.".to_string(),
    }
}

/// A view as the page gets it, with the theme to draw it in.
#[derive(Clone, Serialize)]
struct Page<'a> {
    #[serde(flatten)]
    view: &'a View,
    theme: &'a str,
}

/// The offer's own state, managed by the app.
#[derive(Default)]
pub struct OfferState {
    /// Bumped by every show or hide, so a timed hide knows it is stale.
    generation: AtomicU64,
    shown: AtomicBool,
}

/// Build the offer's window, hidden, unless it is already there.
/// `hidden_from_share` says whether Auricle's windows are being kept out of
/// screen shares; an offer that can't be is not built, since it would ask
/// its question in front of the call.
pub fn build(app: &tauri::AppHandle, hidden_from_share: bool) -> Result<(), String> {
    if app.get_webview_window(LABEL).is_some() {
        return Ok(());
    }
    let win = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("offer.html".into()))
        .title("Auricle call offer")
        .inner_size(WIDTH, HEIGHT)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focusable(false)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|e| format!("its window could not be made ({e})"))?;
    if hidden_from_share {
        if let Err(e) = crate::set_capture_excluded(&win, true) {
            let _ = win.destroy();
            return Err(format!(
                "its window could not be kept out of screen shares ({e})"
            ));
        }
    }
    Ok(())
}

/// Show the offer, or change what it says.
pub fn show(app: &tauri::AppHandle, view: View) {
    let Some(win) = app.get_webview_window(LABEL) else {
        return;
    };
    let state = app.state::<OfferState>();
    let generation = state.generation.fetch_add(1, Ordering::SeqCst) + 1;
    let page = Page {
        view: &view,
        theme: &app.state::<AppState>().cfg.overlay.theme,
    };
    let _ = app.emit_to(LABEL, "offer", page);
    if !state.shown.swap(true, Ordering::SeqCst) {
        place(app, &win);
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let Some(offer) = window_handle(&handle) else {
                return;
            };
            if !show_checked(&os::Os, offer) {
                handle
                    .state::<OfferState>()
                    .shown
                    .store(false, Ordering::SeqCst);
                eprintln!("the call offer took focus when shown, so it was hidden");
            }
        });
    }
    if view.kind == "recording" {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(DONE_FOR).await;
            if app.state::<OfferState>().generation.load(Ordering::SeqCst) == generation {
                hide(&app);
            }
        });
    }
}

pub fn hide(app: &tauri::AppHandle) {
    let state = app.state::<OfferState>();
    state.generation.fetch_add(1, Ordering::SeqCst);
    if !state.shown.swap(false, Ordering::SeqCst) {
        return;
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(offer) = window_handle(&handle) {
            os::Os.hide(offer);
        }
    });
}

#[cfg(windows)]
fn window_handle(app: &tauri::AppHandle) -> Option<isize> {
    let win = app.get_webview_window(LABEL)?;
    win.hwnd().ok().map(|h| h.0 as isize)
}

#[cfg(not(windows))]
fn window_handle(_: &tauri::AppHandle) -> Option<isize> {
    None
}

/// Where the offer goes on a work area (x, y, width, height): the corner
/// the copilot card docks to.
fn spot(work: (i32, i32, i32, i32), size: (i32, i32), margin: i32, corner: Corner) -> (i32, i32) {
    let (x, y, w, h) = work;
    let left = match corner {
        Corner::TopLeft | Corner::BottomLeft => x + margin,
        Corner::TopRight | Corner::BottomRight => x + w - size.0 - margin,
    };
    let top = match corner {
        Corner::TopLeft | Corner::TopRight => y + margin,
        Corner::BottomLeft | Corner::BottomRight => y + h - size.1 - margin,
    };
    (left, top)
}

/// Move the offer onto the monitor of the window in front, which at the
/// start of a call is most likely the call.
fn place(app: &tauri::AppHandle, win: &tauri::WebviewWindow) {
    let (centre, _) = os::focus_hint();
    let monitor = centre
        .and_then(|(x, y)| app.monitor_from_point(x as f64, y as f64).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else {
        return;
    };
    let scale = monitor.scale_factor();
    let work = monitor.work_area();
    let (x, y) = spot(
        (
            work.position.x,
            work.position.y,
            work.size.width as i32,
            work.size.height as i32,
        ),
        ((WIDTH * scale) as i32, (HEIGHT * scale) as i32),
        (MARGIN * scale) as i32,
        app.state::<AppState>().cfg.overlay.corner,
    );
    let _ = win.set_position(PhysicalPosition::new(x, y));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offer_sits_in_the_cards_corner() {
        let work = (0, 0, 1920, 1040);
        let size = (372, 116);
        assert_eq!(spot(work, size, 12, Corner::BottomRight), (1536, 912));
        assert_eq!(spot(work, size, 12, Corner::TopLeft), (12, 12));
        // A second monitor to the left, with the taskbar on top.
        let left = (-1280, 40, 1280, 984);
        assert_eq!(spot(left, size, 12, Corner::TopRight), (-384, 52));
        assert_eq!(spot(left, size, 12, Corner::BottomLeft), (-1268, 896));
    }

    #[test]
    fn the_question_says_why_it_is_being_asked() {
        let view = asking("Zoom");
        assert_eq!(view.kind, "asking");
        assert_eq!(view.text, "Record this call?");
        assert_eq!(view.hint, "Zoom is using the microphone.");
    }
}
