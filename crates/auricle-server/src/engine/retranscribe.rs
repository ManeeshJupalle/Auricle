//! Transcribing a saved meeting again, from the audio kept with it.
//!
//! A run is a job beside the session slot and never in it. It opens no
//! device, and a meeting or a dictation that starts while it runs must not be
//! refused, so starting either ends the run first.
//!
//! The meeting keeps the transcript it has until a new one is complete. New
//! lines are held in memory and change places with the old ones in a single
//! transaction; a run that is stopped, that fails on any piece of the audio,
//! that hears nothing where there were lines before, or whose audio does not
//! reach as far as those lines did writes nothing.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use auricle_core::{ChannelId, ChunkKind, Error, Segment, SttEvent};
use auricle_pipeline::{Assembler, ChannelPipeline, PipelineEvent, SileroDetector};
use auricle_stt::{SessionCfg, SttKind, SttProvider, SttSession};
use tokio::sync::oneshot;

use super::{
    dictation_pipeline, raised, unix_secs, Engine, StartError, FINISH_TIMEOUT, TARGET_RATE_HZ,
    WAV_SPEC,
};
use crate::events::WsEvent;
use crate::gpu::GpuMark;
use crate::lifecycle::LifecycleError;
use crate::store::{channel_code, SegmentRow};

/// Finals a session may hold, the one it is working on included, before more
/// audio is read. Its queue sheds at eight, and this run may shed nothing;
/// keeping well under that also leaves a stop little to throw away.
const MAX_BACKLOG: usize = 2;
/// Audio read per step: 100 ms.
const BLOCK_SAMPLES: usize = 1_600;
/// How often a session with a full backlog is looked at again.
const BACKLOG_POLL: Duration = Duration::from_millis(20);
/// How often a run says how far it has got.
const PROGRESS_EVERY: Duration = Duration::from_secs(1);
/// How often a start waiting for a run to let go looks again.
const LET_GO_POLL: Duration = Duration::from_millis(10);

/// How far past the end of its track an old line may begin. A crash costs a
/// track what was not yet flushed to it, a few seconds at most, and is no
/// reason to refuse the rest.
const TRACK_SLACK_MS: u64 = 10_000;
/// Why a run whose tracks end before the old transcript does is refused. Not
/// that audio was lost: files from before 0.5.0 leave out the silent stretches,
/// so a whole one can be shorter than its transcript.
const AUDIO_INCOMPLETE: &str =
    "the saved audio ends before this transcript does, or one side of it is missing";

/// Body of `POST /sessions/{id}/retranscribe`. Optional, as is its field.
#[derive(Debug, Default, serde::Deserialize)]
pub struct RetranscribeParams {
    /// Who transcribes; the default provider when absent.
    pub stt_provider: Option<String>,
}

#[derive(Debug)]
pub enum RetranscribeError {
    /// No such meeting — HTTP 404.
    NotFound,
    /// The meeting has no audio on disk to read — HTTP 409.
    NoAudio,
    /// Its audio does not reach as far as the lines it has — HTTP 409.
    AudioIncomplete,
    /// Some of its lines are still waiting to be saved — HTTP 409.
    Unsaved,
    /// A meeting is recording or a dictation has the mic — HTTP 409.
    Recording,
    /// Another saved meeting is being transcribed — HTTP 409.
    Busy(String),
    /// Stopped while its provider was still loading — HTTP 409.
    Stopped,
    /// A provider that can't do this, or a bad name — HTTP 400.
    Invalid(String),
    /// The daemon is on its way out — HTTP 503.
    ShuttingDown,
    Internal(Error),
}

