# Improvement Research

What is most worth fixing or adding next, as of 2026-12-11. Line numbers
are for `b83eaf3` plus the uncommitted 0.5.6 changes. Everything here was
read in the source or an official page, and no bug was reproduced. The test
suites and audits were run: every test passes, and only the audits fail.
What could not be confirmed is listed near the end.

Sizes: **S** under an hour, **M** half a day, **L** more.

| # | Finding | Size |
|---|---|---|
| 1 | A cloud key that stops working loses the meeting, almost silently | M |
| 2 | A graphics driver fault kills the engine mid-meeting; there is no CPU fallback | M |
| 3 | Smart App Control blocks the installer outright; winget is free and unused | M |
| 4 | One missing audio device stops the whole recording from starting | M |
| 5 | Security audit fails on `main`, and dependency updates have stopped | S |
| 6 | After an engine crash, the notice doesn't say the recording ended | S |
| 7 | Retained audio stops when transcription does | S |
| 8 | README and RELEASING say things that are wrong today | S |
| 9 | `cargo install auricle-cli` installs a version with broken summaries | S |
| 10 | Dictated text can be lost, though the README says it can't | S |
| 11 | Nothing visible says a recording is running | S |
| 12 | The Vulkan build and the MSI are first built when a release is tagged | M |
| 13 | A device lost mid-meeting is never reopened | L |

**Before tagging 0.5.6:** 5, 8 and 9. All small, and 5 turns CI red on the
next push.

---

## 1. A cloud key that stops working loses the meeting, almost silently (M)

Two ways, for anyone using cloud transcription:

- **Deepgram.** Start answers success before Deepgram is contacted
  (`crates/auricle-stt/src/deepgram.rs:347`). A wrong, expired or
  out-of-credit key is then refused for good (`:463`, `:624`). Both
  channels stop feeding (`crates/auricle-server/src/engine.rs:2170`) and
  the session ends as a normal stop (`:912`–`:918`). The same happens on a
  reconnect mid-meeting.
- **Groq or OpenAI-compatible.** A refused key fails one chunk at a time
  (`crates/auricle-stt/src/openai_batch.rs:367`, `:288`). The meeting runs
  its full length and saves nothing.

Almost nothing tells the user. The dashboard shows the error only while the
meeting is live (`ui/src/views/SessionView.tsx:598`), and session end clears
that state (`ui/src/store.ts:362`), so in the Deepgram case the reason
vanishes at once. The overlay and tray ignore `error` and `device_lost`
entirely. Audio isn't kept by default
(`crates/auricle-core/src/config.rs:35`), so there is nothing to recover.

**Fix:** keep the error on screen after the session ends and store it in the
session's `meta`; have the overlay raise a notice when a recording ends that
the user didn't stop, or reports a refused key.

## 2. A graphics driver fault kills the engine mid-meeting (M)

Since 0.5.4 local Whisper uses a dedicated GPU by itself
(`crates/auricle-stt/src/whisper_local.rs:56`). The bundled Vulkan code calls
`exit(1)` when a GPU wait fails (`ggml-vulkan.cpp:100`–`:106`, used at `:1984`
and elsewhere, in `whisper-rs-sys` 0.15.0). That ends the engine process: no
error to catch, and no record in `diagnostics.jsonl`, which only sees panics.

The overlay restarts the engine up to five times
(`overlay/src-tauri/src/engine.rs:481`), on the same GPU each time. The only
way out is editing `use_gpu = false` into `auricle.toml` by hand
(`README.md:526`).

Affects everyone on the default provider with a dedicated GPU. How often it
happens is unknown (see Unconfirmed).

**Fix:** a "use the graphics card" switch in Settings, and start on the CPU
after a crash while the GPU was in use.

## 3. Smart App Control blocks the installer outright (M)

