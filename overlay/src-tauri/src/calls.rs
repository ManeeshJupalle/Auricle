//! Offer to record when a call starts.
//!
//! On unless the tray's Offer to record calls is unticked, and then nothing
//! here runs at all. While it is on, the overlay asks Windows every two
//! seconds which programs have a microphone stream running. The answer is a
//! list of process ids from the audio session API: no device is opened and
//! no sound is read. When one of the call apps below has held a stream for a
//! few seconds, a small prompt offers to record. Nothing is recorded unless
//! the user says so, and a call gets one offer.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures_util::future::{AbortHandle, Abortable};
use tauri::Manager;

use crate::{engine, offer, AppState};

/// How often Windows is asked who is on the microphone.
const TICK: Duration = Duration::from_secs(2);
/// How long a call app must hold the microphone to count as a call. A
/// shorter use is a device test or a voice message.
const HOLD: Duration = Duration::from_secs(4);
/// How long the offer stays up with no answer.
const ASK_FOR: Duration = Duration::from_secs(25);
/// Off the microphone this long with the offer up, and the call is over.
const LEFT: Duration = Duration::from_secs(6);
/// Off the microphone this long, and the next use is a new call. Long
/// enough that a change of device mid-call, or a short stretch muted in an
/// app that lets go of the microphone to mute, is still the same call.
const GAP: Duration = Duration::from_secs(60);
/// How far up a program's parents to look for a call app.
const PARENTS: usize = 4;

/// The programs whose use of the microphone is taken for a call, by exe
/// name in lower case, and what the offer calls them. A browser is here for
/// the calls made in one, which makes it the loosest entry: any page that
/// listens for a few seconds gets an offer.
const CALL_APPS: &[(&str, &str)] = &[
    ("zoom.exe", "Zoom"),
    ("ms-teams.exe", "Microsoft Teams"),
    ("teams.exe", "Microsoft Teams"),
    ("slack.exe", "Slack"),
    ("discord.exe", "Discord"),
    ("ciscocollabhost.exe", "Webex"),
    ("webexmta.exe", "Webex"),
    ("atmgr.exe", "Webex"),
    ("whatsapp.exe", "WhatsApp"),
    ("whatsapp.root.exe", "WhatsApp"),
    ("telegram.exe", "Telegram"),
    ("signal.exe", "Signal"),
    ("chrome.exe", "Chrome"),
    ("msedge.exe", "Edge"),
    ("firefox.exe", "Firefox"),
    ("brave.exe", "Brave"),
    ("opera.exe", "Opera"),
    ("vivaldi.exe", "Vivaldi"),
    ("arc.exe", "Arc"),
];

/// The call app among the programs on the microphone, if one is. Each
/// holder comes with its parents, nearest first: an app built on a web view
/// (Teams is one) listens through a helper process that carries the web
/// view's name, and the app is the helper's parent or grandparent.
fn call_app(holders: &[Vec<String>]) -> Option<&'static str> {
    holders.iter().flatten().find_map(|exe| {
        CALL_APPS
            .iter()
            .find(|(name, _)| name == exe)
            .map(|(_, shown)| *shown)
    })
}

/// The exe names of `pid` and of its parents, nearest first. `processes`
/// maps a process id to its parent's and to its exe name.
fn lineage(processes: &HashMap<u32, (u32, String)>, pid: u32) -> Vec<String> {
    let mut names = Vec::new();
    let mut at = pid;
    for _ in 0..=PARENTS {
        let Some((parent, name)) = processes.get(&at) else {
            break;
        };
        names.push(name.clone());
        if *parent == 0 || *parent == at {
            break;
        }
        at = *parent;
    }
    names
}

/// What the engine is doing, as far as an offer is concerned.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Engine {
    Idle,
    Recording,
    /// Stopping a recording, or not answering.
    Busy,
}