impl std::fmt::Display for RetranscribeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RetranscribeError::NotFound => f.write_str("no such meeting"),
            RetranscribeError::NoAudio => {
                f.write_str("this meeting has no saved audio to transcribe")
            }
            RetranscribeError::AudioIncomplete => f.write_str(AUDIO_INCOMPLETE),
            RetranscribeError::Unsaved => f.write_str(
                "some of this meeting's lines are not saved yet; transcribe it again once they are",
            ),
            RetranscribeError::Recording => f.write_str(
                "a recording or a dictation is in progress; transcribe this meeting again once it ends",
            ),
            RetranscribeError::Busy(other) => {
                write!(f, "meeting {other} is being transcribed again; wait for it or stop it")
            }
            RetranscribeError::Stopped => f.write_str("stopped before it began"),
            RetranscribeError::Invalid(message) => f.write_str(message),
            RetranscribeError::ShuttingDown => f.write_str("the daemon is shutting down"),
            RetranscribeError::Internal(e) => write!(f, "{e}"),
        }
    }
}

impl From<StartError> for RetranscribeError {
    fn from(e: StartError) -> Self {
        match e {
            StartError::Invalid(message) => RetranscribeError::Invalid(message),
            StartError::Internal(e) => RetranscribeError::Internal(e),
            StartError::ShuttingDown => RetranscribeError::ShuttingDown,
            StartError::Stopped => RetranscribeError::Stopped,
            StartError::Busy(_) | StartError::Dictating => RetranscribeError::Recording,
        }
    }
}

/// What a run that got going tells its caller.
#[derive(Debug, serde::Serialize)]
pub struct RetranscribeStarted {
    pub id: String,
    pub stt_provider: String,
    /// The length of the meeting's tracks, added together.
    pub total_ms: u64,
}

/// A run in progress, as `GET /health` reports it.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct RetranscribeStatus {
    pub session: String,
    pub done_ms: u64,
    pub total_ms: u64,
}

/// The run in progress: how to stop it, and how far it has got.
pub(super) struct Job {
    session: String,
    stop: AtomicBool,
    /// Stopped to make way for a meeting or a dictation, not by its user.
    gave_way: AtomicBool,
    done_ms: AtomicU64,
    total_ms: u64,
}

/// How a run ended.
enum End {
    /// The new transcript, this many lines, took the old one's place.
    Replaced(usize),
    Stopped,
    Failed(String),
}

/// Frees a run's place and says how it ended, however it ends, a panic
/// included.
struct JobSlot {
    engine: Arc<Engine>,
    job: Arc<Job>,
    end: End,
    /// Set once the run transcribes on a graphics card.
    gpu: Option<GpuMark>,
}

impl Drop for JobSlot {
    fn drop(&mut self) {
        // Before the place frees: a start waiting on it sets a marker of its own.
        self.gpu = None;
        *self.engine.retranscription.lock().unwrap() = None;
        let (outcome, message, lines) = match &self.end {
            End::Replaced(lines) => ("replaced", None, *lines),
            End::Stopped => {
                let gave_way = self.job.gave_way.load(Ordering::Relaxed);
                let why = gave_way.then(|| "a recording or a dictation started".to_string());
                ("stopped", why, 0)
            }
            End::Failed(message) => ("failed", Some(message.clone()), 0),
        };
        let _ = self
            .engine
            .important_tx
            .send(WsEvent::RetranscribeFinished {
                session: self.job.session.clone(),
                outcome,
                message,
                lines,
            });
    }
}

/// One saved track of a meeting.
struct Track {
    channel: ChannelId,
    path: PathBuf,
    duration_ms: u64,
}

/// Everything a run needs that can fail before any audio is read.
struct Prepared {
    provider: Arc<dyn SttProvider>,
    language: String,
    redact_pii: bool,
    gpu: Option<GpuMark>,
}

impl Engine {
    /// The run in progress, if there is one.
    pub fn retranscription(&self) -> Option<RetranscribeStatus> {
        let running = self.retranscription.lock().unwrap();
        running.as_ref().map(|job| RetranscribeStatus {
            session: job.session.clone(),
            done_ms: job.done_ms.load(Ordering::Relaxed),
            total_ms: job.total_ms,
        })
    }

