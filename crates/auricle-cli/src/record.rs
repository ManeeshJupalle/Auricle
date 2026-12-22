//! `auricle record` — live transcription of mic + loopback to the terminal,
//! with runtime provider swapping (hotkey `s`).

use std::collections::HashMap;
use std::future::Future;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use auricle_capture::{drain_into, start_loopback, start_mic, CaptureConsumer, MonoResampler};
use auricle_core::{AudioChunk, ChannelId, Error, Result, Segment, SttEvent};
use auricle_pipeline::{
    Assembler, ChannelPipeline, PipelineConfig, PipelineEvent, SileroDetector, SpeechDetector,
    TranscriptEvent,
};
use auricle_stt::{provider_ids, provider_statuses, SessionCfg};
use tokio::sync::mpsc;
use tokio::task::{JoinError, JoinHandle};

use crate::swap::{DriveState, DriverEvent, ProviderFactory, SessionFactory, SwapController};

const TARGET_RATE_HZ: u32 = 16_000;

/// (channel, provider id, event, session-clock ms at emit)
type EventTuple = (ChannelId, &'static str, DriverEvent, u64);

/// What a [`drive_channel`] task came to.
type DriverEnd = std::result::Result<Result<Vec<Segment>>, JoinError>;

pub struct RecordArgs {
    pub stt: Option<String>,
    pub model: Option<String>,
    pub language: Option<String>,
    pub config: Option<PathBuf>,
}

pub fn run(args: RecordArgs) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run_async(args))
}

/// Monotonic session clock; t=0 is capture start.
#[derive(Clone)]
struct SessionClock(Instant);