#[derive(Debug, PartialEq)]
enum Effect {
    /// Offer to record; the name is the call app's.
    Ask(&'static str),
    /// Take the offer down.
    Withdraw,
}

#[derive(Debug, Default, PartialEq)]
enum Phase {
    /// No call app is on the microphone.
    #[default]
    Quiet,
    /// One came on at `since`: not yet long enough to be a call.
    Hearing { since: Instant },
    /// The offer is up.
    Asking { until: Instant, heard: Instant },
    /// This call has had its offer, or needed none. Nothing more until it
    /// is over.
    Settled { heard: Instant },
}

/// Decides when to offer. One call is one stretch of a call app on the
/// microphone, and gets at most one offer.
#[derive(Debug, Default)]
struct Watch {
    phase: Phase,
}

impl Watch {
    /// Whether the next step turns on what the engine is doing.
    fn needs_engine(&self) -> bool {
        matches!(self.phase, Phase::Hearing { .. } | Phase::Asking { .. })
    }

    /// One look at the microphone: `app` is the call app on it, if any.
    fn step(&mut self, now: Instant, app: Option<&'static str>, engine: Engine) -> Option<Effect> {
        match (&mut self.phase, app) {
            (Phase::Quiet, None) => None,
            (Phase::Quiet, Some(_)) => {
                self.phase = Phase::Hearing { since: now };
                None
            }
            (Phase::Hearing { .. }, None) => {
                self.phase = Phase::Quiet;
                None
            }
            (Phase::Hearing { since }, Some(app)) => {
                if now.duration_since(*since) < HOLD {
                    return None;
                }
                match engine {
                    Engine::Idle => {
                        self.phase = Phase::Asking {
                            until: now + ASK_FOR,
                            heard: now,
                        };
                        Some(Effect::Ask(app))
                    }
                    // Already being recorded. Asked later, once that
                    // recording was stopped, the offer would only nag.
                    Engine::Recording => {
                        self.phase = Phase::Settled { heard: now };
                        None
                    }
                    Engine::Busy => None,
                }
            }
            (Phase::Asking { until, heard }, app) => {
                if app.is_some() {
                    *heard = now;
                }
                if now.duration_since(*heard) >= LEFT {
                    self.phase = Phase::Quiet;
                    Some(Effect::Withdraw)
                } else if now >= *until || engine != Engine::Idle {
                    self.phase = Phase::Settled { heard: *heard };
                    Some(Effect::Withdraw)
                } else {
                    None
                }
            }
            (Phase::Settled { heard }, Some(_)) => {
                *heard = now;
                None
            }
            (Phase::Settled { heard }, None) => {
                if now.duration_since(*heard) >= GAP {
                    self.phase = Phase::Quiet;
                }
                None
            }
        }
    }

    /// The user picked one of the offer's buttons. False when no offer was
    /// up: a second click, or one that lost to the offer being withdrawn.
    fn answered(&mut self) -> bool {
        let Phase::Asking { heard, .. } = self.phase else {
            return false;
        };
        self.phase = Phase::Settled { heard };
        true
    }
}

/// The watcher, which runs only while the switch is on.
#[derive(Default)]
pub struct Calls {
    task: Mutex<Option<AbortHandle>>,
    watch: Mutex<Watch>,
}

/// Turn the watching on or off. Turning it on builds the offer's window, so
/// a failure there is heard now and not at the first call.
/// `hidden_from_share` says whether Auricle's windows are being kept out of
/// screen shares. Not for the main thread once the app is running: building
/// a window from there can hang.
pub fn switch(app: &tauri::AppHandle, on: bool, hidden_from_share: bool) -> Result<(), String> {
    let calls = app.state::<Calls>();
    let mut task = calls.task.lock().unwrap();
    if let Some(running) = task.take() {
        running.abort();
    }
    *calls.watch.lock().unwrap() = Watch::default();
    offer::hide(app);
    if on {
        offer::build(app, hidden_from_share)?;
        let (handle, registration) = AbortHandle::new_pair();
        tauri::async_runtime::spawn(Abortable::new(run(app.clone()), registration));
        *task = Some(handle);
    }
    Ok(())
}

async fn run(app: tauri::AppHandle) {
    loop {
        tokio::time::sleep(TICK).await;
        let on_mic = tauri::async_runtime::spawn_blocking(|| call_app(&os::mic_holders()))
            .await
            .ok()
            .flatten();
        let calls = app.state::<Calls>();
        let needs_engine = calls.watch.lock().unwrap().needs_engine();
        let engine = if needs_engine {
            engine_now(&app).await
        } else {
            Engine::Busy
        };
        let effect = calls
            .watch
            .lock()
            .unwrap()
            .step(Instant::now(), on_mic, engine);
        match effect {
            Some(Effect::Ask(name)) => offer::show(&app, offer::asking(name)),
            Some(Effect::Withdraw) => offer::hide(&app),
            None => {}
        }
    }
}

async fn engine_now(app: &tauri::AppHandle) -> Engine {
    let state = app.state::<AppState>();
    match engine::probe(&state.http, state.base_url()).await {
        engine::Probe::Engine(health) => match health["state"].as_str() {
            Some("idle") => Engine::Idle,
            Some("recording") => Engine::Recording,
            _ => Engine::Busy,
        },
        _ => Engine::Busy,
    }
}

/// The user picked one of the offer's buttons.
pub async fn answer(app: &tauri::AppHandle, record: bool) {
    if !app.state::<Calls>().watch.lock().unwrap().answered() {
        return;
    }
    if !record {
        offer::hide(app);
        return;
    }
    offer::show(app, offer::starting());
    let state = app.state::<AppState>();
    match crate::run_tray_action(&state.http, state.base_url(), "start").await {
        Ok(()) => offer::show(app, offer::recording()),
        Err(e) => {
            offer::hide(app);
            crate::notify(app, format!("The recording did not start: {e}"));
        }
    }
}

#[cfg(windows)]
mod os {
    use std::collections::HashMap;