    /// Transcribe `id` again from its retained audio. Answers once the
    /// provider is loaded and the run is under way, as a meeting's start
    /// does; how it ends is announced as `retranscribe_finished`.
    ///
    /// Runs in a task of its own: a caller that goes away only stops waiting.
    pub async fn start_retranscription(
        self: &Arc<Self>,
        id: &str,
        params: RetranscribeParams,
    ) -> std::result::Result<RetranscribeStarted, RetranscribeError> {
        let store = self.store.clone();
        let wanted = id.to_string();
        let session = crate::api::off_runtime(move || store.get_session(&wanted))
            .await
            .map_err(RetranscribeError::Internal)?
            .ok_or(RetranscribeError::NotFound)?;
        let sessions_root = self.data_root.join("sessions");
        let tracks =
            crate::api::off_runtime(move || Ok(retained_tracks(&session.meta, &sessions_root)))
                .await
                .map_err(RetranscribeError::Internal)?;
        if tracks.is_empty() {
            return Err(RetranscribeError::NoAudio);
        }
        let job = Arc::new(Job {
            session: id.to_string(),
            stop: AtomicBool::new(false),
            gave_way: AtomicBool::new(false),
            done_ms: AtomicU64::new(0),
            total_ms: tracks.iter().map(|t| t.duration_ms).sum(),
        });
        {
            // Order: this lock, then the lifecycle's. A start takes its slot
            // and then looks here (`end_retranscription`), so whichever of
            // the two comes second sees the first.
            let mut running = self.retranscription.lock().unwrap();
            if let Some(other) = running.as_ref() {
                return Err(RetranscribeError::Busy(other.session.clone()));
            }
            match self.lifecycle.lock().unwrap().free() {
                Ok(()) => {}
                Err(LifecycleError::ShuttingDown) => return Err(RetranscribeError::ShuttingDown),
                Err(_) => return Err(RetranscribeError::Recording),
            }
            *running = Some(job.clone());
        }
        let (started_tx, started_rx) = oneshot::channel();
        let engine = self.clone();
        tokio::spawn(async move {
            let mut slot = JobSlot {
                engine: engine.clone(),
                job,
                end: End::Failed("the run stopped unexpectedly".to_string()),
                gpu: None,
            };
            let prepared = match engine
                .prepare_retranscription(&slot.job, &tracks, params)
                .await
            {
                Ok(prepared) => prepared,
                Err(e) => {
                    slot.end = match e {
                        RetranscribeError::Stopped => End::Stopped,
                        _ => End::Failed(e.to_string()),
                    };
                    // Before replying: the place must be free when the caller
                    // hears why.
                    drop(slot);
                    let _ = started_tx.send(Err(e));
                    return;
                }
            };
            let Prepared {
                provider,
                language,
                redact_pii,
                gpu,
            } = prepared;
            slot.gpu = gpu;
            let started = RetranscribeStarted {
                id: slot.job.session.clone(),
                stt_provider: provider.id().to_string(),
                total_ms: slot.job.total_ms,
            };
            let _ = engine.important_tx.send(WsEvent::RetranscribeStarted {
                session: started.id.clone(),
                stt_provider: started.stt_provider.clone(),
                total_ms: started.total_ms,
            });
            let _ = started_tx.send(Ok(started));
            slot.end = engine
                .transcribe_saved(&slot.job, &tracks, provider, &language, redact_pii)
                .await;
        });
        match started_rx.await {
            Ok(outcome) => outcome,
            // The task panicked; its slot has freed the place.
            Err(_) => Err(RetranscribeError::Internal(Error::Stt(
                "the run's start panicked".to_string(),
            ))),
        }
    }

    /// Stop the run on `id`. False when that is not the meeting being
    /// transcribed. The transcript it had stays.
    pub fn stop_retranscription(&self, id: &str) -> bool {
        let running = self.retranscription.lock().unwrap();
        match running.as_ref() {
            Some(job) if job.session == id => {
                job.stop.store(true, Ordering::Relaxed);
                true
            }
            _ => false,
        }
    }

