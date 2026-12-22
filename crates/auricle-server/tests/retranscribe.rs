//! Transcribing a saved meeting again: the transcript on record is replaced
//! only by a complete new one, nothing is shed on the way, and a meeting that
//! starts takes the run's place. The provider is a fake with a small queue
//! that sheds when full, as the real ones do; the audio is the fixture WAV.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use auricle_core::{AudioChunk, ChannelId, Config, Result, Segment, SttEvent};
use auricle_server::{
    build_router, AudioSource, Engine, EngineOptions, RetranscribeError, RetranscribeParams,
    StartParams, WsEvent,
};
use auricle_stt::{SessionCfg, SttKind, SttProvider, SttSession};
use tokio::sync::{broadcast, mpsc, Notify};

const DEADLINE: Duration = Duration::from_secs(30);
/// Where the fake's queue sheds. The real one sheds at eight.
const CAP: usize = 3;

// ---------- fake provider: a queue that sheds, and a worker with a pace ----------

struct Script {
    kind: SttKind,
    /// How long the worker takes over each chunk.
    pace: Duration,
    /// The chunk, counted from 0 across sessions, that gets an error for text.
    fail_at: Option<usize>,
    /// Every chunk comes back with no text.
    silent: bool,
    /// While set, workers wait before each chunk.
    hold: AtomicBool,
    fed: AtomicUsize,
    shed: AtomicUsize,
    done: AtomicUsize,
    /// The most a session ever held at once, the chunk in hand included.
    most_held: AtomicUsize,
}

fn script() -> Script {
    Script {
        kind: SttKind::Local,
        pace: Duration::ZERO,
        fail_at: None,
        silent: false,
        hold: false.into(),
        fed: 0.into(),
        shed: 0.into(),
        done: 0.into(),
        most_held: 0.into(),
    }
}

struct FakeProvider(Arc<Script>);

#[derive(Default)]
struct Shared {
    queue: Mutex<VecDeque<AudioChunk>>,
    in_hand: AtomicBool,
    closed: AtomicBool,
    wake: Notify,
}

struct FakeSession {
    script: Arc<Script>,
    shared: Arc<Shared>,
    rx: mpsc::UnboundedReceiver<SttEvent>,
    worker: Option<tokio::task::JoinHandle<()>>,
}

#[async_trait]
impl SttProvider for FakeProvider {
    fn id(&self) -> &'static str {
        "fake"
    }
    fn kind(&self) -> SttKind {
        self.0.kind
    }
    async fn start_session(&self, _cfg: &SessionCfg) -> Result<Box<dyn SttSession>> {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::unbounded_channel();
        let worker = tokio::spawn(work(self.0.clone(), shared.clone(), tx));
        Ok(Box::new(FakeSession {
            script: self.0.clone(),
            shared,
            rx,
            worker: Some(worker),
        }))
    }
}

async fn work(script: Arc<Script>, shared: Arc<Shared>, tx: mpsc::UnboundedSender<SttEvent>) {
    loop {
        let chunk = {
            let mut queue = shared.queue.lock().unwrap();
            let chunk = queue.pop_front();
            shared.in_hand.store(chunk.is_some(), Ordering::SeqCst);
            chunk
        };
        let Some(chunk) = chunk else {
            if shared.closed.load(Ordering::SeqCst) {
                return;
            }
            shared.wake.notified().await;
            continue;
        };
        while script.hold.load(Ordering::SeqCst) && !shared.closed.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(script.pace).await;
        let n = script.done.fetch_add(1, Ordering::SeqCst);
        if script.fail_at == Some(n) {
            let _ = tx.send(SttEvent::Error(format!(
                "piece {n} could not be transcribed"
            )));
        } else if !script.silent {
            let _ = tx.send(SttEvent::Final(Segment {
                channel: chunk.channel,
                t_start_ms: chunk.t_start_ms,
                t_end_ms: chunk.t_end_ms,
                text: format!("{} take {n}", chunk.channel),
            }));
        }
    }
}