    use windows::core::Interface;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Media::Audio::{
        eCapture, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2,
        IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    /// Balances a `CoInitializeEx` that took.
    struct Com(bool);

    impl Drop for Com {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: pairs with the successful initialize on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    /// Every program with a microphone stream running, each as its exe name
    /// followed by its parents'. Empty when Windows won't say.
    pub fn mic_holders() -> Vec<Vec<String>> {
        let pids = streaming_pids().unwrap_or_default();
        if pids.is_empty() {
            return Vec::new();
        }
        let processes = processes();
        pids.into_iter()
            .map(|pid| super::lineage(&processes, pid))
            .collect()
    }

    /// The process behind each running stream on any microphone. A device
    /// that won't answer is skipped, so it can't hide the others.
    fn streaming_pids() -> windows::core::Result<Vec<u32>> {
        let mut pids = Vec::new();
        // SAFETY: COM calls on interfaces obtained right here, on a thread
        // that has COM for as long as they live.
        unsafe {
            // Declared first, so it goes after every interface below. A
            // thread already in the other mode refuses, and serves as well.
            let _com = Com(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let mics = devices.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
            for i in 0..mics.GetCount()? {
                let manager = mics
                    .Item(i)
                    .and_then(|mic| mic.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None));
                let Ok(sessions) = manager.and_then(|m| m.GetSessionEnumerator()) else {
                    continue;
                };
                for j in 0..sessions.GetCount().unwrap_or(0) {
                    let Ok(session) = sessions.GetSession(j) else {
                        continue;
                    };
                    if !matches!(session.GetState(), Ok(s) if s == AudioSessionStateActive) {
                        continue;
                    }
                    let pid = session
                        .cast::<IAudioSessionControl2>()
                        .and_then(|session| session.GetProcessId());
                    if let Ok(pid) = pid {
                        pids.push(pid);
                    }
                }
            }
        }
        Ok(pids)
    }

    /// Every process: its parent's id and its exe name in lower case.
    fn processes() -> HashMap<u32, (u32, String)> {
        let mut all = HashMap::new();
        // SAFETY: the entry is sized as the calls require, and the snapshot
        // is closed once read.
        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return all;
            };
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut more = Process32FirstW(snapshot, &mut entry);
            while more.is_ok() {
                let name = &entry.szExeFile;
                let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                all.insert(
                    entry.th32ProcessID,
                    (
                        entry.th32ParentProcessID,
                        String::from_utf16_lossy(&name[..len]).to_lowercase(),
                    ),
                );
                more = Process32NextW(snapshot, &mut entry);
            }
            let _ = CloseHandle(snapshot);
        }
        all
    }
}

#[cfg(not(windows))]
mod os {
    pub fn mic_holders() -> Vec<Vec<String>> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// A watch that has just put its offer up for Zoom, and when.
    fn asking() -> (Watch, Instant) {
        let mut watch = Watch::default();
        let t0 = Instant::now();
        assert_eq!(watch.step(t0, Some("Zoom"), Engine::Idle), None);
        assert_eq!(watch.step(t0 + secs(2), Some("Zoom"), Engine::Idle), None);
        assert_eq!(
            watch.step(t0 + secs(4), Some("Zoom"), Engine::Idle),
            Some(Effect::Ask("Zoom"))
        );
        (watch, t0 + secs(4))
    }