    /// End whatever run is in progress, and wait until it has let go of its
    /// provider and its place. For a meeting or dictation that is starting
    /// (`gave_way`), which needs the processor or the card to itself, and for
    /// shutdown, which must not leave the card marked as in use.
    pub(crate) async fn end_retranscription(&self, gave_way: bool) {
        loop {
            match self.retranscription.lock().unwrap().as_ref() {
                Some(job) => {
                    job.gave_way.fetch_or(gave_way, Ordering::Relaxed);
                    job.stop.store(true, Ordering::Relaxed);
                }
                None => return,
            }
            tokio::time::sleep(LET_GO_POLL).await;
        }
    }

    /// Whether the run may go ahead at all, then settings, provider and ledger
    /// row, as a meeting's start resolves them. A stop ends the wait for a model
    /// that is still downloading or loading.
    async fn prepare_retranscription(
        &self,
        job: &Job,
        tracks: &[Track],
        params: RetranscribeParams,
    ) -> std::result::Result<Prepared, RetranscribeError> {
        let id = job.session.as_str();
        // The check below can't see these, and a new transcript would leave
        // them with none to join.
        if self.unsaved().contains_key(id) {
            return Err(RetranscribeError::Unsaved);
        }
        // Checked again against what was really read once that is known, but a
        // run that can only be refused then shouldn't load a model, or send
        // anyone the audio, first.
        let (store, session) = (self.store.clone(), id.to_string());
        let old = crate::api::off_runtime(move || store.get_segments(&session))
            .await
            .map_err(RetranscribeError::Internal)?;
        let lengths: Vec<_> = tracks.iter().map(|t| (t.channel, t.duration_ms)).collect();
        if !reaches(&lengths, &old) {
            return Err(RetranscribeError::AudioIncomplete);
        }
        let store = self.store.clone();
        // Unreadable settings stop the run, as they stop a meeting: going on
        // without them would drop redaction.
        let settings = crate::api::off_runtime(move || store.all_settings())
            .await
            .map_err(RetranscribeError::Internal)?;
        let setting_str = |key: &str| {
            settings
                .get(key)
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        };
        let provider_id = params
            .stt_provider
            .or_else(|| setting_str("default_provider"))
            .unwrap_or_else(|| self.cfg.stt.provider.clone());
        let redact_pii = settings
            .get("redact_pii")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut provider_cfg = self.cfg.clone();
        if let Some(model) = setting_str("whisper_model") {
            provider_cfg.stt.whisper_local.model = model;
        }
        if let Some(use_gpu) = settings.get("use_gpu").and_then(|v| v.as_bool()) {
            provider_cfg.stt.whisper_local.use_gpu = use_gpu;
        }
        let language = setting_str("stt_language").unwrap_or_else(|| self.cfg.stt.language.clone());
        auricle_stt::check_language(&provider_id, &language)
            .map_err(|e| RetranscribeError::Invalid(e.to_string()))?;

        let provider = tokio::select! {
            provider = self.provider_for(&provider_id, &provider_cfg, id) => provider?,
            () = raised(&job.stop) => return Err(RetranscribeError::Stopped),
        };
        // A streaming session is built around speech arriving as it is
        // spoken: its clock, its keep-alives and its outage buffer.
        if provider.kind() == SttKind::CloudStreaming {
            return Err(RetranscribeError::Invalid(format!(
                "{} transcribes live speech only; choose another provider for saved audio",
                provider.id()
            )));
        }
        // Ahead of the first read, so no audio leaves for the cloud without
        // its row.
        let dest = if provider.kind() == SttKind::Local {
            ("local", None)
        } else {
            crate::egress::stt_egress(provider.id(), &provider_cfg)
        };
        crate::egress::record(
            &self.store,
            Some(id),
            "audio",
            dest,
            provider.id(),
            None,
            Some("saved audio"),
        )
        .map_err(RetranscribeError::Internal)?;
        let gpu = provider
            .gpu()
            .and_then(|gpu| GpuMark::set(&self.data_root, gpu));
        Ok(Prepared {
            provider,
            language,
            redact_pii,
            gpu,
        })
    }

