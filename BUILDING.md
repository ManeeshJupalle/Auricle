# Building Auricle (Windows)

## Prerequisites

| Tool | Why | Install |
|---|---|---|
| Rust (pinned in `rust-toolchain.toml`) | everything | rustup.rs; rustup fetches the pinned version on first use |
| Visual Studio Build Tools 2022 (C++ workload) | MSVC linker + whisper.cpp | VS installer |
| CMake | whisper.cpp build | bundled with VS Build Tools, or `winget install Kitware.CMake` |
| **libclang** | bindgen for whisper-rs | `pip install libclang` **or** `winget install LLVM.LLVM` |
| Node.js ^22.12, ^24, or >=26 | building and testing the web UI (Vitest's requirement) | nodejs.org |

### The libclang finding (read this if the build fails on whisper-rs-sys)

`whisper-rs-sys` runs bindgen at build time, and **its bundled fallback
bindings do not compile on Windows** — they were generated on Linux and
carry glibc struct-layout assertions that fail under MSVC (verified; see
`docs/PHASE2_PIPELINE_REPORT.md`). bindgen also *panics* rather than
erroring when libclang is missing, so the crate's documented
`WHISPER_DONT_GENERATE_BINDINGS` escape hatch is unreachable. libclang is
therefore a hard requirement.

`.cargo/config.toml` pins two `[env]` paths for this machine class:

```toml
[env]
CMAKE = '<path to cmake.exe>'          # VS-bundled CMake, not on PATH by default
LIBCLANG_PATH = '<dir containing libclang.dll>'
```

Adjust both to your machine (a `pip install libclang` wheel's `native/` dir
works; so does `C:\Program Files\LLVM\bin`). Cargo's `[env]` does **not**
override variables already set in your environment, so CI or your shell can
always take precedence by exporting them.

The same table sets `CMAKE_C_FLAGS_RELEASE` and `CMAKE_CXX_FLAGS_RELEASE` to
CMake's own defaults for MSVC. Without them the `cmake` crate drops `/O2` and
`NDEBUG` from a release build, and whisper.cpp comes out unoptimized. Cargo
doesn't track them, so a release build made before they were added keeps its old
flags until you run `cargo clean --release -p whisper-rs-sys`.

Two more empirical Windows notes:

- Build from a **short path** (e.g. `D:\Auricle`). MSBuild's FileTracker
  fails with `FTK1011` when the whisper.cpp build runs under a deep/temp
  path.
- whisper.cpp is compiled `opt-level = 3` even in dev profiles
  (`[profile.dev.package.whisper-rs-sys]` in the workspace manifest) —
  unoptimized whisper is unusably slow for the live pipeline.

## Build

```
cd ui && npm ci && npm run build && cd ..   # web UI → crates/auricle-server/ui-dist
cargo build --release                        # one self-contained binary
.\target\release\auricle.exe --help
```

The UI build must run **before** the release build: rust-embed snapshots
`crates/auricle-server/ui-dist` at compile time. After that, the exe runs
anywhere with no Node.

The first build also downloads a prebuilt ONNX Runtime from `cdn.pyke.io` and
checks it against a fixed hash
([SECURITY.md](SECURITY.md#a-prebuilt-library-in-the-engine)).

## Develop

- `cargo test` — full workspace suite (fixture-driven; no network, no keys).
- `cd ui && npm test` — vitest for the client store/reconnect logic.
- UI iteration without Rust rebuilds: `auricle serve` in one terminal,
  `cd ui && npm run dev` in another (Vite proxies `/api` and `/ws` to
  :4820).
- Whisper end-to-end test (needs the base.en model, ~10 s CPU):
  `cargo test -p auricle-stt --test whisper_e2e -- --ignored`.
- Latency benchmarks: `cargo run --release -p auricle-latency-bench --
  --stt whisper-local --model base.en` (see `benches/RESULTS.md`). For the
  GPU, add `--features auricle-stt/vulkan --target-dir target/vk` before the
  `--`; `--cpu` after it keeps that build on the processor.

## Feature flags

- `auricle-stt/cloud` (default on): deepgram + groq-whisper +
  openai-compat providers. Disable for a local-only build.
- `vulkan` (off by default; on `auricle-cli` and `auricle-stt`; release
  builds turn it on): whisper inference on the GPU, through whisper.cpp's
  Vulkan backend.

  ```
  cargo build --release -p auricle-cli --features vulkan
  ```

  Build time needs the [Vulkan SDK](https://vulkan.lunarg.com/): `VULKAN_SDK`
  must be set (the SDK installer does this; `whisper-rs-sys` panics without
  it and links `vulkan-1` from `%VULKAN_SDK%\Lib`), and CMake must find the
  SDK's `glslc` to compile the shaders. Keep the target directory's path
  short (`D:\Auricle\target` is fine): under a long one, such as a folder in
  `%TEMP%`, CMake's compiler check runs past Windows' 260-character path limit
  and fails with "No CMAKE_C_COMPILER could be found". The shaders make the
  engine about 55 MB larger.

  Such a build runs Whisper on the first dedicated GPU ggml finds, and says
  which on stderr (`whisper: running on the GPU (…)`). Integrated graphics
  aren't used: they share the CPU's memory, and none has been measured against
  the CPU yet. With no dedicated GPU or no Vulkan driver, it runs on the CPU.
  To keep a GPU build on the CPU:

  ```toml
  [stt.whisper-local]
  use_gpu = false
  ```

  The engine links `vulkan-1.dll`, the Vulkan loader. Graphics drivers
  install it, and the MSI ships a copy so the engine starts on a PC without
  one. On an i7-9750H with a GTX 1660 Ti, `base.en` gives its first words in
  about 0.18 s on the GPU against 2.3 s on the CPU, with the same text.

## Overlay (the copilot shell, `overlay/`)

Tauri v2 app in its own cargo workspace; needs the WebView2 runtime
(preinstalled on Windows 11) plus the same Rust/Node toolchain.

```
set GGML_NATIVE=OFF                                      # PowerShell: $env:GGML_NATIVE = 'OFF'
cargo clean --release -p whisper-rs-sys                  # see below
cargo build --release -p auricle-cli --features vulkan   # engine first (the MSI bundles it); needs the Vulkan SDK
mkdir overlay\src-tauri\binaries                         # gitignored, so absent on a fresh clone
copy target\release\auricle.exe overlay\src-tauri\binaries\auricle-x86_64-pc-windows-msvc.exe
powershell -ExecutionPolicy Bypass -File overlay\src-tauri\stage-vc-runtime.ps1   # C++ runtime and Vulkan loader for the MSI
cd overlay && npm ci && npx tauri build --config src-tauri/tauri.release.conf.json
                                                         # MSI in overlay\src-tauri\target\release\bundle\msi\
```

The engine needs four Visual C++ runtime DLLs that Windows doesn't come with.
The script copies them out of Visual Studio and `tauri.release.conf.json` adds
them to the MSI, beside the engine. A plain `npx tauri build` still works, but
its MSI only runs where something else has installed that runtime. The script
also copies the Vulkan loader the SDK installed in System32, after checking
that it is the SDK's version and signed by LunarG, and refuses an engine built
without `--features vulkan`.

An MSI is for other machines, so its engine must not be built for this one.
ggml has no runtime CPU dispatch and `GGML_NATIVE` defaults on, so without
the variable the engine uses whatever this CPU has and can crash on one that
lacks it. Off selects ggml's portable AVX2 set. Cargo doesn't track the
variable, so a build left in `target\release` would be reused with its old
flags: that is what the `cargo clean` is for. `release.yml` sets the same
variable, then checks that it reached CMake.

Empirical warning: a plain `cargo build --release` in `overlay/src-tauri`
does **not** produce a production overlay — without the `custom-protocol`
feature the binary still points at the dev server URL and renders a blank
(or, worse, someone else's) page. Use `npx tauri build`, or pass
`--features custom-protocol` explicitly.

Dev iteration: `npx tauri dev` (vite on :1420 with hot reload). Tests:
`npm test` (vitest) and `cargo test` in `overlay/src-tauri`. Set `AURICLE_EXE`
to an engine's path to have the overlay start that one; only debug builds read
it.

### MSI install scope

The MSI **installs per-user by default** (no elevation,
`%LOCALAPPDATA%\Programs\Auricle Copilot`) via a dual-purpose WiX package
(`overlay/src-tauri/wix/main.wxs` — tauri-bundler's stock template with
`ALLUSERS=2` + `MSIINSTALLPERUSER=1` baked in; the other two local changes
stop the installed engine before an upgrade or uninstall, and remove the
Start with Windows entry on uninstall). For a machine-wide install (requires
elevation):

```
msiexec /i "Auricle Copilot_x.y.z_x64_en-US.msi" ALLUSERS=1 MSIINSTALLPERUSER=""
```

On a PC other people have accounts on, keep the default folder or install
machine-wide into Program Files. Their accounts may be able to change the
program in a folder elsewhere, such as `C:\Auricle`.

Upgrade a machine-wide copy the same way. Tray → **Check for updates** does it
for you: a copy running from under Program Files is updated with `ALLUSERS=1`,
and Windows asks for permission.