    #[test]
    fn a_call_app_that_stays_on_the_mic_gets_one_offer() {
        let (mut watch, at) = asking();
        for n in 1..=5 {
            assert_eq!(
                watch.step(at + secs(2 * n), Some("Zoom"), Engine::Idle),
                None
            );
        }
    }

    #[test]
    fn a_short_use_of_the_mic_is_not_a_call() {
        let mut watch = Watch::default();
        let t0 = Instant::now();
        assert_eq!(watch.step(t0, Some("Chrome"), Engine::Idle), None);
        assert_eq!(watch.step(t0 + secs(2), None, Engine::Idle), None);
        // Back on: the four seconds start over.
        assert_eq!(watch.step(t0 + secs(4), Some("Chrome"), Engine::Idle), None);
        assert_eq!(watch.step(t0 + secs(6), Some("Chrome"), Engine::Idle), None);
        assert_eq!(
            watch.step(t0 + secs(8), Some("Chrome"), Engine::Idle),
            Some(Effect::Ask("Chrome"))
        );
    }

    #[test]
    fn a_call_already_being_recorded_gets_no_offer_even_once_that_stops() {
        let mut watch = Watch::default();
        let t0 = Instant::now();
        watch.step(t0, Some("Zoom"), Engine::Recording);
        assert_eq!(
            watch.step(t0 + secs(4), Some("Zoom"), Engine::Recording),
            None
        );
        assert!(!watch.needs_engine());
        // The recording was stopped by hand mid-call.
        for n in 3..=10 {
            assert_eq!(
                watch.step(t0 + secs(2 * n), Some("Zoom"), Engine::Idle),
                None
            );
        }
    }

    #[test]
    fn an_engine_that_is_busy_is_asked_again_and_the_offer_follows() {
        let mut watch = Watch::default();
        let t0 = Instant::now();
        watch.step(t0, Some("Zoom"), Engine::Busy);
        assert_eq!(watch.step(t0 + secs(4), Some("Zoom"), Engine::Busy), None);
        assert!(watch.needs_engine());
        assert_eq!(
            watch.step(t0 + secs(6), Some("Zoom"), Engine::Idle),
            Some(Effect::Ask("Zoom"))
        );
    }

    #[test]
    fn an_offer_nobody_answers_comes_down_and_is_not_made_again() {
        let (mut watch, at) = asking();
        assert_eq!(watch.step(at + secs(24), Some("Zoom"), Engine::Idle), None);
        assert_eq!(
            watch.step(at + secs(26), Some("Zoom"), Engine::Idle),
            Some(Effect::Withdraw)
        );
        assert_eq!(watch.step(at + secs(28), Some("Zoom"), Engine::Idle), None);
        assert!(!watch.answered(), "nothing is up to answer");
    }

    #[test]
    fn the_offer_comes_down_when_the_call_app_leaves_the_mic() {
        let (mut watch, at) = asking();
        // A gap shorter than six seconds is a change of device.
        assert_eq!(watch.step(at + secs(2), None, Engine::Idle), None);
        assert_eq!(watch.step(at + secs(4), Some("Zoom"), Engine::Idle), None);
        assert_eq!(watch.step(at + secs(6), None, Engine::Idle), None);
        assert_eq!(watch.step(at + secs(8), None, Engine::Idle), None);
        assert_eq!(
            watch.step(at + secs(10), None, Engine::Idle),
            Some(Effect::Withdraw)
        );
        // It was no call, so the next one is offered.
        assert_eq!(watch.step(at + secs(12), Some("Zoom"), Engine::Idle), None);
        assert_eq!(
            watch.step(at + secs(16), Some("Zoom"), Engine::Idle),
            Some(Effect::Ask("Zoom"))
        );
    }