    /// Every track through the provider, then the lines of all of them in
    /// place of the old transcript.
    async fn transcribe_saved(
        &self,
        job: &Job,
        tracks: &[Track],
        provider: Arc<dyn SttProvider>,
        language: &str,
        redact_pii: bool,
    ) -> End {
        let id = job.session.as_str();
        let cfg = SessionCfg {
            session_id: id.to_string(),
            language: language.to_string(),
        };
        let mut finals = Vec::new();
        let mut read = Vec::new();
        let mut before_ms = 0;
        for track in tracks {
            let session = match provider.start_session(&cfg).await {
                Ok(session) => session,
                Err(e) => return End::Failed(e.to_string()),
            };
            let run = TrackRun {
                job,
                before_ms,
                events: &self.partial_tx,
            };
            match run.transcribe(track, session).await {
                Ok((mut heard, read_ms)) => {
                    finals.append(&mut heard);
                    read.push((track.channel, read_ms));
                }
                Err(end) => return end,
            }
            before_ms += track.duration_ms;
        }
        let (lines, bleed_finals) = assemble(
            id,
            finals,
            self.cfg.stt.drop_mic_bleed,
            redact_pii,
            provider.id(),
        );
        // The last moment a stop can still keep the old transcript.
        if job.stop.load(Ordering::Relaxed) {
            return End::Stopped;
        }
        let store = self.store.clone();
        let (session, provider_id) = (id.to_string(), provider.id().to_string());
        let replaced = crate::api::off_runtime(move || {
            let old = store.get_segments(&session)?;
            // Silence where there were lines says the audio could not be
            // read as it was, not that the meeting was silent.
            if lines.is_empty() && !old.is_empty() {
                return Ok(Err("no speech was heard in the saved audio"));
            }
            if !reaches(&read, &old) {
                return Ok(Err(AUDIO_INCOMPLETE));
            }
            let found = store.replace_transcript(
                &session,
                &provider_id,
                &lines,
                bleed_finals,
                unix_secs(),
            )?;
            Ok(Ok((found, lines.len())))
        })
        .await;
        match replaced {
            Ok(Ok((true, lines))) => End::Replaced(lines),
            Ok(Ok((false, _))) => End::Failed("the meeting was deleted".to_string()),
            Ok(Err(why)) => End::Failed(why.to_string()),
            Err(e) => End::Failed(format!("the new transcript could not be saved: {e}")),
        }
    }
}

/// The tracks of a meeting that are on disk and in the format this engine
/// writes, the far side first.
///
/// The paths come from the database, and this audio may be about to leave for
/// a cloud provider: as for playback, a file counts only if it resolves to
/// somewhere under this engine's sessions directory, and the resolved path is
/// the one that is read.
fn retained_tracks(meta: &serde_json::Value, sessions_root: &std::path::Path) -> Vec<Track> {
    let Ok(root) = std::fs::canonicalize(sessions_root) else {
        return Vec::new();
    };
    [(ChannelId::Loopback, "loopback"), (ChannelId::Mic, "mic")]
        .into_iter()
        .filter_map(|(channel, key)| {
            let path = std::fs::canonicalize(meta["audio"][key].as_str()?).ok()?;
            if !path.starts_with(&root) {
                return None;
            }
            let reader = hound::WavReader::open(&path).ok()?;
            if reader.spec() != WAV_SPEC {
                return None;
            }
            Some(Track {
                channel,
                duration_ms: samples_to_ms(reader.duration() as u64),
                path,
            })
        })
        .collect()
}

/// Whether `audio`, how much each channel has, takes in all of `old`. A channel
/// with lines and no audio at all is one whose track is missing or won't open.
fn reaches(audio: &[(ChannelId, u64)], old: &[SegmentRow]) -> bool {
    old.iter().all(|line| {
        audio.iter().any(|(channel, ms)| {
            channel_code(*channel) == line.channel
                && line.t_start_ms <= (ms + TRACK_SLACK_MS) as i64
        })
    })
}

fn samples_to_ms(samples: u64) -> u64 {
    samples * 1000 / TARGET_RATE_HZ as u64
}

