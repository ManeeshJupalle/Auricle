<p align="center">
  <img src=".github/assets/icon.png" width="96" height="96" alt="Auricle icon">
</p>

<h1 align="center">Auricle</h1>

<p align="center">
  <b>The open-source, local-first alternative to Granola, Wispr Flow, and Cluely, for Windows.</b>
</p>

<p align="center">
  Auricle transcribes your calls on your own PC by default, without a bot joining them, as two voices
  (you and them), summarizes them with a local or cloud model, answers questions about the
  meeting you're in, and types what you dictate into any app.
</p>

<p align="center">
  <a href="https://github.com/ManeeshJupalle/Auricle/releases/latest"><img src="https://img.shields.io/github/v/release/ManeeshJupalle/Auricle?label=latest" alt="Latest release"></a>
  <a href="https://github.com/ManeeshJupalle/Auricle/releases"><img src="https://img.shields.io/github/downloads/ManeeshJupalle/Auricle/total" alt="Downloads"></a>
  <a href="https://github.com/ManeeshJupalle/Auricle/actions/workflows/ci.yml"><img src="https://github.com/ManeeshJupalle/Auricle/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/ManeeshJupalle/Auricle" alt="License: MIT"></a>
  <a href="https://github.com/ManeeshJupalle/Auricle/stargazers"><img src="https://img.shields.io/github/stars/ManeeshJupalle/Auricle?style=social" alt="GitHub stars"></a>
</p>

<p align="center">
  <a href="https://github.com/ManeeshJupalle/Auricle/releases/latest"><img src="https://img.shields.io/github/v/release/ManeeshJupalle/Auricle?style=for-the-badge&label=Download%20for%20Windows&color=2f55d4" alt="Download for Windows"></a>
  <br>
  <sub>Windows 10/11, x64. Free and MIT-licensed. No account.</sub>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/transcript-dark.webp">
    <img src=".github/assets/transcript-light.webp" width="900" alt="A finished meeting in Auricle: the other side's lines in a flush serif, yours indented in a sans, and a line down the page showing who spoke when">
  </picture>
  <br>
  <sub>A finished meeting. Every meeting in the dashboard images and demos below is made up.</sub>
</p>

> **What's in the download today.** The latest release is v0.5.10: meeting
> transcripts, summaries, search, and the copilot, plus dictation, the MCP
> server, line-level search, retention and backups, and summaries and answers
> on your own ChatGPT plan, in the look these
> screenshots show. The [changelog](CHANGELOG.md) lists everything above 0.4.0.

## Why Auricle