    #[test]
    fn the_offer_comes_down_when_a_recording_starts_some_other_way() {
        let (mut watch, at) = asking();
        assert_eq!(
            watch.step(at + secs(2), Some("Zoom"), Engine::Recording),
            Some(Effect::Withdraw)
        );
        assert_eq!(watch.step(at + secs(4), Some("Zoom"), Engine::Idle), None);
    }

    #[test]
    fn an_answer_settles_the_call_and_only_the_first_one_counts() {
        let (mut watch, at) = asking();
        assert!(watch.answered());
        assert!(!watch.answered());
        assert_eq!(watch.step(at + secs(2), Some("Zoom"), Engine::Idle), None);
        assert_eq!(watch.step(at + secs(30), Some("Zoom"), Engine::Idle), None);
    }

    #[test]
    fn the_next_call_is_offered_once_the_mic_has_been_free_a_minute() {
        let (mut watch, at) = asking();
        assert!(watch.answered());
        let later = at + secs(600);
        assert_eq!(watch.step(later, Some("Zoom"), Engine::Idle), None);
        // Muted for a while in an app that lets go of the mic: the same call.
        assert_eq!(watch.step(later + secs(50), None, Engine::Idle), None);
        assert_eq!(
            watch.step(later + secs(52), Some("Zoom"), Engine::Idle),
            None
        );
        assert_eq!(
            watch.step(later + secs(60), Some("Zoom"), Engine::Idle),
            None
        );
        // Gone for a minute: over.
        let over = later + secs(60);
        assert_eq!(watch.step(over + secs(58), None, Engine::Idle), None);
        assert_eq!(watch.step(over + secs(60), None, Engine::Idle), None);
        let next = over + secs(120);
        assert_eq!(
            watch.step(next, Some("Microsoft Teams"), Engine::Idle),
            None
        );
        assert_eq!(
            watch.step(next + secs(4), Some("Microsoft Teams"), Engine::Idle),
            Some(Effect::Ask("Microsoft Teams"))
        );
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_call_app_is_known_by_its_own_name_or_a_parents() {
        assert_eq!(call_app(&[]), None);
        assert_eq!(
            call_app(&[names(&["zoom.exe", "explorer.exe"])]),
            Some("Zoom")
        );
        // Teams listens through its web view's helper.
        let teams = names(&["msedgewebview2.exe", "msedgewebview2.exe", "ms-teams.exe"]);
        assert_eq!(call_app(&[teams]), Some("Microsoft Teams"));
        // A dictation tool, and Auricle itself, are no call.
        let others = [
            names(&["wispr flow.exe", "explorer.exe"]),
            names(&["auricle.exe", "auricle-overlay.exe", "explorer.exe"]),
        ];
        assert_eq!(call_app(&others), None);
        // One of several holders is enough.
        let mixed = [
            names(&["auricle.exe"]),
            names(&["chrome.exe", "chrome.exe"]),
        ];
        assert_eq!(call_app(&mixed), Some("Chrome"));
    }

    #[test]
    fn a_lineage_is_the_program_then_its_parents_and_stops() {
        let processes: HashMap<u32, (u32, String)> = [
            (10, (9, "msedgewebview2.exe")),
            (9, (8, "msedgewebview2.exe")),
            (8, (7, "ms-teams.exe")),
            (7, (0, "explorer.exe")),
            // Two that name each other, as a reused id can.
            (20, (21, "a.exe")),
            (21, (20, "b.exe")),
        ]
        .into_iter()
        .map(|(pid, (parent, name))| (pid, (parent, name.to_string())))
        .collect();
        assert_eq!(
            lineage(&processes, 10),
            [
                "msedgewebview2.exe",
                "msedgewebview2.exe",
                "ms-teams.exe",
                "explorer.exe"
            ]
        );
        assert_eq!(lineage(&processes, 20).len(), PARENTS + 1);
        assert!(lineage(&processes, 99).is_empty());
    }
}