/// One track's pass through the pipeline and a session of its own.
struct TrackRun<'a> {
    job: &'a Job,
    /// The length of the tracks done before this one.
    before_ms: u64,
    events: &'a tokio::sync::broadcast::Sender<WsEvent>,
}

impl TrackRun<'_> {
    /// Read the track as fast as the session takes it, and return its finals
    /// and how much of it there was to read.
    ///
    /// A live meeting feeds every chunk and lets a session that falls behind
    /// shed. Here nothing is in a hurry, so a chunk is fed only once the
    /// session has room for it, and every one is transcribed. Finals only:
    /// nobody is watching the words arrive. The file is padded so that its
    /// position is session time, so the lines land where the old ones were.
    async fn transcribe(
        &self,
        track: &Track,
        mut session: Box<dyn SttSession>,
    ) -> std::result::Result<(Vec<Segment>, u64), End> {
        let failed = |what: &str, e: &dyn std::fmt::Display| End::Failed(format!("{what}: {e}"));
        let mut reader = hound::WavReader::open(&track.path)
            .map_err(|e| failed("the saved audio could not be opened", &e))?;
        let detector =
            SileroDetector::new().map_err(|e| failed("the speech detector did not load", &e))?;
        let mut pipeline = ChannelPipeline::new(
            &self.job.session,
            track.channel,
            detector,
            &dictation_pipeline(),
        );
        let mut samples = reader.samples::<i16>();
        let mut finals = Vec::new();
        let mut read: u64 = 0;
        let mut said: Option<Instant> = None;
        loop {
            // A sample that won't read ends the track there: a recording cut
            // short by a crash has a header that promises more than it holds.
            let block: Vec<f32> = samples
                .by_ref()
                .take(BLOCK_SAMPLES)
                .map_while(|s| s.ok())
                .map(|s| s as f32 / 32768.0)
                .collect();
            if block.is_empty() {
                break;
            }
            read += block.len() as u64;
            let chunks = pipeline.push_batch(&block, samples_to_ms(read));
            self.feed(session.as_mut(), chunks, &mut finals).await?;
            let done_ms = self.before_ms + samples_to_ms(read);
            self.job.done_ms.store(done_ms, Ordering::Relaxed);
            if said.is_none_or(|at| at.elapsed() >= PROGRESS_EVERY) {
                said = Some(Instant::now());
                let _ = self.events.send(WsEvent::RetranscribeProgress {
                    session: self.job.session.clone(),
                    done_ms,
                    total_ms: self.job.total_ms,
                });
            }
            // The detector runs on this thread; let other tasks have it.
            tokio::task::yield_now().await;
        }
        self.feed(session.as_mut(), pipeline.flush(), &mut finals)
            .await?;
        // Wait out what is still queued or being worked on, where a stop can
        // still end it. `finish` then has nothing left to wait for.
        self.wait_for_room(session.as_mut(), 1, &mut finals).await?;
        match tokio::time::timeout(FINISH_TIMEOUT, session.finish()).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(End::Failed(e.to_string())),
            Err(_) => {
                return Err(End::Failed(
                    "the transcription service stopped answering".to_string(),
                ))
            }
        }
        while let Some(event) = session.next_event().await {
            take(event, &mut finals)?;
        }
        Ok((finals, samples_to_ms(read)))
    }

    /// Feed the finals among `chunks`, each once the session has room.
    async fn feed(
        &self,
        session: &mut dyn SttSession,
        chunks: Vec<auricle_core::AudioChunk>,
        finals: &mut Vec<Segment>,
    ) -> std::result::Result<(), End> {
        if self.job.stop.load(Ordering::Relaxed) {
            return Err(End::Stopped);
        }
        for chunk in chunks {
            if chunk.kind != ChunkKind::Final {
                continue;
            }
            self.wait_for_room(session, MAX_BACKLOG, finals).await?;
            session
                .feed(chunk)
                .await
                .map_err(|e| End::Failed(e.to_string()))?;
        }
        Ok(())
    }

    /// Read the session's events until it holds fewer than `limit` chunks.
    async fn wait_for_room(
        &self,
        session: &mut dyn SttSession,
        limit: usize,
        finals: &mut Vec<Segment>,
    ) -> std::result::Result<(), End> {
        while session.backlog() >= limit {
            if self.job.stop.load(Ordering::Relaxed) {
                return Err(End::Stopped);
            }
            match tokio::time::timeout(BACKLOG_POLL, session.next_event()).await {
                Ok(Some(event)) => take(event, finals)?,
                // The worker has gone, and said why in its last event.
                Ok(None) => {
                    return Err(End::Failed(
                        "the transcription service stopped answering".to_string(),
                    ))
                }
                Err(_) => {}
            }
        }
        Ok(())
    }
}