- **Private by default.** Speech is transcribed on your machine by whisper.cpp,
  on your graphics card when you have a dedicated one,
  and summaries come from a local model through [Ollama](https://ollama.com)
  (installed separately). Cloud providers are opt-in, and every time the daemon
  sends your data to one, its egress ledger records it.
- **Works with the calls you already have, with no bot.** Auricle records your
  system audio and your microphone, so it works with Zoom, Teams, Meet, or
  anything else that plays through your speakers. Nobody sees a bot join.
- **Your data lives on your machine.** One SQLite database under
  `%LOCALAPPDATA%\auricle`, no account, no telemetry, audio kept only if you turn
  that on, and MIT-licensed code you can read.

## What it does

### Live two-voice transcripts

<img src=".github/assets/demo-live.gif" width="900" alt="A live session in Auricle: the newest line grows word by word while a tape beside the transcript marks who is speaking">

<sub>Simulated meeting, played to the dashboard by a mock engine.</sub>

Your microphone is **You** and the system audio is **Them**, so the two voices
come apart without diarization. Them reads in a flush serif and You in an
indented sans, and one line runs down every meeting, growing as each side
speaks. Red means a session is recording, and nothing else. The page you read
is solid; what floats above it (the meeting list, the player, the controls) is
glass. Sessions get LLM auto-titles after stop, and Markdown export.

### Search that finds the moment

<img src=".github/assets/demo-search.gif" width="900" alt="Typing a word into Auricle's search lists matching lines from several meetings; picking one opens that meeting at that line">

<sub>Simulated meetings, served by a mock engine.</sub>

Search lists the matching lines with their timestamps across every meeting,
and picking one opens the meeting there. On a finished transcript, the
**session map** shows who spoke when over the whole recording; click anywhere
in it to jump the transcript there. With raw-audio retention on (it is off by
default), playback follows the transcript and the map seeks the audio too, and
**Transcribe again** writes the meeting a new transcript from that audio: with
a larger model than could keep up live, another provider, or after a key was
refused mid-meeting. The transcript you have stays until the new one is
complete.

### Summaries

<img src=".github/assets/summary.webp" width="900" alt="A meeting summary in Auricle: decisions, what was discussed, numbers, and action items with checkboxes">

One click writes minutes, action items, a standup, or 1:1 notes, with a local
(Ollama) or cloud LLM. Templates are Markdown files, and you can add your own
without recompiling. Long meetings are summarized a portion at a time, in
portions small enough for Ollama's default 4,096-token context; set
`OLLAMA_CONTEXT_LENGTH` on the Ollama server to give a larger model more room.
Through Ollama each portion is boiled down to a dozen short bullets before
they're merged, so an hour's meeting takes about four and a half minutes with
`llama3.1` on a 2019 laptop, where it took fifteen. Settings says how much of
the model Ollama has on your graphics card while it's loaded, as the share on
the CPU is what makes it slow.

### A copilot for the meeting you're in

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/copilot-dark.webp">
  <img src=".github/assets/copilot-light.webp" width="420" alt="The Auricle copilot card: chips naming the captured window and the last 10 minutes of transcript, above an answer listing what was just decided and what is on you">
</picture>

<sub>A made-up meeting, asked through the current card with a mock engine standing in for the model.</sub>

Mid-meeting, `Ctrl+Shift+A` captures the active window (OCR'd by Windows,
locally) and the last 10 minutes of the meeting's transcript, and streams an
answer to "what's happening right now?" into a small always-on-top card.
Between meetings it reads the last 10 minutes of whatever was said, so it
still works just after you hang up. With a model on your own machine
(Ollama) it reads the last 2 minutes instead, because a local model's wait is
mostly reading: on a 2019 laptop, `llama3.1` starts answering in about 3.5 s
with 2 minutes, and 20 s with 10 (`local_transcript_window_min` under
`[copilot]` in `auricle.toml` changes it). Context chips
name exactly what was captured. `Ctrl+Shift+Space` opens the card to ask
anything, and `Esc` dismisses it. The card is in your screen shares unless you
tick **Hide copilot from screen shares** in the tray, which is free and off by
default ([how it works](#privacy-and-transparency)).

### Dictation into any app

<img src=".github/assets/demo-dictation.gif" width="900" alt="Holding Ctrl+Shift+D over a notes window: the dictation pill says Listening while the words are spoken, then Transcribing and Pasted, and the sentence appears at the cursor">

<sub>Simulated: the real dictation pill, driven by a mock engine, over a stand-in notes window.</sub>

Hold `Ctrl+Shift+D` in any app, talk, and let go: the text is pasted where your
cursor was, transcribed by local `whisper-local` unless you choose otherwise. A
small pill says when it's listening and when it's done. Nothing is kept: no
meeting, no transcript line, no audio file.

### A ledger of everything that left your machine

<img src=".github/assets/privacy.webp" width="900" alt="Auricle's Privacy page: a headline saying what left the machine and where, then every ledger row marked as stayed here, read by an agent, or sent off the machine">

The Privacy page lists every audio stream, prompt, summary, and auto-title the
daemon sent to a cloud provider, with where it went and roughly how big it was,
never what it said, and every read by an agent over MCP. Work done locally is
listed too, except dictation and its polish, which are listed only when they go
to a cloud provider.

### An engine you can script, and agents can read

Everything above is `curl`-able: REST, WebSocket, and SSE on one localhost
port. The dashboard and the copilot are just clients; yours can be too. Turn on
the optional, read-only MCP server and a coding agent can read the meeting
you're in:

```
claude mcp add --transport http auricle http://127.0.0.1:4820/mcp
```

Don't do this on a PC where other people have accounts too: a program one of
them runs can answer at that address in Auricle's place, and what it says goes
to your agent. When you stop using it, run `claude mcp remove auricle`.

<details>
<summary>Light, dark, and narrow windows</summary>
<br>
<img src=".github/assets/narrow.webp" width="300" alt="The Auricle dashboard laid out for a narrow window, with the session map running across the top of the transcript">

Narrow windows get their own layouts, at 1080 px and 640 px. Controls take
keyboard focus and carry screen-reader labels, status changes are announced,
and arrow keys step through the session map. There is no mobile app.
</details>

## How it compares

|  | **Auricle** | Granola | Otter | Wispr Flow | Superwhisper | Cluely |
|---|---|---|---|---|---|---|
| Made for | Meetings, dictation, and answers during calls | Meeting notes (plus voice typing) | Meeting notes | Dictation (plus a notetaker) | Dictation | Answers and notes during calls |
| Platforms | **Windows 10/11 only** | macOS, Windows, iOS, Android | Mac, Windows, iOS, Android, web | Mac, Windows, iOS, Android | Mac, Windows, iOS, Android | macOS, Windows |
| A bot joins your call | No | No | Yes, its notetaker joins Zoom, Teams, and Meet as a participant | No | Not applicable | No |
| Where speech becomes text | On your PC by default; a cloud provider only if you pick one | Cloud | Cloud | Cloud, always | Local models that work offline, or optional cloud models | Not stated; its privacy policy lists third-party transcription providers |
| Open source | **Yes (MIT)** | No | No | No | No | No |
| Price | Free | Free tier, paid plans | Free tier, paid plans | Free tier, paid plans | Free tier, paid Pro | Free tier, paid plans; hidden from screen shares on the $149.99/month plan |

<sub>Other products as described on their own websites in November 2026. They
change; corrections are welcome.</sub>

They run on more platforms, have mobile apps, and offer team plans; Auricle
does none of that. What it offers instead is meetings, dictation, and a
copilot in one app, transcribed locally by default, with the source open.

## Get started

**The app:** install it with winget, which can be a few releases behind:

```
winget install ManeeshJupalle.AuricleCopilot
```

Or download the `.msi` installer (`Auricle Copilot_<version>_x64_en-US.msi`)
from the [latest release](https://github.com/ManeeshJupalle/Auricle/releases/latest).
It installs per-user (no admin prompt) and bundles everything: the engine, the
dashboard, and the copilot overlay. Launching it opens the dashboard in its own
window, and a first-run setup picks your audio devices (**Check sound** shows
that each one is heard, and records nothing), fully-local or cloud
transcription, and any cloud keys; all of it can be changed later under
**Settings**. The home screen shows which providers are ready, the copilot
hotkeys, and whether anything has left your machine. Then press **Start
recording** and join your call.

Transcription and dictation work as installed. Summaries, auto-titles, and the
copilot's answers need an LLM: on the fully-local path that is
[Ollama](https://ollama.com), which you install yourself and then give a model
(`ollama pull llama3.1`, or name another under **Settings**). Setup and the
home screen say when Ollama isn't there or lacks the model. With a Groq key
stored, **Settings** lists the Groq models that key can use for the same work,
and you pick one. Or, with no key at all, set **Summaries and titles** to
**ChatGPT, with your plan** and press **Continue with ChatGPT**: you sign in
with your ChatGPT account in your browser, and that work counts against your
plan's usage instead of a paid API key. Plus and Pro plans can be used this
way; a Free plan can't.

> **First install:** the installer isn't code-signed yet, so SmartScreen says
> "Windows protected your PC". Click **More info → Run anyway**. After that,
> every update the app downloads is signature-verified against the key built
> into it ([RELEASING.md](RELEASING.md)). With Smart App Control on, Windows
> may block the installer outright: there is no **Run anyway**, and no way to
> allow a single app
> ([Microsoft's FAQ](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/smart-app-control-frequently-asked-questions)).
> For releases after v0.5.9, you can check that our release workflow built the
> installer before you run it
> ([one command](RELEASING.md#checking-a-download)). On a PC you share, keep the
> default install folder: other accounts may be able to change the program in
> another one.

**Just the engine:**

```
cargo install auricle-cli --locked   # or build from source: BUILDING.md
auricle devices              # your microphones and loopback outputs
auricle serve                # daemon + web dashboard on http://127.0.0.1:4820

# or skip the server entirely:
auricle record --stt whisper-local --model base.en   # live transcript in your terminal
auricle peek                 # OCR the window you're looking at (local, on demand)
auricle export <id> --md --out notes.md   # a meeting as Markdown, UTF-8
```

crates.io can be a few releases behind the installer.

Cloud providers are opt-in through environment variables: `DEEPGRAM_API_KEY`
(streaming STT, the low-latency option), `GROQ_API_KEY` (batch Whisper STT,
and LLM answers and summaries), or any OpenAI-compatible endpoint through
config. Keys can also go in Windows Credential Manager through
`PUT /api/v1/secrets/{provider}`; the environment wins, then the credential
store, so no key is kept in a config file. An endpoint's `base_url` has to be
its final address, as redirects aren't followed. A plain `http://` one on
another machine works, with a warning: what goes there, your key included,
travels unencrypted. Local Whisper models download on first use, SHA-256
verified.

<details>
<summary>The app in more detail: hotkeys, the tray, restarts, and updates</summary>

- `Ctrl+Shift+Space` summons the ask card, `Ctrl+Shift+A` asks "what's
  happening?" in one keystroke, `Esc` dismisses. Drag the card by its header
  and it stays where you put it until the app restarts. The screen button in
  the header keeps the next asks, quick assist included, away from your screen;
  it is back on at every launch. **New chat** (the `+`) drops the follow-up
  history, so the next ask starts clean.
- The tray icon starts and stops recording and brings the dashboard back.
  Its **Hide copilot from screen shares** item keeps the card out of shares
  and recordings; see [Privacy and transparency](#privacy-and-transparency).
- If an engine the app started dies, the app says so and restarts it, up to
  five tries in a row; a recording that was running is closed as interrupted,
  not resumed, and the notice says the recording ended. An `auricle serve`
  you started yourself is left alone.
- If transcription stops by itself mid-meeting, say a cloud key is refused or
  runs out of credit, the app says so with the provider's reason, and so does
  the meeting in the dashboard, then and afterwards. With **Keep audio
  recordings** on, the audio goes on recording until you stop, and
  **Transcribe again** on that meeting fills in what was missed; without it,
  the recording ends.
- If lines of the transcript can't be saved, on a full disk say, the app and
  the meeting's page say how many. The engine keeps them in memory and keeps
  trying, also after the stop; lines still unsaved when it closes are lost.
- Quitting during the app's own recording takes a second Quit within 10
  seconds, which stops it; a recording it doesn't own keeps running. If the
  app's engine isn't answering, it may still be recording, so Quit warns you
  first, and a second one leaves it running. Quitting ends a dictation; if the
  engine doesn't respond within 2 seconds, the microphone can stay on until the
  5-minute limit.
- A mistake in `overlay.toml` is reported at launch, with its line. Until you
  fix it, your hotkeys and other settings in the file aren't used. The two tray
  switches kept there still are, unless the file can't be read at all. A fix
  takes effect after **Quit overlay** in the tray and a new start.
- If a program of another Windows account is on the engine's port, their own
  Auricle for one, the app says so and won't use it.
- The app checks for updates on launch and from the tray; every update is
  signature-verified before it installs ([RELEASING.md](RELEASING.md)).
- Tray → **Start with Windows** (off by default) starts the app in the tray
  when you sign in, so the hotkeys work without opening it first; no window
  opens. It is the entry Task Manager lists under Startup apps, and
  uninstalling removes it.
- Tray → **Offer to record calls** (on by default; untick it to turn it
  off) watches for a call starting. When Zoom, Teams, Slack, Discord, Webex, WhatsApp, Telegram,
  Signal or a browser has held the microphone for a few seconds, a small
  prompt in the card's corner asks **Record this call?** It doesn't take
  focus from the call, it goes away by itself after 25 seconds or when the
  app lets go of the microphone, and a call is asked about once. Nothing is
  recorded unless you press **Record**. A browser is on the list for the
  calls made in one, so any page that listens for a few seconds gets the
  prompt too.

</details>

<details>
<summary>Dictation in more detail</summary>

- Your clipboard is put back once the target app has actually read the text;
  if it never does, the text stays on your clipboard and the pill says so. If
  another program holds the clipboard, or something else is copied before the
  paste is read, the paste fails, and the pill says that too. `Esc` cancels,
  also while the pill says Transcribing.
- Dictation types everything your microphone hears. On speakers, that includes
  a call or a video that is playing, so pause it or use headphones.
- The text goes in as one line: line breaks and tabs become spaces, and so do
  six symbols that an old console program can take for keys (♪ ◙ ☼ ¤ ← ♣).
- Auricle checks that you're still in the window you started in, not which tab,
  chat or field. Browsers and Electron apps draw those inside one window, so if
  you switch between them while the text is on its way, it goes into the new
  one.
- Tray → **Copy last dictation** puts your last dictated text back on the
  clipboard, for a paste that failed or text copied over since. It is held in
  memory only, until your next dictation or until the app quits.
- Prefer press-to-start, press-to-paste? Put `[dictation]` / `mode = "toggle"`
  in `%LOCALAPPDATA%\auricle\overlay.toml` (the key is `[hotkeys] dictate`).
- Tray → **Dictation setup** checks the hotkey, the engine, which provider
  will hear you (local `whisper-local` unless you choose otherwise), and
  whether the app starts with Windows.
- Dictation can't start while a meeting is recording.
- Settings → Transcription → **Tidy dictation with the LLM above** (off by
  default) has the summaries LLM fix punctuation, capitals and filler words
  before the paste. If it fails, takes over 8 seconds, or changes what you said
  instead of tidying it (answers a question you dictated, summarizes, adds
  words), the text goes in as heard.
- When words may be missing (transcription hit an error or fell behind, or the
  microphone was lost), the engine's reply says so.

</details>

<details>
<summary>The configuration file</summary>

Engine configuration lives in `%LOCALAPPDATA%\auricle\auricle.toml`, picked up
automatically if it exists, including by the engine the app starts; `--config`
points somewhere else. The file in use prints as `using config <path>`, and
anything changed under **Settings** wins over it. A bad value fails a command
only if that command needs the key: `server.bind` for `serve`, `[audio]` for
`capture`, and `[audio]`, the language, and the active provider for `record`.
Anything else wrong, unknown keys included, only warns. A file given with
`--config` must exist and parse. A file that was only found can't fail the
load: if it is broken, or a key the command needs is bad, a warning says so and
the defaults apply. `record` checks its provider after loading, so a bad
provider name or section stops it wherever the file came from.

</details>

## Privacy and transparency

These are design rules, not marketing. The visibility, surveillance, and
privacy-default rules come from the architecture doc.

- **Visible unless you say otherwise.** The overlay is a normal window: if you
  share your screen, the card is in the share. To keep your asks and answers out
  of a share or recording, tick **Hide copilot from screen shares** in the tray
  menu. It takes effect at once and is remembered as
  `hide_from_screen_share = true` under `[overlay]` in
  `%LOCALAPPDATA%\auricle\overlay.toml`. It is off by default, it uses
  Windows' `WDA_EXCLUDEFROMCAPTURE`, and it hides the card, the dictation
  pill and the offer to record a call from captures only: anyone looking at
  your screen still sees them, and other software can tell a window is
  excluded. The dashboard is not hidden.
- **No continuous surveillance.** The screen is read when you send an ask
  (quick assist, or Enter in the card) with the card's screen button on, which
  it is at every launch. It is also read when you or another program on this PC
  runs `auricle peek`, or calls `/peek` or `/ask` in the API. Never in the
  background: no screenshot loop, no keylogging. **Offer to record calls** is
  the one thing that watches, and it is on until you untick it in the tray:
  every two seconds the app asks Windows which programs have a microphone
  stream running, and checks the names against its list of call apps. It opens
  no device and hears nothing, it keeps no record of what it saw, nothing it
  sees leaves the app, and unticked it doesn't run.
- **Privacy defaults.** OCR text and questions are processed in memory; nothing
  screen-derived is stored unless `copilot.retain_context = true`. Fully-local
  operation (Windows OCR + Ollama) is the default configuration.
- **Verifiable, not just promised.** The egress ledger records every time the
  daemon sent user data to a cloud provider (session audio, dictation audio,
  dictation polish, prompt, summary, or auto-title) with the destination and,
  for text, the rough size, and records local work too, except dictation and
  its polish. Nothing goes to a cloud provider without its row: if the ledger
  can't be written, the send is refused. Metadata only; contents are never
  logged. See the **Privacy** page or `GET /api/v1/egress`. An Ollama model with
  `cloud` in its tag runs on Ollama's servers, so it is recorded as cloud. The
  ledger covers the daemon only: `auricle record` with a cloud provider writes
  no rows.
- **MCP agents only get what you open.** The MCP server is off until you turn it
  on, read-only when on, and every read lands on the ledger under its own
  `AGENT` badge, never counted as "stayed local", because where an agent
  forwards what it read is not something Auricle can see. That toggle governs
  MCP, not local access in general.
- **Any program on this PC can use the API, other people's included.** The
  REST API takes no token on loopback and doesn't look at who is asking. So
  programs running as you, and those of any other Windows account signed in on
  the same PC, can read your meetings, record, read the screen, and change
  settings, and what they read is not on the ledger. On a PC you share, your
  Windows account doesn't keep your meetings private while the engine runs, and
  it goes on running after you quit the app. See the
  [trust model](docs/API.md#trust-model).
- **Dictation keeps nothing.** It uses its own `dictation_provider` setting,
  `whisper-local` unless you pick another, so a cloud setup for meetings never
  makes dictation cloud. The text goes back to whoever stopped the dictation and
  nowhere else: no meeting, transcript line, or audio file, nothing an ask or an
  MCP agent can read. `/ws/live` clients see that a dictation is running and when
  each part is transcribed, but none of its words. A start whose caller
  disconnects before the mic opens never opens it, a cancel sends nothing more
  to a cloud provider, also once you've let go of the keys, and a dictation stops
  itself after 5 minutes. The paste goes through the clipboard, marked so Windows
  keeps it out of clipboard history (Win+V) and cloud clipboard sync. Polish is
  off by default; turned on with a cloud LLM, the text is sent there, with a
  ledger row first.
- **Your ChatGPT plan, without your password.** **Continue with ChatGPT** uses
  OpenAI's [Sign in with ChatGPT](https://developers.openai.com/siwc) for
  open-source apps: you approve Auricle on OpenAI's own page, in your browser,
  and Auricle never sees your password. It keeps the sign-in (a refresh token,
  the account's email, the client ID OpenAI issued, and a random install ID
  Auricle makes) in Windows Credential Manager, and the hour-long access token
  in memory only. Requests go to `api.openai.com` with `store: false`, each with
  its ledger row, and count against your plan's usage, which you can see and cap
  at
  [chatgpt.com/settings/usage](https://chatgpt.com/settings/usage). OpenAI's
  pages for this route don't say how long OpenAI keeps the requests or whether
  it trains on them, so read its terms before sending it a meeting. **Sign
  out** asks OpenAI to end the sign-in and clears it here, all but the install
  ID, which goes to OpenAI again if you sign in again.
- **Deepgram may keep some of your audio.** It stores part of what it is sent to
  improve its models unless a request opts out
  ([its page on this](https://developers.deepgram.com/docs/the-deepgram-model-improvement-partnership-program)),
  and Auricle's requests don't opt out. Check your account's terms before using
  it for a confidential call.
- **You decide how long it stays.** Settings → Your data can delete meetings
  after N days, with their transcripts, summaries, and audio, and kept asks
  made between meetings after the same N days. Off by default,
  permanent (there is no trash), run at every start and once a day, and never
  touching a meeting in progress. Because a wrong date could make every meeting
  look expired, a clock more than 3 days past the last sweep (before the first
  sweep, past the newest meeting) pauses deletion until that reading has held
  for 7 days; a machine left off that long pauses it too. That doesn't make a
  wrong clock safe: a clock wrong for over 7 days still deletes, and a jump under
  3 days can expire meetings up to 3 days early
  ([details](docs/API.md#get--put-apiv1settings)). **Back up database** writes a
  copy to a `backups` folder beside the database; it doesn't include retained
  audio, and retention leaves backups alone.
- **Optional PII redaction.** `redact_pii` (Settings → Privacy) replaces emails,
  card and SSN numbers, phone numbers, IPs, and API-key-shaped secrets with
  labels like `[email]` before the text is stored, shown, or sent to an LLM.
  Phone numbers outside the US are caught when said with their `+` country
  code. It
  works on text, so a cloud STT provider still receives the raw audio, and
  retained WAVs are not redacted. A value split across two chunks can't match,
  it applies to sessions started after you turn it on, and screen OCR, typed
  questions, and dictation are not covered, dictated text sent to a cloud LLM
  for polish included.
- **Auricle sends no crash reports, but Windows may.** Auricle writes its own
  crashes to a local file, with no telemetry. Windows, and the WebView2 runtime
  that draws the app's windows, may send Microsoft their own reports of a crash,
  which can hold some of what was in memory. That depends on **Diagnostics &
  feedback** in Windows Settings. The **About** tab's "Copy diagnostics" button
  bundles the version and recent crash traces for you to attach to an issue, if
  you choose. Auricle puts no transcript, prompt, or audio in them, but a crash
  message can quote a short piece of the text it failed on, so read them first.

## Under the hood

> *Auricle: the outer ear, the part of you that listens. It sits on your head,
> not in the cloud.*

Auricle is a local-first meeting engine, not another meeting app: a single
Rust binary that captures meeting audio, transcribes it in real time through
swappable STT backends, and exposes everything over a REST/WebSocket API. The
dashboard and the copilot overlay are clients of that API.

```
 mic ──cpal──► ring buffer ─► resample 16k ─► Silero VAD ─► chunker ─┐
                                                                     ├─► STT provider ─► assembler ─► SQLite
 system audio ─WASAPI loopback─► ring buffer ─► … (same pipeline) ───┘   (trait object)      │
                                                                                             ├─► REST /api/v1
        whisper-local │ deepgram │ groq-whisper │ openai-compat                              └─► WS /ws/live ─► clients
```

The two usual shapes have the same flaw for personal use: meeting apps
(Meetily) couple capture, inference, and a heavy desktop UI in one process,
and bot platforms (Attendee) put a visible bot in your meeting and your audio
in their cloud. Auricle takes Meetily's virtue (local, bot-free capture) and
Attendee's (API-first, swappable STT) and ships them as one lightweight daemon.

|  | Meetily | Attendee | **Auricle** |
|---|---|---|---|
| Capture | local system audio + mic | bot joins the meeting | local system audio + mic |
| STT | local only | cloud, swappable | **local + cloud, swappable per session** |
| Interface | the desktop app | REST API | **REST/WS API; dashboard + overlay are just clients** |
| Runtime | Tauri + Next.js | Django/Postgres/Redis fleet | **one ~98 MB binary, SQLite** |
| Audio leaves your machine | no | yes | **only if you opt into a cloud provider** |

<details>
<summary>Engine details</summary>

- Capture callbacks are allocation-free and lock-free (rtrb ring buffers).
- Silence never reaches STT: Silero VAD gates the stream, with gap-aware
  timestamps (WASAPI loopback delivers *nothing* while the system is silent;
  measured, not assumed).
- Two-channel speaker labels come free from the capture topology.
- A capture device that fails mid-session is reported within about a second,
  on the WebSocket, as a banner in the dashboard, and by the app. The session
  keeps running on the other channel; the lost device is not reopened. The
  saved meeting goes on saying which side may be missing, and from when.
- A chosen device that isn't there when a recording starts, say a headset
  left in a bag, is replaced by the system default, and a side with no device
  at all is left out: a desktop with no mic still records the call. Either
  way the dashboard says so, and the app too when a side is left out. A
  recording is refused only when neither side opens.
- Retained audio follows the session timeline: gaps are padded with silence so
  playback lines up with the transcript, and files are flushed every 5 s, so a
  hard kill leaves them playable up to the last flush. A channel's file stops,
  with an `error` event, when its padding would pass 12 h in total, because
  resuming without it would misalign playback, or at a 36 h track length, near
  the most one WAV can hold. The transcript carries on. The other way round
  too: if transcription stops, retained audio keeps going until the stop.
- **Transcribe again** reads a meeting's retained tracks one after the other
  through the same speech detector and chunker as a live meeting, so lines
  land at the times they were spoken. Nothing is in a hurry, so each piece is
  handed over only when the provider has room for it: the queue that sheds
  under live load never fills. The new lines are held in memory and replace
  the old ones in one database transaction, and only if every piece came
  back: a stop, one failed piece, or silence where there were lines leaves the
  old transcript as it was. So does saved audio that covers only part of the
  meeting. Starting a recording or a dictation stops a run,
  so neither waits for it. Summaries and the title are not rewritten, and
  Deepgram, which only follows live speech, can't be picked.
- With Deepgram, a short line's final can land 1.5 s or more after the speech
  ends: the server can sit on it until asked, and Auricle asks 1.5 s after the
  last audio. Audio Deepgram never answers is replayed once on a new connection,
  then reported as an `error` and given up on.
- Long summaries are built a portion at a time. If a later portion fails, what
  finished is kept and the summary ends with `[Incomplete: ...]` saying what is
  missing. A local LLM may stay silent for up to an hour before the call gives
  up, because a long prompt on a CPU can take over 10 minutes to start; a cloud
  one gets 10 minutes.
- The daemon defends its localhost boundary: browser requests are same-origin
  enforced (WebSocket handshakes bypass CORS, so this is what stops a foreign
  page reading your live transcript), requests a browser marks as another
  site's are refused, and tokenless loopback binds reject
  non-localhost `Host` headers (DNS rebinding). Browsers are told to cache none
  of its responses. Bearer tokens are compared in
  constant time, and retained-audio serving is path-contained under the
  engine's sessions directory (defense in depth against database tampering).
- The overlay ships a strict webview CSP. Before it uses the engine's port it
  checks that the program there runs as your Windows account and answers as the
  engine does, so a stray process on the port isn't taken for the engine. What
  that leaves open is in the [trust model](docs/API.md#trust-model).

</details>

<details>
<summary>The copilot, from the API</summary>

Auricle reads your screen deliberately, one frame at a time. `auricle peek`
(or `POST /api/v1/peek`) captures the active window via
Windows.Graphics.Capture, OCRs it with the OS-local Windows.Media.Ocr, and
returns reading-order text. Warm capture→text is 175–300 ms on 1080p windows
([docs/PHASE7_VISION_REPORT.md](docs/PHASE7_VISION_REPORT.md)).

`POST /api/v1/ask` combines your question, an on-demand screen capture, and the
last 10 minutes of live transcript (2 with a model on this machine; an
in-memory rolling window, no database reads; only the meeting's own lines
while one is recording), and streams an
LLM answer as SSE, mirrored on the same WebSocket the
dashboard holds. Follow-ups see your earlier asks from in-memory history.
Ollama, Groq, your ChatGPT plan, or any OpenAI-compatible endpoint:

```
curl -N -X POST http://127.0.0.1:4820/api/v1/ask \
  -H "Content-Type: application/json" \
  -d '{"question":"what was just being discussed and what is on my screen?",
       "include_screen":true,"include_transcript":true}'
```

The overlay (`overlay/`, Tauri v2) summons in ~100 ms, streams Markdown
answers, and passes its own window handle to `/ask` so a capture never reads
the overlay's previous answer back into the next one. It talks only to the
public API ([docs/PHASE9_OVERLAY_REPORT.md](docs/PHASE9_OVERLAY_REPORT.md)).

</details>

<details>
<summary>Agents over MCP</summary>

Turn on **Settings → Privacy → Let local AI agents read your transcripts** and
the daemon serves an MCP endpoint at `/mcp`. Then "what did we just decide
about the release date?" is answered from the meeting you're sitting in, and
"summarize last Tuesday's 1:1" from the one you're not.

Four tools, all read-only: `auricle.live_transcript` (the rolling window of
what's being said right now), `auricle.search` (matching lines across every
recording), `auricle.list_sessions`, and `auricle.get_session`. There is no
tool to start a recording, capture the screen, or spend money on an LLM:
through MCP, an agent gets the transcript and nothing else.

Every MCP read is recorded on the Privacy page as an `AGENT` row naming the
client that asked. Auricle can attest to what it sent; it cannot attest to what
a program that read from it did next, and the ledger says exactly that rather
than filing the read as "stayed local." Full reference:
[docs/API.md](docs/API.md).

</details>

Full API reference with real captured examples: [docs/API.md](docs/API.md).

## Performance

Measured on an i7-9750H (a 2019 6-core laptop with a GTX 1660 Ti). Methodology and budget misses
are in [benches/RESULTS.md](benches/RESULTS.md) and the phase reports.

| metric | measured |
|---|---|
| capture → partial, deepgram nova-3 streaming (p50) | **0.14 s** |
| capture → final, deepgram (p50) | **0.54 s** |
| capture → partial / final, groq-whisper batch (p50) | 0.25 s / 0.27 s (p95 5.8 s) |
| capture → partial / final, whisper-local base.en CPU (p50) | 1.9 s / 2.6 s |
| capture → partial / final, whisper-local base.en GTX 1660 Ti GPU (p50) | **0.18 s / 0.14 s** |
| capture → partial / final, whisper-local small.en GTX 1660 Ti GPU (p50) | 0.22 s / 0.23 s |
| hotkey → screen text ready (warm, 1080p) | 0.18–0.30 s |
| hotkey → overlay visible | **0.09–0.12 s** |
| ask → first answer token, Groq qwen3.8-27b (no meeting context) | **0.2 s** |
| ask → first answer token, local Ollama (qwen2.5:14b, warm) | 10.1 s |
| ask → first answer token, local Ollama (qwen3:8b, reasoning) | 104 s |

A Deepgram final after a pause can take longer than this median: see
[Engine details](#under-the-hood).

## Limitations (honest ones)

- **Windows only.** The capture, OCR, and overlay layers are
  platform-specific; macOS and Linux are roadmap.
- **Speaker channels ≠ diarization.** "You"/"Them" comes from which device
  the audio arrived on. Multiple remote speakers are all "Them"; separating
  them needs a pluggable diarizer (roadmap).
- **A fully-local copilot is slow on modest CPUs.** The measured
  time-to-first-token on a 2019 laptop is 10.1 s with qwen2.5:14b (prompt
  evaluation dominates) and 104 s with qwen3:8b (reasoning models think
  before they speak), against 0.2 s for Groq. Local answers are private,
  not fast; the numbers and root causes are in
  [docs/PHASE8_ASSISTANT_REPORT.md](docs/PHASE8_ASSISTANT_REPORT.md).
- **Live-transcription quality is provider- and hardware-bound.**
  whisper-local `small.en` cannot keep up with continuous speech on
  2019-class laptop CPUs; `base.en` or a cloud provider are the realistic
  choices there. Local Whisper runs on a dedicated graphics card by itself
  when the PC has one with a Vulkan driver (NVIDIA, AMD, or Intel Arc), and
  that is over ten times faster: on a GTX 1660 Ti, `small.en` keeps up with
  live speech too. Integrated graphics aren't used: they share
  the CPU's memory, and none has been measured against the CPU yet. To keep
  it on the CPU, turn off **Use the graphics card** in Settings, or set
  `use_gpu = false` under `[stt.whisper-local]` in `auricle.toml`. A
  graphics driver fault ends the engine outright, and the app restarts it; if
  that happens while it is transcribing on the card, it turns the card off
  itself, and Settings says when and why.
- **`base.en`, the default local model, is English-only, and so is
  `small.en`.** Both ignore the language setting, and a session that asks them
  for another language warns you. For other languages, pick the `base` or
  `small` model or a cloud provider.
- **Mic-bleed suppression catches some bleed, not all of it.** On laptop
  speakers the mic hears the far side, so a mic line that repeats a "Them" line
  is dropped and counted in `meta.dropped.bleed_finals`. What you say right
  after their words is kept, but a short answer can still go with them when it
  arrives before their line is final, or follows a line of 4 seconds or more. It
  only drops a line
  that starts 0 to 500 ms after the matching loopback line, so some bleed still
  comes through as a "You" duplicate: chunks of long speech, whose cuts differ
  per channel; the first lines after loopback silence; a short line (under five
  words); a line that arrives before any matching loopback text; and one that
  spans several loopback lines. The thresholds have not been measured on real
  bleed. It is on by default. With a monitor mix, where your own voice reaches
  the output, a match can delete your words, so set `drop_mic_bleed = false`
  under `[stt]`.
- **Languages written without spaces get less cleanup.** The bleed filter
  counts words by spaces, so it won't fire on Chinese, Japanese, or Thai. The
  overlap between chunks is trimmed by character there, and only when at least
  two characters match, so a one-character repeat can remain where two chunks
  meet.
- **On a device with more than two channels, the front pair is what gets
  recorded.** The other channels are used only while that pair is silent, so a
  mic on input 3 of an audio interface is lost whenever inputs 1 and 2 carry any
  signal.
- **Search is a substring match.** Case-insensitive for ASCII only, so
  `MÜLLER` does not find `Müller`. There is no stemming or ranking.
- **Screen-peek OCR is Windows' built-in engine.** Near-perfect on
  article text, honest-but-imperfect on dense small fonts (`auricle` can
  come back as `auride` in a file tree).
- One recording session at a time, by design.
- **Auricle doesn't notice the PC going to sleep.** A meeting left running when
  you close the lid is still running when you open it. It may start listening
  again at once, or say it is recording and hear nothing, so stop it before you
  close the lid.
- **Deepgram needs a direct connection.** Behind a proxy, the overlay, a local
  Ollama, cloud LLMs, and Groq's or an OpenAI-compatible speech API all work,
  but Deepgram's streaming connection doesn't go through a proxy.
- **Dictation can't type into a window running as administrator.** Windows
  drops keystrokes sent to it without telling the sender, so the overlay
  doesn't try: the text is left on the clipboard for you to paste. In hold
  mode, `Esc` cancels only once you've let go of the keys (with them held it
  would be `Ctrl+Shift+Esc`); before then, letting go pastes.
- **The installer isn't code-signed yet**, so the first install meets a
  SmartScreen prompt (see [Get started](#get-started)).

## Code signing policy

Releases aren't code-signed yet. The plan is SignPath Foundation, which signs
open-source projects for free. If it accepts Auricle, this is the policy from
the first signed release on:

- Free code signing provided by [SignPath.io](https://about.signpath.io),
  certificate by [SignPath Foundation](https://signpath.org).
- **What is signed:** the installer, `auricle-overlay.exe` and `auricle.exe`,
  built from a version tag of this repository by the
  [release workflow](.github/workflows/release.yml) on GitHub's runners. The
  Microsoft and Vulkan runtime files in the installer keep their own
  publishers' signatures.
- **Who signs:** [Maneesh Jupalle](https://github.com/ManeeshJupalle) is the
  committer, reviewer and approver. Anyone else's change is a pull request,
  reviewed before it is merged, and each release is approved for signing by
  hand.
- **Privacy:** what the app connects to on its own is in the [FAQ](#faq), and
  what it keeps and sends is under
  [Privacy and transparency](#privacy-and-transparency).

## FAQ

**Is it really free?** Yes. Auricle is MIT-licensed, with no account and no
paid tier. If you choose a cloud provider (Deepgram, Groq, or another
OpenAI-compatible service), you use your own key and that provider bills you.
Signed in with ChatGPT, summaries, titles, and answers use your ChatGPT plan's
usage limits instead, with no extra bill.

**Does anyone on the call know I'm transcribing?** No bot joins, so nothing
announces it. Tell people you're transcribing; the rules on recording
conversations vary by place.

**Do I need a GPU?** No. Local Whisper runs on the CPU, and `base.en` keeps up
on a 2019 laptop; `small.en` doesn't (see Limitations). With a dedicated
graphics card that has a Vulkan driver (NVIDIA, AMD, or Intel Arc), it runs
there by itself, over ten times faster, which is fast enough for `small.en`.

**Does it work offline?** Yes, with `whisper-local` and a local Ollama model,
once the Whisper model has downloaded.

**What does it connect to on its own?** The app checks GitHub Releases for an
update when it launches, and the engine downloads a Whisper model from Hugging
Face the first time it needs one (SHA-256 verified). Anything else goes out
only if you pick a cloud provider, and the daemon's ledger records it. With a
Groq key stored, opening **Settings** also asks Groq which models the key can
use; that request carries the key and nothing of yours, so it has no ledger
row. Signed in with ChatGPT, the engine renews the sign-in with
`auth.openai.com` about once an hour while it is in use, and opening
**Settings** asks OpenAI which models your plan offers; neither carries
anything of yours but the sign-in.

**Where is my data?** Under `%LOCALAPPDATA%\auricle`: the SQLite database,
retained audio if you turned it on, backups, the config files, and the
engine's log. API keys and the ChatGPT sign-in are in Windows Credential
Manager, in entries whose names end in `.auricle`. On a work account with a
roaming profile, Windows may copy those entries to the other PCs you sign in
to.

**What does uninstalling leave behind?** Your data, keys, and ChatGPT sign-in
all stay. To remove them, first press **Sign out** for ChatGPT and **Remove**
beside each key in **Settings**, while the app still runs. Then uninstall, and
delete `%LOCALAPPDATA%\auricle` and `%LOCALAPPDATA%\com.auricle.copilot` (the
app windows' own browser data). Last, delete any entry still ending in
`.auricle` in Credential Manager. If you ever signed in with ChatGPT there is
one, holding only the install ID.

**Mac or Linux?** Not yet. Capture comes first, but the OCR reader, the CLI,
the data paths, and the credential store are Windows-bound too.

**Can I build on it?** Yes: REST, WebSocket, and SSE on `127.0.0.1:4820`, and
MCP for agents. Start with [docs/API.md](docs/API.md).

## Roadmap

- macOS capture. Capture is the first blocker, not the only one: the OCR
  reader, the CLI, the `%LOCALAPPDATA%` data paths, and the credential store
  are Windows-bound too.
- Pluggable diarization for multi-speaker separation.
- Vision-LLM screen understanding as an alternative to OCR (the
  `ScreenReader` trait is the extension point).

## Contributing

Bug reports, fixes, and benchmarks from other hardware are all welcome. Start
with [CONTRIBUTING.md](CONTRIBUTING.md), which has a short first-contribution
path, and look for issues labelled
[good first issue](https://github.com/ManeeshJupalle/Auricle/labels/good%20first%20issue).
Please report security problems privately ([SECURITY.md](SECURITY.md)), and see
the [code of conduct](CODE_OF_CONDUCT.md).

**Repo layout:** `crates/`: core, capture, pipeline, stt, llm, vision, server,
cli · `ui/`: Vite/React dashboard (embedded into the binary) · `overlay/`:
Tauri v2 copilot overlay and tray (a pure API client) · `shared/`: React code
both frontends use · `fixtures/`: real captured API payloads driving the
tests · `benches/`: latency harness and results · `docs/`: API reference and
phase engineering reports.

MIT licensed. See [BUILDING.md](BUILDING.md) to build from source.
