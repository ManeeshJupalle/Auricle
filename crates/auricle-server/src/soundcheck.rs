//! POST /api/v1/sound-check: how loud the microphone and the system audio
//! are right now, for setup. Samples are measured and dropped. Nothing is
//! kept, transcribed or sent anywhere, and no session exists.
//!
//! The devices are open only while the response is being read, so closing
//! the page closes them.

use std::time::{Duration, Instant};

use auricle_capture::{start_loopback, start_mic, CaptureConsumer, CaptureHandle};
use auricle_core::{AudioConfig, Result};
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use tokio::sync::mpsc::{self, error::TrySendError};

use crate::api::{internal, off_runtime, AppState};
use crate::store::Store;

/// How long one check may hold the devices. The stream ending with its
/// reader covers a closed page; this covers one left open.
const LIMIT: Duration = Duration::from_secs(60);
/// The pace of a session's `vu` events.
const TICK: Duration = Duration::from_millis(100);

#[derive(Default, serde::Deserialize)]
pub(crate) struct SoundCheckParams {
    mic_device: Option<String>,
    loopback_device: Option<String>,
}

/// The body (`{"mic_device": "...", "loopback_device": "..."}`) is optional.
/// A POST, so the origin check keeps another site from opening the
/// microphone: a GET from an `<img>` carries no Origin to check.
pub(crate) async fn sound_check(
    State(state): State<AppState>,
    body: Option<Json<SoundCheckParams>>,
) -> Response {
    let params = body.map(|Json(params)| params).unwrap_or_default();
    let engine = state.engine.clone();
    let chosen = off_runtime(move || devices(&engine.store(), &engine.config().audio, params));
    let (mic, loopback) = match chosen.await {
        Ok(chosen) => chosen,
        Err(e) => return internal(e.to_string()),
    };
    let (tx, rx) = mpsc::channel(8);
    std::thread::spawn(move || run(&mic, &loopback, &tx));
    let frames = futures_util::stream::unfold(rx, |mut rx| async move {
        let frame: Value = rx.recv().await?;
        let event = Event::default().data(frame.to_string());
        Some((Ok::<_, std::convert::Infallible>(event), rx))
    });
    Sse::new(frames).into_response()
}

/// The devices a recording would open: the ones asked for, else the saved
/// settings, else the config file.
fn devices(
    store: &Store,
    audio: &AudioConfig,
    params: SoundCheckParams,
) -> Result<(String, String)> {
    let settings = store.all_settings()?;
    let saved = |key: &str| {
        settings
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    Ok((
        params
            .mic_device
            .or_else(|| saved("mic_device"))
            .unwrap_or_else(|| audio.mic_device.clone()),
        params
            .loopback_device
            .or_else(|| saved("loopback_device"))
            .unwrap_or_else(|| audio.loopback_device.clone()),
    ))
}

/// Open both sides, say what opened, then report levels. A device that
/// won't open is said and not replaced by the default, unlike at the start of
/// a recording: the check is there to show which choice works.
fn run(mic: &str, loopback: &str, tx: &mpsc::Sender<Value>) {
    let mic = start_mic(mic);
    let loopback = start_loopback(loopback);
    let opened = json!({
        "type": "opened",
        "mic": opened(&mic),
        "loopback": opened(&loopback),
    });
    if tx.blocking_send(opened).is_err() {
        return;
    }
    // Dropping a stream closes its device, so both live to the end of this.
    let (_mic_stream, mic) = mic.ok().unzip();
    let (_loopback_stream, loopback) = loopback.ok().unzip();
    if mic.is_some() || loopback.is_some() {
        measure(mic, loopback, tx, LIMIT);
    }
}

fn opened(side: &Result<(CaptureHandle, CaptureConsumer)>) -> Value {
    match side {
        Ok((stream, _)) => json!({"device": stream.device_name}),
        Err(e) => json!({"error": e.to_string()}),
    }
}

/// Send each open side's RMS every `TICK`, until `limit` passes or nobody is
/// reading. A side that isn't open is `null`.
fn measure(
    mut mic: Option<CaptureConsumer>,
    mut loopback: Option<CaptureConsumer>,
    tx: &mpsc::Sender<Value>,
    limit: Duration,
) {
    let started = Instant::now();
    let mut samples = Vec::new();
    while started.elapsed() < limit {
        std::thread::sleep(TICK);
        let levels = json!({
            "type": "levels",
            "mic": mic.as_mut().map(|side| rms(side, &mut samples)),
            "loopback": loopback.as_mut().map(|side| rms(side, &mut samples)),
        });
        match tx.try_send(levels) {
            // A reader that has fallen behind misses this one.
            Ok(()) | Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Closed(_)) => return,
        }
    }
}