/// Keep a final. Any error is a piece of audio that got no text, which a
/// live meeting notes and carries on from; here it ends the run, so that a
/// transcript with a hole never replaces one without.
fn take(event: SttEvent, finals: &mut Vec<Segment>) -> std::result::Result<(), End> {
    match event {
        SttEvent::Final(segment) => finals.push(segment),
        SttEvent::Partial(_) => {}
        SttEvent::Error(message) => return Err(End::Failed(message)),
    }
    Ok(())
}

/// Both tracks' finals as one transcript, through the assembler a live
/// meeting uses: overlaps trimmed, and mic lines that only repeat the far
/// side dropped, here with every far-side line already in hand.
fn assemble(
    session: &str,
    mut finals: Vec<Segment>,
    drop_mic_bleed: bool,
    redact_pii: bool,
    provider: &str,
) -> (Vec<SegmentRow>, u64) {
    // A mic line is checked against the far-side lines that began no later
    // than it did, so those go in first. The sort is stable: each track's
    // own lines stay in the order they were heard.
    finals.sort_by_key(|f| (f.t_start_ms, f.channel == ChannelId::Mic));
    let mut assembler = Assembler::new(session);
    assembler.set_drop_mic_bleed(drop_mic_bleed);
    let mut lines = Vec::new();
    for segment in finals {
        let Some(PipelineEvent::Transcript(line)) = assembler.ingest(SttEvent::Final(segment))
        else {
            continue;
        };
        lines.push(SegmentRow {
            channel: channel_code(line.channel),
            speaker: line.speaker,
            t_start_ms: line.t_start_ms as i64,
            t_end_ms: line.t_end_ms as i64,
            text: if redact_pii {
                crate::redact::redact(&line.text)
            } else {
                line.text
            },
            provider: provider.to_string(),
        });
    }
    (lines, assembler.bleed_finals())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(channel: ChannelId, t_start_ms: u64, text: &str) -> Segment {
        Segment {
            channel,
            t_start_ms,
            t_end_ms: t_start_ms + 3_000,
            text: text.to_string(),
        }
    }

    #[test]
    fn a_mic_line_that_repeats_the_far_side_goes_whichever_track_was_read_first() {
        let line = "we should move the launch to the second week of March";
        let reply = "that works for me, I will tell the team today";
        // The mic hears the far side through the speakers, a moment late.
        let mic = [
            said(ChannelId::Mic, 1_200, line),
            said(ChannelId::Mic, 6_000, reply),
        ];
        let far = [said(ChannelId::Loopback, 1_000, line)];
        for finals in [[&mic[..], &far[..]].concat(), [&far[..], &mic[..]].concat()] {
            let (lines, bleed_finals) = assemble("s", finals, true, false, "fake");
            let heard: Vec<(u8, &str)> =
                lines.iter().map(|l| (l.channel, l.text.as_str())).collect();
            assert_eq!(heard, [(1, line), (0, reply)]);
            assert_eq!(bleed_finals, 1);
            assert!(lines.iter().all(|l| l.provider == "fake"));
        }
    }

    #[test]
    fn redaction_applies_to_the_new_lines() {
        let finals = vec![said(ChannelId::Mic, 0, "write to me at ana@example.com")];
        let (lines, _) = assemble("s", finals, true, true, "fake");
        assert!(
            !lines[0].text.contains("ana@example.com"),
            "{}",
            lines[0].text
        );
    }
}
