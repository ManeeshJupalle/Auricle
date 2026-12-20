# Latency Benchmark Results

Measured 2026-07-05 with `benches/latency` (release build), on:

- **CPU:** Intel Core i7-9750H @ 2.60 GHz (6C/12T), 32 GB RAM
- **OS:** Windows 11 Home 10.0.26200 · **Network:** residential Wi-Fi
- **Fixture:** `fixtures/tts_loopback_16k.wav` (15 s of TTS speech captured
  through the real WASAPI loopback path in Phase 1), fed at exactly
  real-time pacing (10 ms batches on a wall-clock schedule) through the
  production pipeline (Silero VAD → chunker → provider), 2 runs per
  provider.

Latency = wall-clock arrival of an event minus the end time of the audio it
covers. This covers everything after capture; WASAPI callback granularity
adds ~10 ms on top (Phase 1 measurement). Span-final chunks inherently
include the 500 ms VAD hangover inside this number — the pipeline cannot
know speech ended until the hangover elapses.

| provider | capture→partial p50 (ms) | p95 | capture→final p50 (ms) | p95 | partials | finals |
|---|---|---|---|---|---|---|
| whisper-local (base.en) | 1 868 | 3 036 | 2 626 | 4 251 | 10 | 8 |
| deepgram (nova-3) | 140 | 215 | 539 | 566 | 22 | 8 |
| groq-whisper (large-v3-turbo) | 247 | 445 | 269 | 5 805 | 16 | 8 |

## Budget scorecard (architecture §8)

| Budget | Target | Measured | Verdict |
|---|---|---|---|
| capture→partial, cloud streaming | < 1.0 s | deepgram p50 0.14 s / p95 0.22 s | **pass** |
| capture→final, local CPU | < 2.5 s after speech pause | whisper base.en p50 2.63 s | **miss by ~0.13 s** |
| idle CPU (capturing, silence) | < 3 % | 2.4 % of one core (Phase 2, 45 s silence run) | pass (single-core basis) |
| RAM (whisper small.en loaded) | < 1.5 GB | not re-measured this phase | pending |
| UI partial update re-render | single row | by construction (Phase 5); profiler pass pending | pending (manual gate) |
| binary size, default features | < 40 MB + models | 31.3 MB incl. embedded UI | pass |

### Miss root causes (not hidden)

- **whisper-local final p50 2.63 s vs 2.5 s:** two stacked costs. (1) The
  500 ms VAD hangover is inside every span-final measurement — speech-pause
  finals cannot beat 0.5 s even with instant inference. (2) base.en
  inference on this 2019 6-core laptop runs ~1.4–2.9 s per ~2–5 s chunk
  even with the proportional `audio_ctx` optimization (Phase 2 report).
  Newer CPUs, the Vulkan feature, or quantized models would close the gap;
  `small.en` is substantially over budget on this machine (Phase 2: p50
  ~74 s backlogged — do not use it for live transcription on hardware of
  this class).
- **groq-whisper final p95 5.8 s:** batch-per-chunk uploads serialize; when
  a span closes right after a max-chunk final, the tail chunk queues behind
  the in-flight upload. The p50 (0.27 s) reflects the fast path; the p95
  reflects that queueing. Structural to batch APIs, mitigated by the
  drop-oldest-interim queue, and the reason deepgram is the recommended
  low-latency cloud provider.
- Tail events that only flush on Deepgram's `CloseStream` are stamped at
  drain time (slight overstatement for those few events; affects p95 only).

Reproduce: `cargo run --release -p auricle-latency-bench -- --stt <provider>
[--model base.en] [--repeat 2]` with provider keys in env.

## Local Whisper on the GPU

Measured 2026-12-19 on the same laptop's GTX 1660 Ti (6 GB, driver 617.42)
with a Vulkan build (`--features auricle-stt/vulkan`, `GGML_NATIVE=OFF`).
Two inputs: the fixture above, 3 runs, and a 60 s clip of a conference talk
(one speaker, a live audience; not in the repo), 1 run. Latencies in ms.

| model | partial p50 | p95 | final p50 | p95 | model load | GPU memory |
|---|---|---|---|---|---|---|
| base.en, fixture | 123 | 290 | 146 | 329 | 1.3 s | 0.8 GB |
| small.en, fixture | 218 | 397 | 226 | 254 | 3.4 s | 1.2 GB |
| base.en, talk | 175 | 329 | 210 | 1 106 | | |
| small.en, talk | 254 | 402 | 362 | 1 305 | | |

The talk's final p95 is its slowest final, and it is about the same for both
models. It is mostly not inference: the 500 ms VAD hangover, the interim that
was ahead of it in the queue, then its own decode (0.2 to 0.4 s). The one
exception is a short final that used its retries: 1.2 s, where it took 4.3 s
before the limits below.

### The decode limits

Before 2026-12-19 a decode had no limit, and the GPU showed what that cost.
On the CPU most interims are dropped before they run. On the GPU every one
is decoded, including the first 1.2 s of each line, cut off mid-word, where
the decoder most often repeats a phrase until its 220 tokens run out. A poor
decode was then retried at up to five higher temperatures. The same talk,
before and after each chunk got a token limit and interims a single pass:

| model | worst partial before | after | worst final before | after | word errors before | after |
|---|---|---|---|---|---|---|
| base.en, GPU | 3 918 | 348 | 3 790 | 1 106 | 18 | 18 |
| small.en, GPU | 3 732 | 619 | 6 442 | 1 305 | 13 | 13 |
| base.en, CPU | 2 951 | 3 004 | 4 921 | 6 270 | 18 | 18 |

The final text was identical before and after in all three. On the CPU the
finals took the same time to decode (36.3 s and 35.9 s in total); the
difference in the row is which interims ran ahead of them. Word errors are
out of 186, against a reference typed for this test and not checked against
the talk's published transcript: one clip, so a rough guide and no more.

### large-v3-turbo: measured, not added

The same talk, on the GPU:

- **With the shortened audio window the pipeline uses,** it kept up
  (partial p50 about 0.3 s) but made 19 to 36 word errors over four runs with
  different retry settings, against 13 for `small.en`. It finishes a cut-off
  chunk with words nobody said, and loops on short ones. The 5-bit quantized
  file ranged from 10 to 94 errors over three runs.
- **With the full 30 s window,** an interim took 1.0 s and a final 6.6 s on
  average (41 s at worst). It fell behind, shed 6 chunks and lost 4 finals.
  The quantized file averaged 3.2 s a final and shed 2 chunks.
- It loads in 10 to 12 s and takes 2.3 GB of GPU memory (4 s and 1.3 GB
  quantized), on a card the summary model also wants.

`small.en` with the full window made 8 errors against 13, at partial p50
386 and final p50 628. That is not adopted: one clip on one card, and a
slower dedicated card may not keep up with it.

Reproduce: `cargo run --release -p auricle-latency-bench --features
auricle-stt/vulkan --target-dir target/vk -- --stt whisper-local --model
small.en [--cpu] [--wav clip_16k_mono.wav]`. Every event is printed with its
latency, and finals with their text.