#[async_trait]
impl SttSession for FakeSession {
    async fn feed(&mut self, chunk: AudioChunk) -> Result<()> {
        self.script.fed.fetch_add(1, Ordering::SeqCst);
        let mut queue = self.shared.queue.lock().unwrap();
        if queue.len() >= CAP {
            self.script.shed.fetch_add(1, Ordering::SeqCst);
            return Ok(());
        }
        queue.push_back(chunk);
        let held = queue.len() + self.shared.in_hand.load(Ordering::SeqCst) as usize;
        self.script.most_held.fetch_max(held, Ordering::SeqCst);
        self.shared.wake.notify_one();
        Ok(())
    }
    async fn next_event(&mut self) -> Option<SttEvent> {
        self.rx.recv().await
    }
    async fn finish(&mut self) -> Result<Vec<Segment>> {
        self.shared.closed.store(true, Ordering::SeqCst);
        self.shared.wake.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.await;
        }
        Ok(Vec::new())
    }
    fn backlog(&self) -> usize {
        let queue = self.shared.queue.lock().unwrap();
        queue.len() + self.shared.in_hand.load(Ordering::SeqCst) as usize
    }
}

impl Drop for FakeSession {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        self.shared.queue.lock().unwrap().clear();
        self.shared.wake.notify_one();
    }
}

// ---------- helpers ----------