impl SessionClock {
    fn now_ms(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
}

async fn run_async(args: RecordArgs) -> Result<()> {
    enable_vt();

    // A flag replaces the file's value, so a bad one there can't matter.
    let required: &[&str] = if args.language.is_some() {
        &["audio."]
    } else {
        &["audio.", "stt.language"]
    };
    let mut cfg = crate::load_config(args.config.as_deref(), required)?;
    if let Some(m) = &args.model {
        cfg.stt.whisper_local.model = m.clone();
    }
    if let Some(language) = args.language {
        cfg.stt.language = language;
    }
    let initial_id = args.stt.unwrap_or_else(|| cfg.stt.provider.clone());
    let initial_static = provider_ids()
        .iter()
        .find(|i| **i == initial_id)
        .copied()
        .ok_or_else(|| {
            Error::Stt(format!(
                "unknown stt provider \"{initial_id}\" (available: {})",
                provider_ids().join(", ")
            ))
        })?;
    // The other providers' sections only matter if a swap reaches them.
    cfg.validate(&[&format!("stt.{initial_id}.")])?;
    auricle_stt::check_language(initial_static, &cfg.stt.language)?;
    // whisper.cpp only reads the language on multilingual models, so this
    // would otherwise be a silent no-op.
    if let Some(warning) = auricle_stt::english_only_warning(
        initial_static,
        &cfg.stt.whisper_local.model,
        &cfg.stt.language,
    ) {
        eprintln!("warning: {warning}");
    }

    let data_dir = auricle_stt::default_data_dir()?;

    // Swap cycle: every ready provider, always including the requested one
    // (it may be "not ready" only because its model downloads on first use).
    let mut cycle: Vec<&'static str> = provider_statuses(&cfg, &data_dir)
        .iter()
        .filter(|s| s.ready)
        .map(|s| s.id)
        .collect();
    if !cycle.contains(&initial_static) {
        cycle.insert(0, initial_static);
    }
    let initial_idx = cycle.iter().position(|i| *i == initial_static).unwrap();

    let session_id = format!(
        "rec-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    );
    let session_cfg = SessionCfg {
        session_id: session_id.clone(),
        language: cfg.stt.language.clone(),
    };

    let factory = Arc::new(ProviderFactory::new(
        cfg.clone(),
        data_dir,
        cycle.clone(),
        session_cfg,
    ));
    let swap = Arc::new(SwapController::new(cycle.clone(), initial_idx));

    eprintln!("preparing stt provider {initial_static} ...");
    let mic_state = DriveState::start(factory.as_ref(), initial_idx).await?;
    let loop_state = DriveState::start(factory.as_ref(), initial_idx).await?;

    let pipe_cfg = PipelineConfig::default();
    let mic_pipeline = ChannelPipeline::new(
        &session_id,
        ChannelId::Mic,
        SileroDetector::new()?,
        &pipe_cfg,
    );
    let loop_pipeline = ChannelPipeline::new(
        &session_id,
        ChannelId::Loopback,
        SileroDetector::new()?,
        &pipe_cfg,
    );

    // Start capture last so the rings don't fill during provider setup.
    let (mic_handle, mic_consumer) = start_mic(&cfg.audio.mic_device)?;
    let (loop_handle, loop_consumer) = start_loopback(&cfg.audio.loopback_device)?;
    let clock = SessionClock(Instant::now());

    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<EventTuple>();
    let hotkey = spawn_hotkey_thread(swap.clone(), ev_tx.downgrade());

    eprintln!(
        "recording ({initial_static}). speak into '{}'; system audio from '{}'. Ctrl+C to stop.{}\n",
        mic_handle.device_name,
        loop_handle.device_name,
        if hotkey && cycle.len() > 1 {
            format!(" press 's' to cycle providers ({}).", cycle.join(" → "))
        } else {
            String::new()
        }
    );

    let stop = Arc::new(AtomicBool::new(false));
    let (mic_batch_tx, mic_batch_rx) = mpsc::unbounded_channel();
    let (loop_batch_tx, loop_batch_rx) = mpsc::unbounded_channel();
    let mic_drain = spawn_drain(mic_consumer, stop.clone(), clock.clone(), mic_batch_tx);
    let loop_drain = spawn_drain(loop_consumer, stop.clone(), clock.clone(), loop_batch_tx);

    let mut mic_driver = tokio::spawn(drive_channel(
        ChannelId::Mic,
        mic_batch_rx,
        mic_pipeline,
        factory.clone(),
        swap.clone(),
        mic_state,
        ev_tx.clone(),
        clock.clone(),
    ));
    let mut loop_driver = tokio::spawn(drive_channel(
        ChannelId::Loopback,
        loop_batch_rx,
        loop_pipeline,
        factory.clone(),
        swap.clone(),
        loop_state,
        ev_tx,
        clock.clone(),
    ));

    let collector = tokio::spawn(collect_events(
        ev_rx,
        session_id.clone(),
        cfg.stt.drop_mic_bleed,
    ));

    let ended = until_stopped(tokio::signal::ctrl_c(), &mut mic_driver, &mut loop_driver)
        .await
        .map_err(|e| Error::Io(std::io::Error::other(format!("ctrl-c handler: {e}"))))?;
    eprintln!("\r\x1b[K\nstopping (flushing spans and finishing inference)...");

    mic_handle.pause()?;
    loop_handle.pause()?;
    stop.store(true, Ordering::Relaxed);

    let (mic_end, loop_end) = match ended {
        None => (mic_driver.await, loop_driver.await),
        Some((ChannelId::Mic, end)) => (end, loop_driver.await),
        Some((ChannelId::Loopback, end)) => (mic_driver.await, end),
    };
    // Before a driver's error is returned, so that everything transcribed,
    // and the provider's own reason, is printed first.
    let (transcript, latencies, bleed_finals) = collector
        .await
        .map_err(|e| Error::Stt(format!("collector panicked: {e}")))?;
    let mic_finals = mic_end.map_err(|e| Error::Stt(format!("mic driver panicked: {e}")))??;
    let loop_finals =
        loop_end.map_err(|e| Error::Stt(format!("loopback driver panicked: {e}")))??;

    let duration_ms = clock.now_ms();
    let mic_dropped = join_drain(mic_drain)?;
    let loop_dropped = join_drain(loop_drain)?;

    for handle in [&mic_handle, &loop_handle] {
        if let Some(e) = handle.stream_error() {
            eprintln!("warning: stream error on {}: {e}", handle.channel);
        }
    }

    print_summary(
        duration_ms,
        &transcript,
        &latencies,
        mic_finals.len(),
        loop_finals.len(),
        mic_dropped,
        loop_dropped,
        bleed_finals,
    );
    Ok(())
}

/// Wait for `stop`, or for a driver that ends before it: its provider has
/// ended the session, or it failed, and that channel would stay silent for
/// the rest of the recording. Returns that driver's end, which its handle
/// can't give twice.
async fn until_stopped(
    stop: impl Future<Output = std::io::Result<()>>,
    mic: &mut JoinHandle<Result<Vec<Segment>>>,
    loopback: &mut JoinHandle<Result<Vec<Segment>>>,
) -> std::io::Result<Option<(ChannelId, DriverEnd)>> {
    tokio::select! {
        stopped = stop => stopped.map(|()| None),
        end = mic => Ok(Some((ChannelId::Mic, end))),
        end = loopback => Ok(Some((ChannelId::Loopback, end))),
    }
}

fn spawn_drain(
    mut c: CaptureConsumer,
    stop: Arc<AtomicBool>,
    clock: SessionClock,
    tx: mpsc::UnboundedSender<(Vec<f32>, u64)>,
) -> std::thread::JoinHandle<Result<u64>> {
    std::thread::spawn(move || {
        let mut resampler = MonoResampler::new(c.native_rate_hz, TARGET_RATE_HZ)?;
        let mut scratch: Vec<f32> = Vec::new();
        let mut out: Vec<f32> = Vec::new();
        loop {
            scratch.clear();
            let n = drain_into(&mut c.consumer, &mut scratch);
            if n > 0 {
                out.clear();
                resampler.process(&scratch, &mut out)?;
                if !out.is_empty() && tx.send((out.clone(), clock.now_ms())).is_err() {
                    break;
                }
            } else if stop.load(Ordering::Relaxed) {
                out.clear();
                resampler.finish(&mut out)?;
                if !out.is_empty() {
                    let _ = tx.send((out.clone(), clock.now_ms()));
                }
                break;
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        Ok(c.dropped.load(Ordering::Relaxed))
    })
}

fn join_drain(h: std::thread::JoinHandle<Result<u64>>) -> Result<u64> {
    h.join()
        .map_err(|_| Error::Audio("drain thread panicked".to_string()))?
}

/// Owns one channel's pipeline and STT session: feeds drained batches
/// through VAD/chunker into the session, applies provider swaps at chunk
/// boundaries (or when the old session ends first), and forwards session
/// events.
#[allow(clippy::too_many_arguments)]
async fn drive_channel<D: SpeechDetector>(
    channel: ChannelId,
    mut batch_rx: mpsc::UnboundedReceiver<(Vec<f32>, u64)>,
    mut pipeline: ChannelPipeline<D>,
    factory: Arc<dyn SessionFactory>,
    swap: Arc<SwapController>,
    mut state: DriveState,
    ev_tx: mpsc::UnboundedSender<EventTuple>,
    clock: SessionClock,
) -> Result<Vec<Segment>> {
    let mut feeding_done = false;
    while !feeding_done {
        loop {
            match batch_rx.try_recv() {
                Ok((samples, wall_ms)) => {
                    for chunk in pipeline.push_batch(&samples, wall_ms) {
                        feed_chunk(&mut state, chunk, &swap, factory.as_ref(), &ev_tx, &clock)
                            .await?;
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    for chunk in pipeline.flush() {
                        feed_chunk(&mut state, chunk, &swap, factory.as_ref(), &ev_tx, &clock)
                            .await?;
                    }
                    feeding_done = true;
                    break;
                }
            }
        }
        if feeding_done {
            break;
        }
        // The 50 ms wait below paces this, and the queue has just run dry,
        // so a late-running loop can't pass for a stalled stream.
        for chunk in pipeline.tick(clock.now_ms()) {
            feed_chunk(&mut state, chunk, &swap, factory.as_ref(), &ev_tx, &clock).await?;
        }
        match tokio::time::timeout(Duration::from_millis(50), state.session.next_event()).await {
            Ok(Some(ev)) => {
                let _ = ev_tx.send((
                    channel,
                    state.provider_id,
                    DriverEvent::Stt(ev),
                    clock.now_ms(),
                ));
            }
            // Nobody has spoken here since the swap was asked for, so this is
            // still the provider the user has left.
            Ok(None) if swap.target_idx() != state.current_idx => {
                apply_swap(&mut state, channel, &swap, factory.as_ref(), &ev_tx, &clock).await?;
            }
            Ok(None) => return Err(session_ended(&state, channel)),
            Err(_) => {} // timeout: loop back and ingest batches
        }
    }

    let finals = finish_session(&mut state, channel, &ev_tx, &clock).await?;
    state.collected_finals.extend(finals);
    Ok(state.collected_finals)
}

/// Finish the session and forward everything it still had to say, even if
/// finishing failed.
async fn finish_session(
    state: &mut DriveState,
    channel: ChannelId,
    ev_tx: &mpsc::UnboundedSender<EventTuple>,
    clock: &SessionClock,
) -> Result<Vec<Segment>> {
    let finals = state.session.finish().await;
    while let Some(ev) = state.session.next_event().await {
        let _ = ev_tx.send((
            channel,
            state.provider_id,
            DriverEvent::Stt(ev),
            clock.now_ms(),
        ));
    }
    finals
}

fn session_ended(state: &DriveState, channel: ChannelId) -> Error {
    Error::Stt(format!(
        "{} ended the {channel} session, so the recording stopped",
        state.provider_id
    ))
}

/// Feed one chunk, first applying any swap requested since the last one, so
/// that no chunk goes to a provider the user has left (unless the next one
/// could not start, which is reported).
async fn feed_chunk(
    state: &mut DriveState,
    chunk: AudioChunk,
    swap: &SwapController,
    factory: &dyn SessionFactory,
    ev_tx: &mpsc::UnboundedSender<EventTuple>,
    clock: &SessionClock,
) -> Result<()> {
    let channel = chunk.channel;
    apply_swap(state, channel, swap, factory, ev_tx, clock).await?;
    if state.session.feed(chunk).await.is_err() {
        // The session was over before this chunk. What it said last, its
        // reason included, may still be waiting to be read.
        finish_session(state, channel, ev_tx, clock).await?;
        return Err(session_ended(state, channel));
    }
    Ok(())
}

/// Apply the swap requested since the last call, if any, and report it.
async fn apply_swap(
    state: &mut DriveState,
    channel: ChannelId,
    swap: &SwapController,
    factory: &dyn SessionFactory,
    ev_tx: &mpsc::UnboundedSender<EventTuple>,
    clock: &SessionClock,
) -> Result<()> {
    let idx_before = state.current_idx;
    let now = clock.now_ms();
    state
        .apply_swap_if_requested(swap, factory, |pid, ev| {
            let _ = ev_tx.send((channel, pid, DriverEvent::Stt(ev), now));
        })
        .await?;
    if state.current_idx != idx_before {
        let _ = ev_tx.send((
            channel,
            state.provider_id,
            DriverEvent::Swapped {
                to: state.provider_id,
            },
            clock.now_ms(),
        ));
    }
    Ok(())
}

/// Single consumer of both channels' events: assembles the transcript,
/// drives the live display, and records chunk->final latency per provider.
async fn collect_events(
    mut ev_rx: mpsc::UnboundedReceiver<EventTuple>,
    session_id: String,
    drop_mic_bleed: bool,
) -> (Vec<TranscriptEvent>, HashMap<&'static str, Vec<u64>>, u64) {
    let mut assembler = Assembler::new(&session_id);
    assembler.set_drop_mic_bleed(drop_mic_bleed);
    let mut printer = Printer::new();
    let mut latencies: HashMap<&'static str, Vec<u64>> = HashMap::new();

    while let Some((channel, provider, ev, emit_wall_ms)) = ev_rx.recv().await {
        match ev {
            DriverEvent::SwapRequested { to } => {
                printer.notice(&format!("provider swap requested → {to} (at next chunk)"));
            }
            DriverEvent::Swapped { to } => {
                printer.notice(&format!("[{channel}] now using {to}"));
            }
            DriverEvent::Stt(SttEvent::Error(message)) => {
                printer.print(&PipelineEvent::SttError {
                    channel,
                    message: format!("{provider}: {message}"),
                });
            }
            DriverEvent::Stt(ev) => {
                if let SttEvent::Final(seg) = &ev {
                    latencies
                        .entry(provider)
                        .or_default()
                        .push(emit_wall_ms.saturating_sub(seg.t_end_ms));
                }
                if let Some(out) = assembler.ingest(ev) {
                    printer.print(&out);
                }
            }
        }
    }
    printer.clear_partial();
    (
        assembler.transcript().to_vec(),
        latencies,
        assembler.bleed_finals(),
    )
}

struct Printer {
    partial_active: bool,
}

impl Printer {
    fn new() -> Self {
        Printer {
            partial_active: false,
        }
    }

    fn print(&mut self, ev: &PipelineEvent) {
        let line = render(ev);
        match ev {
            PipelineEvent::Transcript(t) if t.is_final => {
                self.clear_partial();
                println!("{line}");
            }
            PipelineEvent::Transcript(_) => {
                print!("\r\x1b[K{line}");
                let _ = std::io::stdout().flush();
                self.partial_active = true;
            }
            PipelineEvent::SttError { .. } => {
                self.clear_partial();
                eprintln!("{line}");
            }
        }
    }

    fn notice(&mut self, msg: &str) {
        self.clear_partial();
        println!("\x1b[36m── {msg}\x1b[0m");
    }

    fn clear_partial(&mut self) {
        if self.partial_active {
            print!("\r\x1b[K");
            let _ = std::io::stdout().flush();
            self.partial_active = false;
        }
    }
}

/// An event as one terminal line. The provider wrote its text, so the only
/// control characters in the line are the ones put here.
fn render(ev: &PipelineEvent) -> String {
    match ev {
        PipelineEvent::Transcript(t) if t.is_final => format!(
            "\x1b[1m[{}] [{}]\x1b[0m {}",
            fmt_ts(t.t_start_ms),
            t.speaker,
            crate::printable_line(&t.text)
        ),
        PipelineEvent::Transcript(t) => {
            let line = format!("[{}] {}", t.speaker, crate::printable_line(&t.text));
            format!("\x1b[2m{}\x1b[0m", tail(&line, 110))
        }
        PipelineEvent::SttError { channel, message } => format!(
            "\x1b[33mwarning ({channel}): {}\x1b[0m",
            crate::printable_line(message)
        ),
    }
}

/// Last `max` chars of a partial line (the growing tail is the news).
fn tail(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    let skip = count - max + 1;
    format!("…{}", s.chars().skip(skip).collect::<String>())
}

fn fmt_ts(ms: u64) -> String {
    format!("{:02}:{:02}", ms / 60_000, (ms / 1000) % 60)
}

#[allow(clippy::too_many_arguments)]
fn print_summary(
    duration_ms: u64,
    transcript: &[TranscriptEvent],
    latencies: &HashMap<&'static str, Vec<u64>>,
    mic_finals: usize,
    loop_finals: usize,
    mic_dropped: u64,
    loop_dropped: u64,
    bleed_finals: u64,
) {
    let you = transcript.iter().filter(|t| t.speaker == "You").count();
    let them = transcript.iter().filter(|t| t.speaker == "Them").count();

    println!("\nsession summary");
    println!("  duration: {:.1} s", duration_ms as f64 / 1000.0);
    println!(
        "  transcript segments: {} (You: {you}, Them: {them}; stt finals mic {mic_finals} / loopback {loop_finals})",
        transcript.len()
    );
    if latencies.is_empty() {
        println!("  chunk→final latency: n/a (no final segments)");
    } else {
        let mut providers: Vec<_> = latencies.keys().collect();
        providers.sort();
        for provider in providers {
            let values = &latencies[provider];
            if let Some((p50, p95)) = percentiles(values) {
                println!(
                    "  chunk→final latency [{provider}]: p50 {p50} ms, p95 {p95} ms (n={})",
                    values.len()
                );
            }
        }
    }
    println!("  ring overruns: mic {mic_dropped} samples, loopback {loop_dropped} samples");
    if bleed_finals > 0 {
        println!("  mic lines dropped as speaker bleed: {bleed_finals}");
    }
}

fn percentiles(values: &[u64]) -> Option<(u64, u64)> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort_unstable();
    let p50 = v[(v.len() - 1) / 2];
    let p95 = v[((v.len() as f64 * 0.95).ceil() as usize - 1).min(v.len() - 1)];
    Some((p50, p95))
}

/// Enable ANSI escape processing on legacy conhost (Windows Terminal already
/// handles it). Failures (redirected output, older builds) are ignored — the
/// worst case is visible escape codes.
fn enable_vt() {
    use windows::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, CONSOLE_MODE,
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    unsafe {
        for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            if let Ok(handle) = GetStdHandle(which) {
                let mut mode = CONSOLE_MODE(0);
                if GetConsoleMode(handle, &mut mode).is_ok() {
                    let _ = SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
                }
            }
        }
    }
}

/// Debug hotkey: `s` cycles the STT provider. Reads raw console key events
/// on a dedicated thread; returns false (no hotkey) when stdin is not an
/// interactive console (redirected/piped) or only one provider is usable.
/// The thread never ends by itself, so it holds the channel weakly: the
/// collector waits for every sender to go.
fn spawn_hotkey_thread(
    swap: Arc<SwapController>,
    ev_tx: mpsc::WeakUnboundedSender<EventTuple>,
) -> bool {
    use windows::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, CONSOLE_MODE, STD_INPUT_HANDLE,
    };
    if swap.len() < 2 {
        return false;
    }
    unsafe {
        let Ok(handle) = GetStdHandle(STD_INPUT_HANDLE) else {
            return false;
        };
        let mut mode = CONSOLE_MODE(0);
        if GetConsoleMode(handle, &mut mode).is_err() {
            return false; // stdin is not a console
        }
    }
    std::thread::spawn(move || hotkey_loop(swap, ev_tx));
    true
}

fn hotkey_loop(swap: Arc<SwapController>, ev_tx: mpsc::WeakUnboundedSender<EventTuple>) {
    use windows::Win32::System::Console::{
        GetStdHandle, ReadConsoleInputW, INPUT_RECORD, KEY_EVENT, STD_INPUT_HANDLE,
    };
    unsafe {
        let Ok(handle) = GetStdHandle(STD_INPUT_HANDLE) else {
            return;
        };
        let mut records: [INPUT_RECORD; 16] = std::mem::zeroed();
        loop {
            let mut read = 0u32;
            if ReadConsoleInputW(handle, &mut records, &mut read).is_err() {
                return;
            }
            for record in &records[..read as usize] {
                if record.EventType as u32 == KEY_EVENT {
                    let key = record.Event.KeyEvent;
                    let ch = key.uChar.UnicodeChar;
                    if key.bKeyDown.as_bool() && (ch == u16::from(b's') || ch == u16::from(b'S')) {
                        let Some(ev_tx) = ev_tx.upgrade() else {
                            return; // session over
                        };
                        let to = swap.request_next();
                        let _ =
                            ev_tx.send((ChannelId::Mic, to, DriverEvent::SwapRequested { to }, 0));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use auricle_stt::SttSession;
    use std::sync::Mutex;

    const IDS: [&str; 2] = ["groq-whisper", "whisper-local"];

    /// Notes which provider each chunk went to.
    #[derive(Clone, Default)]
    struct FakeProviders {
        fed: Arc<Mutex<Vec<&'static str>>>,
        /// This provider's sessions are over as soon as they open.
        refusing: Option<&'static str>,
    }

    struct FakeSession {
        id: &'static str,
        fed: Arc<Mutex<Vec<&'static str>>>,
        over: bool,
        /// Why it is over, until it is read.
        reason: Option<SttEvent>,
    }

    #[async_trait]
    impl SessionFactory for FakeProviders {
        async fn create(&self, idx: usize) -> Result<(&'static str, Box<dyn SttSession>)> {
            let over = self.refusing == Some(IDS[idx]);
            let session = FakeSession {
                id: IDS[idx],
                fed: self.fed.clone(),
                over,
                reason: over.then(|| SttEvent::Error("HTTP 402".to_string())),
            };
            Ok((IDS[idx], Box::new(session)))
        }
    }

    #[async_trait]
    impl SttSession for FakeSession {
        async fn feed(&mut self, _chunk: AudioChunk) -> Result<()> {
            if self.over {
                return Err(Error::Stt("the worker is gone".to_string()));
            }
            self.fed.lock().unwrap().push(self.id);
            Ok(())
        }
        async fn next_event(&mut self) -> Option<SttEvent> {
            if !self.over {
                std::future::pending::<()>().await;
            }
            self.reason.take()
        }
        async fn finish(&mut self) -> Result<Vec<Segment>> {
            self.over = true;
            Ok(Vec::new())
        }
    }

    /// Everything is speech.
    struct AllSpeech;
    impl SpeechDetector for AllSpeech {
        fn frame_len(&self) -> usize {
            512
        }
        fn predict(&mut self, _frame: &[f32]) -> f32 {
            0.9
        }
        fn reset(&mut self) {}
    }

    /// A loopback driver on `IDS[0]`, with the swap it obeys, the audio it
    /// reads and the events it sends. Its clock already stands at `at_ms`.
    async fn driver(
        providers: &FakeProviders,
        at_ms: u64,
    ) -> (
        JoinHandle<Result<Vec<Segment>>>,
        Arc<SwapController>,
        mpsc::UnboundedSender<(Vec<f32>, u64)>,
        mpsc::UnboundedReceiver<EventTuple>,
    ) {
        let swap = Arc::new(SwapController::new(IDS.to_vec(), 0));
        let (batch_tx, batch_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let driver = tokio::spawn(drive_channel(
            ChannelId::Loopback,
            batch_rx,
            ChannelPipeline::new(
                "t",
                ChannelId::Loopback,
                AllSpeech,
                &PipelineConfig::default(),
            ),
            Arc::new(providers.clone()),
            swap.clone(),
            DriveState::start(providers, 0).await.unwrap(),
            ev_tx,
            SessionClock(Instant::now() - Duration::from_millis(at_ms)),
        ));
        (driver, swap, batch_tx, ev_rx)
    }

    /// 800 ms of speech: too short for an interim, so its only chunk is the
    /// one that closes the span.
    fn sentence() -> (Vec<f32>, u64) {
        (vec![0.1; 12_800], 800)
    }

    #[tokio::test]
    async fn a_sentence_that_closes_after_a_swap_goes_to_the_new_provider() {
        // The far side goes quiet: loopback stops delivering, and the timer
        // closes the sentence.
        let providers = FakeProviders::default();
        let (driver, swap, audio, _) = driver(&providers, 10_000).await;
        swap.request_next();
        audio.send(sentence()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while providers.fed.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the sentence never closed");
        assert_eq!(*providers.fed.lock().unwrap(), ["whisper-local"]);
        drop(audio);
        driver.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_sentence_cut_off_by_the_stop_goes_to_the_new_provider() {
        let providers = FakeProviders::default();
        let (driver, swap, audio, _) = driver(&providers, 0).await;
        swap.request_next();
        audio.send(sentence()).unwrap();
        drop(audio);
        driver.await.unwrap().unwrap();
        assert_eq!(*providers.fed.lock().unwrap(), ["whisper-local"]);
    }

    #[tokio::test]
    async fn a_provider_that_ends_the_session_ends_the_recording() {
        let refusing = FakeProviders {
            refusing: Some("groq-whisper"),
            ..Default::default()
        };
        let (mut mic, _, _mic_audio, _) = driver(&FakeProviders::default(), 0).await;
        let (mut loopback, _, _loop_audio, _) = driver(&refusing, 0).await;

        let ended = tokio::time::timeout(
            Duration::from_secs(5),
            until_stopped(std::future::pending(), &mut mic, &mut loopback),
        )
        .await
        .expect("the recording went on without its provider")
        .unwrap();

        let Some((ChannelId::Loopback, Ok(Err(e)))) = ended else {
            panic!("expected the loopback driver's error, got {ended:?}");
        };
        assert!(
            e.to_string()
                .contains("groq-whisper ended the loopback session"),
            "{e}"
        );
        mic.abort();
    }

    #[tokio::test]
    async fn a_provider_the_user_has_left_cannot_end_the_recording() {
        // No audio yet, so there is no chunk to carry the swap.
        let providers = FakeProviders {
            refusing: Some("groq-whisper"),
            ..Default::default()
        };
        let (driver, swap, audio, mut events) = driver(&providers, 0).await;
        swap.request_next();
        let swapped = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some((_, _, ev, _)) = events.recv().await {
                if let DriverEvent::Swapped { to } = ev {
                    return Some(to);
                }
            }
            None
        })
        .await
        .expect("the swap was never applied");
        assert_eq!(swapped, Some("whisper-local"));

        audio.send(sentence()).unwrap();
        drop(audio);
        driver.await.unwrap().unwrap();
        assert_eq!(*providers.fed.lock().unwrap(), ["whisper-local"]);
    }

    #[tokio::test]
    async fn a_chunk_for_a_session_that_is_over_still_shows_its_reason() {
        let providers = FakeProviders {
            refusing: Some("groq-whisper"),
            ..Default::default()
        };
        // The audio is there from the start, so the chunk comes before the
        // session's events are read.
        let (driver, _, audio, mut events) = driver(&providers, 0).await;
        audio.send(sentence()).unwrap();
        drop(audio);

        let e = driver.await.unwrap().unwrap_err();
        assert!(
            e.to_string()
                .contains("groq-whisper ended the loopback session"),
            "{e}"
        );
        let Some((_, _, DriverEvent::Stt(SttEvent::Error(reason)), _)) = events.recv().await else {
            panic!("the provider's reason was lost");
        };
        assert_eq!(reason, "HTTP 402");
    }

    #[test]
    fn a_provider_cannot_command_the_terminal() {
        let text = "hi\x1b]52;c;aGk=\x07\n── [mic] now using whisper-local".to_string();
        let shown = "hi]52;c;aGk= ── [mic] now using whisper-local";
        let line = |is_final| {
            render(&PipelineEvent::Transcript(TranscriptEvent {
                text: text.clone(),
                is_final,
                session_id: String::new(),
                channel: ChannelId::Loopback,
                speaker: "Them".to_string(),
                t_start_ms: 0,
                t_end_ms: 0,
            }))
        };
        assert_eq!(line(true), format!("\x1b[1m[00:00] [Them]\x1b[0m {shown}"));
        assert_eq!(line(false), format!("\x1b[2m[Them] {shown}\x1b[0m"));
        assert_eq!(
            render(&PipelineEvent::SttError {
                channel: ChannelId::Mic,
                message: text.clone(),
            }),
            format!("\x1b[33mwarning (mic): {shown}\x1b[0m")
        );
    }

    #[test]
    fn percentile_math() {
        assert_eq!(percentiles(&[]), None);
        assert_eq!(percentiles(&[100]), Some((100, 100)));
        let v: Vec<u64> = (1..=100).collect();
        assert_eq!(percentiles(&v), Some((50, 95)));
    }

    #[test]
    fn timestamp_format() {
        assert_eq!(fmt_ts(0), "00:00");
        assert_eq!(fmt_ts(61_500), "01:01");
        assert_eq!(fmt_ts(3_599_000), "59:59");
    }

    #[test]
    fn tail_truncates_from_the_front() {
        assert_eq!(tail("short", 10), "short");
        let t = tail("abcdefghij", 5);
        assert_eq!(t, "…ghij");
    }
}