`README.md:201` tells people to click **More info → Run anyway**. On a PC
with Smart App Control on, that isn't offered: unknown unsigned code is
[blocked by default](https://learn.microsoft.com/en-us/windows/apps/develop/smart-app-control/overview),
and there is
[no way to allow a single app](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/smart-app-control-frequently-asked-questions).
The README doesn't mention it. For everyone else, unsigned files
[start from zero reputation each release](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation).

| Option | Cost | Open to a solo MIT maintainer? | SmartScreen | Smart App Control |
|---|---|---|---|---|
| winget | Free | Yes; [checks don't ask for signing](https://learn.microsoft.com/en-us/windows/package-manager/package/repository). Not listed today | Probably no prompt (Unconfirmed) | Still blocked |
| [SignPath Foundation](https://signpath.org/terms) | Free | Maybe. MIT and CI-built fit; it wants "verifiable reputation", MFA, a code-signing policy page, and approval per release. Publisher shown is SignPath Foundation | Warns until reputation builds | Passes |
| [Azure Artifact Signing](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options) (was Trusted Signing) | About $10/month | Individuals in the USA and Canada only | Warns until reputation builds | Passes |
| OV certificate | $150–300/year | Yes | Warns until reputation builds | Passes |
| EV certificate | $400+/year | Not worth it: the instant SmartScreen pass ended in 2024 | Same as OV | Passes |
| Microsoft Store, as MSIX | Free | Yes, but needs MSIX packaging and no self-updater (L) | Never warns | Passes |
| Microsoft Store, as MSI | Price of a certificate | Yes, but the MSI [must already be signed](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msi/app-package-requirements) | No prompt | Passes |

**Fix:** submit to winget, apply to SignPath, and add a Smart App Control
line to the README. Don't pay for a certificate yet.

First run is fine: setup, the home screen and Settings all say when Ollama
is missing.

## 4. One missing audio device stops the whole recording from starting (M)

Start opens the mic, then system audio, and gives up if either fails
(`crates/auricle-server/src/engine.rs:1066`). Devices are matched by exact
name with no fallback (`crates/auricle-capture/src/devices.rs:73`), and setup
saves the name (`ui/src/views/Onboarding.tsx:81`). So:

- Pick a Bluetooth headset during setup, leave it in a bag, and every
  recording is refused until the setting is changed.
- A desktop with no mic can't record the other side of a call at all.

The error is shown, so this costs the start of a meeting rather than all of
it.

**Fix:** fall back to the default device with a warning, and record whichever
side opens. `devices.rs` has no tests; add some with this.

## 5. Security audit fails on `main`, and updates have stopped (S)

The [7 December run](https://github.com/ManeeshJupalle/Auricle/actions/runs/47819612061)
(a pull request that only bumps a GitHub Action, so the failure is `main`'s)
failed `cargo audit` on the engine's lockfile, which stops the job before it
reaches the overlay's. Between them, the two lockfiles have five advisories:

- `serde_json` 1.0.154:
  [RUSTSEC-2026-0649](https://rustsec.org/advisories/RUSTSEC-2026-0649.html)
  and [0650](https://rustsec.org/advisories/RUSTSEC-2026-0650.html), fixed in
  1.0.157, and [0659](https://rustsec.org/advisories/RUSTSEC-2026-0659.html),
  fixed in 1.0.156
- `url` 2.5.8:
  [RUSTSEC-2026-0592](https://rustsec.org/advisories/RUSTSEC-2026-0592.html),
  fixed in 2.5.9
- `cookie` 0.18.1, overlay only:
  [RUSTSEC-2026-0594](https://rustsec.org/advisories/RUSTSEC-2026-0594.html),
  fixed in 0.18.3

Both lockfiles still hold the old versions (`Cargo.lock:2637`, `:3321`;
`overlay/src-tauri/Cargo.lock:3305`, `:4479`). Real risk looks low: the one
endpoint that parses free-form JSON (`crates/auricle-server/src/api.rs:1346`)
is local and same-origin. But the next push and every pull request will fail.

Why nobody was told:

- CI runs only on push and pull request (`.github/workflows/ci.yml:3`), and
  the release workflow runs no audit.
- Dependabot alerts and security updates are switched off.
- No Cargo or npm update has been opened since 16 November; the weekly runs
  since cover GitHub Actions only. Five root Cargo pull requests are open, and
  [five is the default limit](https://docs.github.com/en/code-security/dependabot/working-with-dependabot/dependabot-options-reference).

**Fix:** `cargo update -p serde_json -p url -p form_urlencoded` in the engine
(without `form_urlencoded`, `url` stays on 2.5.8), and
`cargo update -p serde_json -p url -p cookie` in `overlay/src-tauri`; turn on
Dependabot alerts; add a weekly schedule to CI; group updates in
`dependabot.yml`; clear the queue below.

### The pull request queue

Merge after 0.5.6 is committed, as it touches the same lockfiles.

| Pull request | Verdict |
|---|---|
| #46 setup-node | Merge. Its red check is the audit above, not its own change |
| #36 geist-mono, #38 and #45 serde, #41 and #44 vite, #42 rust-embed, #43 regex | Merge. Minor or patch, all green |
| #35 rmcp 3.10.0 | Merge. One fix and one feature Auricle doesn't use |
| #37 sha2 0.11 | Merge. Green; used only to checksum models; 0.11.1 is already in `Cargo.lock` |
| #39 and #40 TypeScript 7 | Merge together. [7.0 ships no API](https://devblogs.microsoft.com/typescript/announcing-typescript-7-0/), which breaks tools that import it, but this repo only runs `tsc --noEmit`, and both are green |

None needs closing. The green checks are from 17 November, so let each rebase.

## 6. After a crash, the notice doesn't say the recording ended (S)

The overlay says "The engine stopped unexpectedly. Restarting it…"
(`overlay/src-tauri/src/lib.rs:802`). A recording in progress is closed and
not resumed (`README.md:240`). Someone in a call will assume it carried on.
The overlay already polls engine state, so it knows.

**Fix:** add "Your recording ended at 14:32. Start a new one." Resuming by
itself would be M.

## 7. Retained audio stops when transcription does (S)

With "keep audio" on, the saved file should be the backstop. But the drain
thread exits as soon as the transcription side goes away
(`crates/auricle-server/src/engine.rs:2038`), so finding 1 ends the audio too.
`README.md:405` names only the 12 h and 36 h limits.

**Fix:** keep writing audio until stop, whatever happens to transcription.

## 8. README and RELEASING say things that are wrong today (S)

- `README.md:581`: the GPU build "has never been compiled or run". It has
  shipped since 0.5.4, and `README.md:48` says so.
- `README.md:389`: "one ~39 MB binary". That is now the installer's size;
  the 0.5.4 changelog says the GPU code adds about 55 MB to the engine.
- `README.md:40` (uncommitted): "latest release is v0.5.6", and
  `CHANGELOG.md:3` dates it 18 November. GitHub's latest is 0.5.5. Publish the
  same day, and fix the date.
- `README.md:254`: a failed paste "never loses your words". See finding 10.
- `RELEASING.md:67`: an EV certificate gives "instant zero-warning trust". Not
  since 2024. `RELEASING.md:57`: "Azure Trusted Signing" was renamed, and the
  country limit matters.
- `RELEASING.md:122`: the gate checks `GGML_AVX512` is off. It checks
  `GGML_AVX2` is on (`.github/workflows/release.yml:154`).

Tags v0.4.1 and v0.5.0 have no GitHub release; the changelog explains why, so
leave them.

## 9. `cargo install auricle-cli` installs broken summaries (S)

crates.io has 0.4.0, from August. Its default Groq model was shut down (0.5.3
changelog), so cloud summaries fail. It also lacks the `export --out` shown at
`README.md:216`, dictation, MCP, and the SQLite security fix in 0.5.0. Only 44
downloads in total, but it is the README's command for the engine.

**Fix:** publish 0.5.6 (`RELEASING.md:163`; needs the maintainer's login). If
crates.io won't be kept current, drop the command instead.

## 10. Dictated text can be lost (S)

If another program holds the clipboard for two seconds, or something is copied
before the paste is read, the text is dropped
(`overlay/src-tauri/src/dictate.rs:224`, `:241`, `:767`) and the pill says it
"could not be pasted or put on the clipboard" (`dictation.rs:516`). Up to five
minutes of speech, with no copy anywhere.

**Fix:** hold the last dictation in memory until the next one, with a "Copy
last dictation" tray item. That still keeps nothing on disk.

## 11. Nothing visible says a recording is running (S)

Only the tray icon's hover text changes
(`overlay/src-tauri/src/lib.rs:755`), and starting from the tray succeeds in
silence. People forget it is on, or wrongly think it is.

**Fix:** a red-dot tray icon while recording. While there, also check for
updates daily: today it happens only at launch (`:1176`), and the app lives in
the tray for weeks.

## 12. The Vulkan build and MSI are first built at release time (M)

CI never compiles `--features vulkan` or the installer. The
[first 0.5.4 release run](https://github.com/ManeeshJupalle/Auricle/actions/runs/43978314417)
failed in that step and needed commit `c0b43cc`.

**Fix:** run the release build without signing or publishing, weekly and on
demand.

## 13. A device lost mid-meeting is never reopened (L)

Unplug and replug a chosen headset and that side stays silent for the rest of
the meeting (`README.md:400`). The banner is only in the dashboard. A selected
"default" device follows Windows and isn't affected.

**Fix:** retry the device, then the default. Do it after 4, which adds the
fallback.

---

## Features worth considering

Five at most, in the order a first-time user would notice.

1. **Sound check in setup (S–M).** Let people see their mic and system audio
   register before the first real meeting. Level events exist, but only during
   a session.
2. **Start with Windows (S).** The dictation hotkey is dead until the app is
   opened, and nothing sets up autostart. Off by default, offered in setup.
3. **Transcribe saved audio again (L).** Already marked as future work
   (`crates/auricle-server/src/api.rs:1215`), and the way back from finding 1.
   `feed_wav` (`engine.rs:2068`) is a start, but it loads the whole file, and
   the 8-chunk queue (`crates/auricle-stt/src/queue.rs:18`) would drop speech.
   *Built 2026-12-19* in `crates/auricle-server/src/engine/retranscribe.rs`:
   the tracks are read in blocks, and a piece is fed only when the session
   has room, so the queue never fills.
4. **A larger Whisper model for GPU users (S, plus a benchmark).** Settings
   stops at `small` (`ui/src/views/Settings.tsx:249`), chosen when everything
   ran on the CPU. Adding one is a table row
   (`crates/auricle-stt/src/model.rs:33`).
   *Measured 2026-12-19, and not added:* `large-v3-turbo` was less accurate
   than `small.en` with the short audio window the pipeline uses, and fell
   behind with the full one. `small.en` on the GPU is the larger model that
   works. Numbers in [benches/RESULTS.md](../benches/RESULTS.md).
5. **Offer to record when a call starts (L).** The most noticeable and the most
   expensive. It must be opt-in to fit the privacy promises.
   *Built 2026-12-20* in `overlay/src-tauri/src/calls.rs` and `offer.rs`,
   with the tray's **Offer to record calls** to turn it off. It ships on by
   default, the owner's decision that day, and not opt-in as written above:
   it only ever asks, and what it reads is which programs have the
   microphone, never sound. The signal is the audio
   session API (`IAudioSessionManager2` on each microphone): which processes
   have a running stream. The registry's record of microphone use
   (`CapabilityAccessManager\ConsentStore\microphone`) was tried first and
   is no longer written on Windows build 26300: a browser held the microphone
   and no entry appeared. Checked with a browser page holding the microphone;
   not checked against a real Zoom or Teams call.

## Unconfirmed

| Question | What would settle it |
|---|---|
| How often a GPU fault really happens | Restart the display driver (Ctrl+Win+Shift+B) while recording on the GPU |
| What closing the lid mid-recording does. No code handles sleep, and the session clock [counts time asleep](https://learn.microsoft.com/en-us/windows/win32/sysinfo/acquiring-high-resolution-time-stamps), so it may resume with the mic live and pad hours of silence (115 MB an hour per side) | Record, sleep the PC for ten minutes, wake it, check the state and file sizes |
| Whether an idle laptop sleeps during an in-person meeting | `powercfg /requests` while recording with no call app open |
| Whether winget avoids the SmartScreen prompt. [Its source](https://github.com/microsoft/winget-cli/blob/master/src/AppInstallerCLICore/Workflows/DownloadFlow.cpp) marks a hash-checked installer as trusted | Install the published package on a clean virtual machine |
| Whether SignPath accepts a project with 2 stars and 70 downloads | Apply |
| How many people have Smart App Control on | Not knowable from here |
| That the pull request limit is what stopped Dependabot | The Dependabot tab under Insights → Dependency graph |
| Whether a full disk loses transcript lines. A failed save is reported but not retried (`crates/auricle-server/src/engine.rs:2375`) | Record onto a nearly full disk |

## Checked and fine

Not worth auditing again soon: a ledger row is written before every cloud send
and the send is refused if it can't be; Host and origin checks; token
comparison; saved-audio path checks; read-only MCP, off by default; dictated
words stay out of the database and logs; database migrations; retention and
delete; updates are refused during a recording. The 0.5.6 changes read
correctly.

## Not reviewed

The architecture and build-prompt documents, most of `docs/API.md`, screen
reading (`auricle-vision`), the terminal commands, and accessibility.