fn engine(name: &str, script: Script) -> (Arc<Engine>, Arc<Script>) {
    let root = std::env::temp_dir().join(format!(
        "auricle-server-retranscribe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let script = Arc::new(script);
    let engine = Engine::new(EngineOptions {
        cfg: Config::default(),
        data_root: root,
        provider_override: Some(Arc::new(FakeProvider(script.clone()))),
    })
    .unwrap();
    (engine, script)
}

fn fixture() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tts_loopback_16k.wav")
}

/// A finished meeting with a transcript from provider "old", and the fixture
/// `repeats` times over on each of `tracks`, in the format the engine keeps.
fn seed(engine: &Engine, id: &str, tracks: &[&str], repeats: usize) {
    let speech: Vec<i16> = hound::WavReader::open(fixture())
        .unwrap()
        .samples::<f32>()
        .map(|s| (s.unwrap() * 32767.0) as i16)
        .collect();
    let dir = engine.data_root().join("sessions").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let mut audio = serde_json::Map::new();
    for track in tracks {
        let path = dir.join(format!("{track}_16k.wav"));
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut wav = hound::WavWriter::create(&path, spec).unwrap();
        for _ in 0..repeats {
            for s in &speech {
                wav.write_sample(*s).unwrap();
            }
        }
        wav.finalize().unwrap();
        audio.insert(track.to_string(), path.to_string_lossy().into());
    }
    let mut meta = serde_json::json!({
        "transcription_stopped": { "channels": ["mic"], "message": "key refused", "at_ms": 900 },
        "dropped": {
            "mic": { "capture_ms": 40, "stt_chunks": 3, "stt_finals": 1 },
            "loopback": { "capture_ms": 0, "stt_chunks": 2, "stt_finals": 2 },
            "bleed_finals": 5,
        },
    });
    if !audio.is_empty() {
        meta["audio"] = audio.into();
    }
    let store = engine.store();
    store
        .create_session(id, "saved", 1_700_000_000, "old", &meta)
        .unwrap();
    // On the far side when only that was recorded: a line whose side has no
    // audio is one that no run may take away.
    let first = match tracks {
        ["loopback"] => ChannelId::Loopback,
        _ => ChannelId::Mic,
    };
    store
        .insert_segment(id, first, "You", 0, 900, "old line one", "old")
        .unwrap();
    store
        .insert_segment(
            id,
            ChannelId::Loopback,
            "Them",
            1_000,
            1_900,
            "old line two",
            "old",
        )
        .unwrap();
    store.end_session(id, 1_700_000_060).unwrap();
}

/// The transcript on record, as (provider, text).
fn lines(engine: &Engine, id: &str) -> Vec<(String, String)> {
    let segments = engine.store().get_segments(id).unwrap();
    segments.into_iter().map(|s| (s.provider, s.text)).collect()
}

fn old_lines() -> Vec<(String, String)> {
    vec![
        ("old".to_string(), "old line one".to_string()),
        ("old".to_string(), "old line two".to_string()),
    ]
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + DEADLINE;
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// How the run ended: (outcome, message, lines).
async fn finished(rx: &mut broadcast::Receiver<WsEvent>) -> (&'static str, Option<String>, usize) {
    tokio::time::timeout(DEADLINE, async {
        loop {
            if let WsEvent::RetranscribeFinished {
                outcome,
                message,
                lines,
                ..
            } = rx.recv().await.unwrap()
            {
                return (outcome, message, lines);
            }
        }
    })
    .await
    .expect("the run did not finish")
}

async fn start(engine: &Arc<Engine>, id: &str) -> std::result::Result<u64, RetranscribeError> {
    let started = engine
        .start_retranscription(id, RetranscribeParams::default())
        .await?;
    assert_eq!(started.stt_provider, "fake");
    Ok(started.total_ms)
}

// ---------- the swap ----------

#[tokio::test]
async fn a_finished_run_replaces_the_transcript_and_its_records() {
    let (engine, script) = engine("replaces", script());
    seed(&engine, "s1", &["mic", "loopback"], 1);
    let mut events = engine.subscribe_important();

    let total_ms = start(&engine, "s1").await.unwrap();
    // Two tracks of the 15 s fixture.
    assert!((29_000..31_000).contains(&total_ms), "{total_ms}");
    let (outcome, message, count) = finished(&mut events).await;

    assert_eq!((outcome, message), ("replaced", None));
    let now = lines(&engine, "s1");
    assert_eq!(now.len(), count);
    assert!(count >= 4, "both tracks were heard: {now:?}");
    assert!(
        now.iter().all(|(provider, _)| provider == "fake"),
        "{now:?}"
    );
    assert_eq!(
        script.fed.load(Ordering::SeqCst),
        script.done.load(Ordering::SeqCst)
    );
    for voice in ["mic", "loopback"] {
        assert!(
            now.iter().any(|(_, text)| text.starts_with(voice)),
            "{voice} in {now:?}"
        );
    }

    let session = engine.store().get_session("s1").unwrap().unwrap();
    assert_eq!(session.stt_provider, "fake");
    assert_eq!(session.meta.get("transcription_stopped"), None);
    // What capture lost is still lost. What the old transcription shed is
    // not this transcript's loss.
    assert_eq!(
        session.meta["dropped"],
        serde_json::json!({ "mic": { "capture_ms": 40, "stt_chunks": 0, "stt_finals": 0 } })
    );
    assert!(session.meta["retranscribed"]["at"].as_i64().unwrap() > 1_700_000_060);
    assert_eq!(engine.retranscription(), None);

    let ledger = engine.store().list_egress(Some("s1"), 10, 0).unwrap();
    assert!(
        ledger
            .iter()
            .any(|row| row.destination == "local" && row.detail.as_deref() == Some("saved audio")),
        "the read is on the ledger"
    );
}

#[tokio::test]
async fn lines_land_at_the_time_they_were_spoken() {
    let (engine, _script) = engine("times", script());
    seed(&engine, "s1", &["loopback"], 2);
    let mut events = engine.subscribe_important();

    start(&engine, "s1").await.unwrap();
    assert_eq!(finished(&mut events).await.0, "replaced");

    let segments = engine.store().get_segments("s1").unwrap();
    let starts: Vec<i64> = segments.iter().map(|s| s.t_start_ms).collect();
    assert!(starts.windows(2).all(|w| w[0] < w[1]), "{starts:?}");
    // The second copy of the fixture starts 15 s in, and so do its lines.
    assert!(starts.iter().any(|t| *t > 15_000), "{starts:?}");
    assert!(segments.iter().all(|s| s.t_end_ms <= 30_100), "{starts:?}");
}

#[tokio::test]
async fn a_slow_provider_sheds_nothing() {
    // Each chunk takes far longer than reading the next one does, so a
    // feeder that did not wait would fill the queue within a few chunks.
    let (engine, script) = engine(
        "slow",
        Script {
            pace: Duration::from_millis(60),
            ..script()
        },
    );
    seed(&engine, "s1", &["loopback"], 4);
    let mut events = engine.subscribe_important();

    start(&engine, "s1").await.unwrap();
    let (outcome, _, count) = finished(&mut events).await;

    assert_eq!(outcome, "replaced");
    assert_eq!(script.shed.load(Ordering::SeqCst), 0);
    let fed = script.fed.load(Ordering::SeqCst);
    assert!(fed >= 12, "a minute of speech is many chunks: {fed}");
    assert_eq!(count, fed, "a line for every chunk");
    assert!(script.most_held.load(Ordering::SeqCst) <= 2);
}

// ---------- what keeps the old transcript ----------

#[tokio::test]
async fn one_piece_that_fails_keeps_the_old_transcript() {
    let (engine, _script) = engine(
        "fails",
        Script {
            fail_at: Some(2),
            ..script()
        },
    );
    seed(&engine, "s1", &["mic", "loopback"], 1);
    let mut events = engine.subscribe_important();

    start(&engine, "s1").await.unwrap();
    let (outcome, message, count) = finished(&mut events).await;

    assert_eq!((outcome, count), ("failed", 0));
    assert_eq!(message.as_deref(), Some("piece 2 could not be transcribed"));
    assert_eq!(lines(&engine, "s1"), old_lines());
    let session = engine.store().get_session("s1").unwrap().unwrap();
    assert_eq!(session.stt_provider, "old");
    assert_eq!(session.meta["dropped"]["bleed_finals"], 5);
    assert_eq!(session.meta.get("retranscribed"), None);
}

#[tokio::test]
async fn silence_does_not_replace_lines() {
    let (engine, _script) = engine(
        "silent",
        Script {
            silent: true,
            ..script()
        },
    );
    seed(&engine, "s1", &["loopback"], 1);
    let mut events = engine.subscribe_important();

    start(&engine, "s1").await.unwrap();
    let (outcome, message, _) = finished(&mut events).await;

    assert_eq!(outcome, "failed");
    assert!(message.unwrap().contains("no speech was heard"));
    assert_eq!(lines(&engine, "s1"), old_lines());
}

/// Check that `s1` is turned away because of its audio, with nothing sent to
/// anyone or put on the ledger as sent, and keeps its transcript.
async fn turned_away_as_incomplete(engine: &Arc<Engine>, before: &[(String, String)]) {
    let ledger = || engine.store().list_egress(Some("s1"), 10, 0).unwrap().len();
    let recorded = ledger();
    match start(engine, "s1").await {
        Err(e @ RetranscribeError::AudioIncomplete) => {
            let why = e.to_string();
            assert!(why.contains("ends before this transcript does"), "{why}");
        }
        other => panic!("expected AudioIncomplete, got {other:?}"),
    }
    assert_eq!(engine.retranscription(), None);
    assert_eq!(ledger(), recorded, "the ledger says audio was read");
    assert_eq!(lines(engine, "s1"), before);
}

#[tokio::test]
async fn a_side_whose_track_is_gone_keeps_the_old_transcript() {
    let (engine, script) = engine("track-gone", script());
    seed(&engine, "s1", &["mic", "loopback"], 1);
    let mic = engine.data_root().join("sessions/s1/mic_16k.wav");
    // First unreadable, then not there at all.
    std::fs::write(&mic, b"not a recording").unwrap();
    turned_away_as_incomplete(&engine, &old_lines()).await;
    std::fs::remove_file(&mic).unwrap();
    turned_away_as_incomplete(&engine, &old_lines()).await;
    // Known before the start, so the other side went nowhere either.
    assert_eq!(script.fed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_track_that_ends_early_keeps_the_old_transcript() {
    let (engine, script) = engine("track-short", script());
    seed(&engine, "s1", &["mic", "loopback"], 4);
    engine
        .store()
        .insert_segment(
            "s1",
            ChannelId::Mic,
            "You",
            50_000,
            52_000,
            "old line three",
            "old",
        )
        .unwrap();
    let mut before = old_lines();
    before.push(("old".to_string(), "old line three".to_string()));

    // The header still promises a minute, and 15 s of it are there.
    let mic = engine.data_root().join("sessions/s1/mic_16k.wav");
    let file = std::fs::OpenOptions::new().write(true).open(&mic).unwrap();
    file.set_len(44 + 15 * 32_000).unwrap();
    drop(file);
    let mut events = engine.subscribe_important();
    start(&engine, "s1").await.unwrap();
    let (outcome, message, count) = finished(&mut events).await;
    assert_eq!((outcome, count), ("failed", 0));
    let message = message.unwrap();
    assert!(
        message.contains("ends before this transcript does"),
        "{message}"
    );
    assert_eq!(lines(&engine, "s1"), before);
    let fed = script.fed.load(Ordering::SeqCst);
    assert!(fed > 0, "only reading the track could show that");

    // A header that says so itself: refused before anything is read.
    let short = hound::WavReader::open(engine.data_root().join("sessions/s1/loopback_16k.wav"));
    let mut short = short.unwrap();
    let mut wav = hound::WavWriter::create(&mic, short.spec()).unwrap();
    for sample in short.samples::<i16>().take(15 * 16_000) {
        wav.write_sample(sample.unwrap()).unwrap();
    }
    wav.finalize().unwrap();
    turned_away_as_incomplete(&engine, &before).await;
    assert_eq!(script.fed.load(Ordering::SeqCst), fed);
}

#[tokio::test]
async fn a_line_begun_just_past_the_end_of_its_track_is_no_obstacle() {
    // A crash takes the last seconds of a track with it.
    let (engine, _script) = engine("track-torn", script());
    seed(&engine, "s1", &["loopback"], 1);
    engine
        .store()
        .insert_segment(
            "s1",
            ChannelId::Loopback,
            "Them",
            20_000,
            21_000,
            "old line three",
            "old",
        )
        .unwrap();
    let mut events = engine.subscribe_important();

    start(&engine, "s1").await.unwrap();
    assert_eq!(finished(&mut events).await.0, "replaced");
}

#[tokio::test]
async fn retention_leaves_a_meeting_alone_while_it_is_transcribed_again() {
    let (engine, script) = engine("retention", script());
    script.hold.store(true, Ordering::SeqCst);
    seed(&engine, "s1", &["loopback"], 1);
    let store = engine.store();
    store
        .set_setting("retention_days", &serde_json::json!(1))
        .unwrap();
    let two_days_on = 1_700_000_060 + 2 * 86_400;
    start(&engine, "s1").await.unwrap();

    let sweep = engine.sweep_retention_at(two_days_on).unwrap();
    assert_eq!((sweep.deleted, sweep.notice), (0, None));
    assert_eq!(lines(&engine, "s1"), old_lines());
    assert!(engine.data_root().join("sessions/s1").exists());

    // Only for as long as it runs.
    assert!(engine.stop_retranscription("s1"));
    until("the run to end", || engine.retranscription().is_none()).await;
    let sweep = engine.sweep_retention_at(two_days_on + 60).unwrap();
    assert_eq!(sweep.deleted, 1);
    assert!(store.get_session("s1").unwrap().is_none());
}

#[tokio::test]
async fn a_stop_keeps_the_old_transcript() {
    let (engine, script) = engine("stop", script());
    script.hold.store(true, Ordering::SeqCst);
    seed(&engine, "s1", &["loopback"], 1);
    let mut events = engine.subscribe_important();

    start(&engine, "s1").await.unwrap();
    until("the run to be waiting on its provider", || {
        script.fed.load(Ordering::SeqCst) >= 2
    })
    .await;
    assert_eq!(engine.retranscription().unwrap().session, "s1");
    assert!(!engine.stop_retranscription("other"));
    assert!(engine.stop_retranscription("s1"));

    assert_eq!(finished(&mut events).await, ("stopped", None, 0));
    assert_eq!(lines(&engine, "s1"), old_lines());
    assert_eq!(engine.retranscription(), None);
    assert!(!engine.stop_retranscription("s1"));
}

// ---------- beside a meeting ----------

fn wav_params() -> StartParams {
    StartParams {
        title: Some("live".into()),
        audio: Some(AudioSource::WavFile {
            path: fixture(),
            channel: ChannelId::Loopback,
        }),
        ..StartParams::default()
    }
}

#[tokio::test]
async fn a_meeting_that_starts_takes_the_runs_place() {
    let (engine, script) = engine("gives-way", script());
    script.hold.store(true, Ordering::SeqCst);
    seed(&engine, "s1", &["loopback"], 1);
    let mut events = engine.subscribe_important();
    start(&engine, "s1").await.unwrap();
    until("the run to be waiting on its provider", || {
        script.fed.load(Ordering::SeqCst) >= 2
    })
    .await;

    let live = engine.start_session(wav_params()).await.unwrap();

    // The run is over by the time the meeting has started.
    assert_eq!(engine.retranscription(), None);
    let (outcome, message, _) = finished(&mut events).await;
    assert_eq!(outcome, "stopped");
    assert_eq!(
        message.as_deref(),
        Some("a recording or a dictation started")
    );
    assert_eq!(lines(&engine, "s1"), old_lines());
    assert_eq!(engine.lifecycle_state(), "recording");

    // And none starts while the meeting records.
    assert!(matches!(
        start(&engine, "s1").await,
        Err(RetranscribeError::Recording)
    ));
    script.hold.store(false, Ordering::SeqCst);
    engine.stop_session(&live).unwrap();
    until("the meeting to stop", || engine.lifecycle_state() == "idle").await;
}

#[tokio::test]
async fn what_cannot_be_transcribed_again_is_refused_with_its_reason() {
    let (engine, script) = engine("refused", script());
    script.hold.store(true, Ordering::SeqCst);
    seed(&engine, "bare", &[], 1);
    seed(&engine, "s1", &["loopback"], 1);
    seed(&engine, "s2", &["loopback"], 1);

    assert!(matches!(
        start(&engine, "nobody").await,
        Err(RetranscribeError::NotFound)
    ));
    assert!(matches!(
        start(&engine, "bare").await,
        Err(RetranscribeError::NoAudio)
    ));
    // A path in the database that leads out of the sessions directory.
    engine
        .store()
        .set_session_meta(
            "bare",
            "audio",
            &serde_json::json!({ "loopback": fixture().to_string_lossy() }),
        )
        .unwrap();
    assert!(matches!(
        start(&engine, "bare").await,
        Err(RetranscribeError::NoAudio)
    ));

    start(&engine, "s1").await.unwrap();
    match start(&engine, "s2").await {
        Err(RetranscribeError::Busy(other)) => assert_eq!(other, "s1"),
        other => panic!("expected Busy, got {other:?}"),
    }
    assert!(engine.stop_retranscription("s1"));
    until("the run to end", || engine.retranscription().is_none()).await;
}

#[tokio::test]
async fn a_provider_for_live_speech_only_is_refused() {
    let (engine, script) = engine(
        "streaming",
        Script {
            kind: SttKind::CloudStreaming,
            ..script()
        },
    );
    seed(&engine, "s1", &["loopback"], 1);
    let mut events = engine.subscribe_important();

    match start(&engine, "s1").await {
        Err(RetranscribeError::Invalid(message)) => {
            assert!(message.contains("live speech only"), "{message}")
        }
        other => panic!("expected Invalid, got {other:?}"),
    }
    // The place was free before the caller heard, and nothing was sent.
    assert_eq!(engine.retranscription(), None);
    assert_eq!(finished(&mut events).await.0, "failed");
    assert_eq!(script.fed.load(Ordering::SeqCst), 0);
    assert!(engine
        .store()
        .list_egress(Some("s1"), 10, 0)
        .unwrap()
        .is_empty());
}

// ---------- over REST ----------

#[tokio::test]
async fn the_routes_start_report_guard_and_stop_a_run() {
    let (engine, script) = engine("rest", script());
    script.hold.store(true, Ordering::SeqCst);
    seed(&engine, "s1", &["loopback"], 1);
    let app = build_router(engine.clone(), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let client = reqwest::Client::new();
    let run = format!("{base}/api/v1/sessions/s1/retranscribe");

    let resp = client.post(&run).send().await.unwrap();
    assert_eq!(resp.status(), 202);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "transcribing");
    assert_eq!(body["stt_provider"], "fake");

    let health: serde_json::Value = client
        .get(format!("{base}/api/v1/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["state"], "idle");
    assert_eq!(health["retranscribing"]["session"], "s1");

    assert_eq!(client.post(&run).send().await.unwrap().status(), 409);
    let delete = client
        .delete(format!("{base}/api/v1/sessions/s1"))
        .send()
        .await
        .unwrap();
    assert_eq!(delete.status(), 409);
    let missing = client
        .post(format!("{base}/api/v1/sessions/nobody/retranscribe"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);

    let stop = format!("{run}/stop");
    assert_eq!(client.post(&stop).send().await.unwrap().status(), 200);
    until("the run to end", || engine.retranscription().is_none()).await;
    assert_eq!(client.post(&stop).send().await.unwrap().status(), 409);
    assert_eq!(lines(&engine, "s1"), old_lines());
}