/// The RMS of what arrived since the last call. 0 when nothing did, which is
/// what a loopback device delivers while nothing is playing.
fn rms(side: &mut CaptureConsumer, samples: &mut Vec<f32>) -> f32 {
    samples.clear();
    auricle_capture::drain_into(&mut side.consumer, samples);
    if samples.is_empty() {
        return 0.0;
    }
    let squares: f64 = samples.iter().map(|s| f64::from(*s).powi(2)).sum();
    (squares / samples.len() as f64).sqrt() as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use auricle_core::ChannelId;

    fn side(channel: ChannelId) -> (rtrb::Producer<f32>, CaptureConsumer) {
        let (producer, consumer) = rtrb::RingBuffer::new(1 << 12);
        let capture = CaptureConsumer {
            channel,
            consumer,
            dropped: Default::default(),
            native_rate_hz: 48_000,
        };
        (producer, capture)
    }

    fn store(name: &str) -> Store {
        let dir =
            std::env::temp_dir().join(format!("auricle-soundcheck-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Store::open(&dir.join("auricle.db")).unwrap()
    }

    #[test]
    fn each_open_side_reports_how_loud_it_is() {
        let (mut mic_ring, mic) = side(ChannelId::Mic);
        let (_loopback_ring, loopback) = side(ChannelId::Loopback);
        for _ in 0..480 {
            mic_ring.push(0.5).unwrap();
        }
        let (tx, mut rx) = mpsc::channel(8);
        let check = std::thread::spawn(move || {
            measure(Some(mic), Some(loopback), &tx, Duration::from_secs(30));
        });

        let levels = rx.blocking_recv().unwrap();
        assert_eq!(levels["type"], "levels");
        assert_eq!(levels["mic"], 0.5);
        // Nothing playing: an open loopback device delivers no samples.
        assert_eq!(levels["loopback"], 0.0);

        // Nobody reading ends it, long before its limit.
        drop(rx);
        check.join().unwrap();
    }

    #[test]
    fn a_side_that_did_not_open_has_no_level() {
        let (_ring, loopback) = side(ChannelId::Loopback);
        let (tx, mut rx) = mpsc::channel(8);
        let check = std::thread::spawn(move || {
            measure(None, Some(loopback), &tx, Duration::from_secs(30));
        });
        let levels = rx.blocking_recv().unwrap();
        assert!(levels["mic"].is_null(), "{levels}");
        assert_eq!(levels["loopback"], 0.0);
        drop(rx);
        check.join().unwrap();
    }

    #[test]
    fn a_check_left_open_ends_at_its_limit() {
        let (_ring, mic) = side(ChannelId::Mic);
        let (tx, mut rx) = mpsc::channel(8);
        measure(Some(mic), None, &tx, TICK * 2);
        drop(tx);
        let mut frames = 0;
        while rx.blocking_recv().is_some() {
            frames += 1;
        }
        assert!((1..=2).contains(&frames), "{frames} frames");
    }

    #[test]
    fn the_devices_are_the_ones_a_recording_would_open() {
        let store = store("devices");
        let audio = AudioConfig {
            mic_device: "Config mic".to_string(),
            loopback_device: "Config speakers".to_string(),
            ..Default::default()
        };
        let chosen = |mic: Option<&str>| {
            let params = SoundCheckParams {
                mic_device: mic.map(str::to_string),
                loopback_device: None,
            };
            devices(&store, &audio, params).unwrap()
        };
        let pair = |mic: &str, loopback: &str| (mic.to_string(), loopback.to_string());

        assert_eq!(chosen(None), pair("Config mic", "Config speakers"));
        store
            .set_setting("mic_device", &json!("Saved mic"))
            .unwrap();
        assert_eq!(chosen(None), pair("Saved mic", "Config speakers"));
        assert_eq!(chosen(Some("Headset")), pair("Headset", "Config speakers"));
    }
}
