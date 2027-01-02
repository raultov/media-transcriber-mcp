# Changelog

All notable changes to `media-transcriber-mcp` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Release notes live **here**, not in `README.md`. See `AGENTS.md` for the rule.

## [Unreleased]

### Fixed

- **With an NVIDIA GPU, the server could stay on the CPU until it was restarted**, if something else took the memory of the GPU just as the model was being loaded. The driver goes on denying a process as much memory as it has denied it once, or more, however much is free, until the process frees some. It is made to forget now. `cargo install` from crates.io does not have this, as it uses the upstream `whisper-rs-sys`.

## [0.14.1] - 2027-01-02

### Fixed

- **The server goes back to the GPU once there is room for the model.** When something else took its memory, such as a local LLM or a game, the model moved to the CPU and stayed there until it had been idle for 10 minutes (`--model-idle-timeout`), however much memory was free: 30 seconds of speech with the default model went on taking 9.5 s instead of 0.5.
- **The server no longer dies when the memory of the GPU runs out, whenever that happens.** 0.14.0 only looked at it before each transcription. With under 15 MiB left it did not even start; something else could take it while the speech was being found, which takes 7 s in an hour of audio; `medium` and `large-v3` need more than it asked for; and with under 60 MiB left it seemed to be plenty. Now the server looks again right before decoding and knows what each model takes. If the memory still runs out halfway, the call fails with an error and the next one works. `cargo install` from crates.io does not have that last part, as it uses the upstream `whisper-rs-sys`.
- **A crash leaves no audio behind.** Most Linux systems save the memory of a program that crashes, and Ubuntu may send it to its servers. That of this server, and of the programs it starts, is now kept out.

### Changed

- `media-transcriber-core` 0.2.5, from 0.2.4.

## [0.14.0] - 2027-01-01

### Changed

- **Audio with under 25 s of speech takes some 40 % less time with `base` and `small`**, with `vad` on, as it is by default. Whisper hears as much as the audio lasts, instead of 30 s. On 8 cores of a Ryzen 9 7950X, a sentence of 10 s takes 1.2 s with `small` instead of 2.2, and 0.4 s with `base` instead of 0.7. A few words may differ, but the text is as good: of 390 sentences in Spanish, English and Russian, `small` gets 9 % of the words wrong and `base` 15 %, either way. With more speech, or with the other models, such as the default one, nothing changes.
- `media-transcriber-core` 0.2.4, from 0.1.0.

### Fixed

- **The server no longer dies when something else fills the memory of the GPU once the model is there**, such as a local LLM or a game. The Linux and Windows binaries check the free memory before each transcription, and go on with the CPU when it is not enough.

## [0.13.5] - 2027-01-01

### Fixed

- **A transcription on the CPU no longer takes forever while other programs use it**, such as a build. The threads of whisper.cpp wait for each other thousands of times, and they did it without letting go of the processor, even when the one they waited for needed it. With 12 of 16 processors taken, 9 seconds of speech with `base` took from 15 to over 40 s, and now 1; with the 4 of a GitHub runner with Windows taken, 11 seconds took almost 3 minutes, and now 7 s. A longer one no longer depends on what else is open: 5 minutes of audio took from 14 to 36 s, and now 14. The vendored copy sleeps while it waits, and uses fewer threads for the decoder when they get in each other's way. With a free CPU nothing changes, and neither does the text. `cargo install` from crates.io does not have it, as it uses the upstream `whisper-rs-sys`.

## [0.13.4] - 2026-12-27

### Changed

- **A call that does not name the language no longer pays for it twice.** whisper.cpp encoded the first 30 s once to detect the language and again to transcribe them; the vendored copy keeps the result. On the CPU of a Ryzen 9 7950X, a clip of 5 s with `large-v3-turbo-q5_0` takes 5.8 s instead of 10.7, and with `base` 0.6 s instead of 0.8. The text does not change.

## [0.13.3] - 2026-12-27

### Fixed

- **The server no longer dies when the model does not fit in the free memory of the GPU**, such as while a local LLM or a game has it. whisper.cpp ignored that the memory could not be allocated and aborted; the vendored copy reports it now, and the model is loaded on the CPU, as was meant.

## [0.13.2] - 2026-12-26

### Fixed

- **The Windows binary decoded some 15 times slower than it should on the CPU.** whisper.cpp was built without optimizing: the `cmake` crate drops `/O2` with the Visual Studio generator and `whisper-rs-sys` does not put it back. On a 4-core GitHub runner, 11 seconds of speech with `base` took 49 s with 0.13.1, and take 3.2 s now. Earlier Windows releases were built the same way. The vendored `whisper-rs-sys` now passes the flags, and the release job fails if any target is built without them.

### Changed

- **The Linux arm64 binary is almost four times faster on the CPU, and needs ARMv8.2** with the `fp16` and `dotprod` extensions (Raspberry Pi 5, AWS Graviton2 and later). On an older CPU, such as a Raspberry Pi 4, install with Cargo.
- The README explains the two variables that `cargo install` from crates.io needs on Windows, where the upstream `whisper-rs-sys` is used.

## [0.13.1] - 2026-12-25

### Fixed

- **A window of an online video could come back with the text of another one, and no error.** The audio was always saved as `/tmp/<video id>.mp3`, whatever the window, and never deleted, and yt-dlp takes a file with that name for the finished download. After one `start_timestamp` / `duration_secs` window of a video, any other window of it, and the whole video too, returned the text of the first one with the timestamps of the one requested. Every call now downloads to a temporary directory of its own, deleted as soon as the audio is converted. All online sources were affected since 0.7.3, so transcripts made in windows with those versions are worth checking.
- **An occasional `HTTP Error 403: Forbidden` from YouTube no longer fails the call.** YouTube refuses some media URLs even to an up-to-date yt-dlp (5 of 24 when measured), and a new run gets new ones, so a rejected download is now tried up to five times. The three tools benefit from it.

### Changed

- **Windows of online videos are cut locally from the whole audio**, instead of downloading only the section. yt-dlp leaves sections to ffmpeg, which YouTube slows down to about playback speed: a 20-minute section takes some 14 minutes, and the whole audio of a 98-minute video about 15 seconds. It uses more bandwidth in exchange (83 MB per call for that video). The audio is no longer transcoded to mp3 on the way.
- **The server no longer asks the platforms for subtitle tracks before running Whisper.** It never got to use one since 0.4.2, because it read the path of the file at a yt-dlp stage that does not run with `--skip-download`. Transcripts come from Whisper, as they always did.
- The README lists `yt-dlp` as a requirement, and why it has to be up to date.

## [0.13.0] - 2026-12-20

### Added

- Contract tests for the `tools/list` result and the command line (`tests/contracts/`), and an opt-in end-to-end suite with reference transcripts and a latency and memory benchmark (`tests/e2e_transcribe.rs`, on a local corpus built by `tests/build_golden_corpus.sh`).
- `make lock` refreshes `Cargo.lock` outside the `media-transcriber/` development workspace (see `AGENTS.md`).

### Changed

- Decoding (Whisper, Silero VAD, the loaded-model cache and the GPU/CPU selection) now lives in the [`media-transcriber-core`](https://crates.io/crates/media-transcriber-core) crate, shared with the upcoming `media-transcriber-dictate`. Transcripts, `tools/list` and the command line are unchanged; on stderr, the `VAD: kept …` line now comes after decoding instead of before.

## [0.12.2] - 2026-12-16

### Fixed
- **Requests sent before `initialize` are answered.** The server left a request it does not implement unanswered when it came before `initialize`, so the Antigravity CLI (agy 1.5.31), which sends `server/discover` first, waited forever for the server to connect ("MCP: 3 server(s) still connecting") and every headless run hung. The server now answers with a JSON-RPC `-32601` error and serves `initialize` and `tools/list` on the same connection. The cause was in `rust-mcp-sdk` up to 1.1.0, fixed in 1.1.1.
- **Linux release builds failed to link** (`undefined symbol: set_rows_f32_i32_rte_data` and the rest of the `set_rows_*_rte` family) on x86_64 and arm64. conda-forge published glslang 16.7.0 on 2026-12-03, and the release job's unpinned solve picked it up: it emits the `RoundingModeRTE` execution mode twice for ggml's `set_rows` shaders, `glslc -O` rejects the result, and ggml's shader generator drops those shaders without failing the build. `.github/scripts/release-gpu-backend.sh` now pins `glslang=16.6.0` and `spirv-tools=2026.4` next to `shaderc=2026.4`: the newest versions on conda-forge when v0.12.1 was built.

### Changed
- `rust-mcp-sdk` 1.1.1 (from 0.8.3), with `rust-mcp-schema` 1.0.0 and `rust-mcp-transport` 1.0.1. The SDK no longer pulls in Axum. Code change: `McpServerOptions` takes `message_observer: None`.
- Only the SDK features a stdio server uses are enabled (`server`, `macros`, `stdio`), as in browser-control-mcp. Its defaults (`client`, `auth`, `sse`, `streamable-http`) brought in `jsonwebtoken` with `aws-lc-rs` built without `prebuilt-nasm`, so the Windows release build stopped with "NASM command not found". `Cargo.lock` drops from 271 to 137 packages and no longer contains `aws-lc-sys`.

### Tests
- `tests/mcp_server_discover.rs` runs the binary over stdio with agy's sequence (`server/discover`, `initialize`, `notifications/initialized`, `tools/list`). It fails on 0.8.3. No model, GPU or network is needed; on Unix, stubs stand in for `ffmpeg` and `yt-dlp`.

---

## [0.12.1] - 2026-10-25

### Fixed
- **Long runs without VAD degraded to one or two words per segment** ([#10](https://github.com/raultov/media-transcriber-mcp/issues/10)) and stayed that way until the end of the file. Every 30 s window was decoded with the previous text as its prompt, timestamp tokens included, so once a window came out fragmented the next one copied the pattern. With `vad: false` and no `initial_prompt` the windows are now decoded without that context (`n_max_text_ctx = 0`; the `no_context` flag the issue suggested is already on and only resets state between calls). With an `initial_prompt` the context is kept, because whisper.cpp only passes the prompt through it.
- **Fragments are joined back into sentences** before formatting. A segment is merged into the previous one when both have the same speaker, the pause between them is under 0.5 s, the result stays under 15 s and the previous one does not end in `.`, `?`, `!` or `…`. Every segment keeps its first start time, and `text` has the same words in the same order. `replacements` now run after the merge, so they also match phrases that Whisper had split across fragments.

### Notes
- Measured on a 42-minute Spanish talk (`large-v3-turbo-q5_0`, `language: es`, Vulkan): without VAD, the decoder went from 2,126 segments (78% with ≤ 2 words, fragmented from 14:29) to 249 `timestamped_text` lines (0.8% ≤ 2 words, 27.3 KB). With an `initial_prompt` and no VAD it gives 326 lines (3.7%, 28.5 KB); with VAD, 277 lines (0.7%, 27.5 KB).
- Zero-duration segments and consecutive duplicate lines are not dropped. On that talk the zero-duration segments carried real words ("ahora", "ahí está"), so dropping them would lose text; merging absorbs them into the sentence around them.

---

## [0.12.0] - 2026-10-25

### Added
- **`replacements` parameter** ([#9](https://github.com/raultov/media-transcriber-mcp/issues/9)): a `{"wrong": "right"}` object of literal, case-sensitive fixes applied to the transcript text, for names `initial_prompt` did not fix (`{"Not.cafeta": "knot.kz"}`). The longest key wins and replaced text is not matched again, so the result does not depend on the order of the map. SRT indices and timestamps are never touched. It works on Whisper output and downloaded subtitle tracks alike. At most 200 entries; empty keys are rejected.
- **`output_path` parameter** ([#9](https://github.com/raultov/media-transcriber-mcp/issues/9)): writes the full transcript, in the requested format, to an absolute file path (creating parent directories, replacing an existing file atomically) and returns only the path, line and byte counts and a preview of the first 20 lines. A relative path or a write error is an error; the server never falls back to returning the whole transcript.

### Changed
- `base64` 0.22 → 0.23 (encodes the images returned by `capture_screenshot` and `sample_video_scenes`).

### Notes
- Measured on a 42-minute Spanish talk: with `output_path` the tool result is 0.7 KB for `srt` (37.6 KB file) and 1.6 KB for `text` (26.1 KB file). Without either parameter the output is byte-for-byte identical to 0.11.0.

---

## [0.11.0] - 2026-10-25

### Added
- **`timestamped_text` output format** ([#8](https://github.com/raultov/media-transcriber-mcp/issues/8)): one `[mm:ss] text` line per segment (`[h:mm:ss]` on every line when the media goes past the first hour). It has the same words as `text` and the same segment starts as `srt`, at a fraction of the size. Subtitle tracks downloaded from YouTube and the other platforms are served in this format too, without running Whisper.

### Changed
- **SRT output no longer prefixes every line with `[Speaker N]`.** Speaker detection only runs for `text_speakers`, so in SRT the label was always `[Speaker 1]`. SRT from Whisper now has the same shape as downloaded subtitle tracks.
- **An unknown `output_format` is rejected** with an error listing the valid values. It used to fall back to SRT silently, which hid typos.
- The tool description recommends `timestamped_text` for technical talks, and states that `text_speakers` needs an English `*-tdrz` model loaded through `WHISPER_MODEL_PATH`: none of the bundled models detects speakers.

### Fixed
- **`WHISPER_NO_GPU=1` stopped the server at startup** (`invalid value '1' for '--no-gpu'`): only `true` / `false` were accepted. It now also accepts `1`/`0`, `yes`/`no`, `y`/`n` and `on`/`off`, case-insensitively.

### Notes
- Measured on a 42-minute Spanish talk (`large-v3-turbo-q5_0`, VAD on, 339 segments): `srt` 40.7 KB → 37.6 KB, `timestamped_text` 28.5 KB, `text` 26.1 KB.

---

## [0.10.1] - 2026-10-24

### Fixed
- **`vad` had no effect since it was added in 0.8.0.** whisper.cpp only applies VAD in `whisper_full`, and the server decodes through `whisper_full_with_state`, which ignores the setting, so every transcription decoded the whole audio. The server now runs Silero VAD itself, decodes only the speech and maps the timestamps back to the original media. On silence, a typical Whisper hallucination ("Thank you.", "gracias por ver el video") is no longer produced.
- SRT segments no longer start in the silence before a sentence: when a segment starts in the last 0.5 s of speech before a pause and its words come after it, its start moves to after the pause.

### Notes
- Measured on a 42-minute Spanish talk (`large-v3-turbo-q5_0`, RTX 4060 Ti with Vulkan): 53 s per call without VAD, 39–46 s with it (VAD drops ~28 % of the audio as silence and itself takes ~5 s on one CPU thread). SRT segments starting inside a silence of 1 s or more: 50 without VAD, 0 with it.

---

## [0.10.0] - 2026-10-24

### Added
- **The loaded Whisper model is kept in memory between calls** ([#3](https://github.com/raultov/media-transcriber-mcp/issues/3)) instead of being loaded again for every transcription. Only one model is kept: a different `model` (or GPU setting) frees the previous one before loading the new one, so two models do not share RAM or VRAM (transcriptions are serialised; if the previous model were ever still in use, the server logs a warning instead of claiming it was freed). The server logs `Whisper model: loaded ... in N s` or `reusing ... (already loaded)` on every call.
- `--model-idle-timeout <SECS>` / `WHISPER_MODEL_IDLE_TIMEOUT` (default `600`, `0` = never) frees the model after that long without calls, counted from the end of the last transcription; a model in use is never freed.

### Notes
- Measured on Linux with an RTX 4060 Ti and `large-v3-turbo-q5_0` in the file cache, loading takes 0.2 s (GPU) / 0.3 s (CPU), which is what each later call now saves (30 s clip on the GPU: ~1.0–1.1 s per call before, ~0.8–0.9 s after). The gain is small on a warm file cache; the shared model is also the base for parallel chunked transcription ([#4](https://github.com/raultov/media-transcriber-mcp/issues/4)).

---

## [0.9.1] - 2026-10-24

### Added
- **GPU acceleration in the prebuilt binaries** ([#5](https://github.com/raultov/media-transcriber-mcp/issues/5)): the Linux (x86_64, arm64) and Windows release binaries are built with Vulkan, and the Apple Silicon binary with Metal. Every installer (shell, PowerShell, npm, Homebrew) installs that single binary; nothing is chosen at install time. Intel Macs stay CPU-only.
- **Startup GPU check:** a Vulkan build counts the usable devices before loading a model. Without one it decodes on the CPU with the same settings as a CPU build, so the output is identical, and the startup log says why (`CPU (built with Vulkan, but no usable GPU was found)`, `CPU (GPU device 7 not found; 1 Vulkan device(s) available)`, ...).

### Changed
- **whisper-rs-sys is vendored and patched** (`vendor/whisper-rs-sys`, see `vendor/README.md`): ggml-vulkan opens the Vulkan loader at run time instead of linking it, so a Vulkan binary also starts on machines without `libvulkan` / `vulkan-1.dll` and runs on the CPU there. The patch only applies to builds from this repository; `cargo install` from crates.io keeps the upstream crate and stays CPU-only by default.
- The release `gates` job also runs `make test FEATURES=vulkan`, which exercises the CPU fallback on a runner without a GPU.
- Pull requests now build every target's archives and installers (`pr-run-mode = "upload"`, uploaded as workflow artifacts, nothing is released), so a broken GPU toolchain shows up before a tag is pushed.

### Fixed
- The Vulkan build on Windows: ggml-vulkan's `vulkan-shaders-gen` sub-build exceeded the 260-character path limit under Cargo's build directory (`cl.exe` error C1041); it now builds in a short directory.
- A C++ exception from ggml-vulkan's device count (missing or too old Vulkan loader) no longer aborts the process.

### Notes
- Tested on Linux x86_64 with an RTX 4060 Ti (Vulkan) and in containers without a GPU, a Vulkan driver or `libvulkan` (CPU fallback, output identical to the CPU build). The Windows Vulkan binary was checked on a GitHub runner without `vulkan-1.dll`: it imports no Vulkan DLL, starts, falls back to the CPU and passes the test suite. Windows with a real GPU, Linux arm64 (Vulkan) and Apple Silicon (Metal) are built in CI but not yet tested on real hardware.

---

## [0.9.0] - 2026-10-24

### Added
- **Optional GPU acceleration** ([#1](https://github.com/raultov/media-transcriber-mcp/issues/1)): new Cargo features `cuda`, `vulkan` and `metal` select a whisper.cpp GPU backend at build time. On the GPU, flash attention is enabled. A 5-minute clip with `large-v3-turbo-q5_0` went from 154 s (CPU) to ~8.5 s with `vulkan` on an RTX 4060 Ti. The default build and the prebuilt binaries stay CPU-only.
- **CPU fallback:** if the model cannot be loaded on the GPU, the server logs a warning and retries on the CPU instead of failing the call. whisper.cpp already decodes on the CPU when it finds no GPU device.
- `--no-gpu` / `WHISPER_NO_GPU` forces CPU decoding in a GPU build; `--gpu-device <N>` / `WHISPER_GPU_DEVICE` picks the GPU on multi-GPU machines.
- The active backend is printed to stderr at startup (`Whisper backend: ...`).

### Changed
- The quality gates (`make check`) no longer use `--all-features`, since the GPU features need their own SDKs and `metal` only builds on macOS. Pass `FEATURES=<feature>` to run them on a GPU build. The release `gates` job also runs clippy with `--features vulkan`.

---

## [0.8.3] - 2026-10-18

### Fixed
- **Release build failing on Rust 1.99:** `clippy::double_must_use` (new in clippy 1.99) rejected `ProgressSink::notify` because `async-trait` 0.1.89 adds a bare `#[must_use]` to every `async fn` in a trait, on top of the future that is already `#[must_use]`. Bumped `async-trait` to **0.1.92**, which no longer emits that attribute. Source code is unchanged and no lint is silenced. The 0.8.2 tag never got release binaries because of this; 0.8.3 replaces it.

---

## [0.8.2] - 2026-10-18

### Fixed
- **MCP inactivity timeouts on long transcriptions:** MCP clients such as `opencode` and `@modelcontextprotocol/sdk` enforce a 30–60 s per-call inactivity timeout with `resetTimeoutOnProgress: true`. A 15-minute chunk with `large-v3-turbo-q5_0` takes several minutes to decode and was cut off before the result returned. The server now extracts `params.meta.progress_token` and streams `notifications/progress` every 5 s and on every `whisper-rs` progress tick (wired through `FullParams::set_progress_callback_safe`), so the client keeps the call alive until completion. The same heartbeat covers `capture_screenshot` and `sample_video_scenes` for their `yt-dlp` / `ffmpeg` invocations.
- **SRT timestamps were wrong for chunked transcriptions:** when chunking long media with `start_timestamp` + `duration_secs`, `ffmpeg` trims the WAV to start at `00:00:00` and Whisper's segment timestamps were relative to the chunk instead of the source video. The SRT output now offsets every segment by `start_timestamp` so timestamps match the absolute time in the original media.

### Changed
- **Concurrent Whisper decodes are serialised:** parallel tool calls now go through a process-wide `tokio::sync::Mutex`, so the second call no longer spawns another 16+ threads on top of the first (32 threads made a 5-minute clip ~13x slower on a 16-core/32-thread Ryzen 9 7950X). Queued calls keep heartbeating so they are not killed by the MCP client timeout.

---

## [0.8.1] - 2026-10-18

### Fixed
- **Portable x86_64 binaries (fix SIGILL on AMD Ryzen):** Disabled host CPU native instruction tuning (`GGML_NATIVE=OFF`, `WHISPER_NATIVE=OFF`) in `.cargo/config.toml` and CI workflows so binaries distributed via GitHub Releases, npm, and Homebrew compile with portable baseline AVX2/FMA instead of Intel Xeon-specific instructions (`AMX`) that crashed with `SIGILL` on AMD Ryzen CPUs (e.g. Ryzen 9 7950X).

---

## [0.8.0] - 2026-10-18

### Added
- **npm installation:** `npm install -g @raultov/media-transcriber-mcp` (and `npx -y @raultov/media-transcriber-mcp` to run it without installing). The package is a small wrapper that fetches the pre-compiled binary for your platform from GitHub Releases on `postinstall` — no compiling, no Rust toolchain.
- **Homebrew installation:** `brew install raultov/tap/media-transcriber-mcp` on macOS and Linux. The formula fetches the same pre-compiled binary and `brew upgrade` keeps it current.
- **PowerShell installer** for Windows, alongside the existing shell installer.
- **`aarch64-unknown-linux-gnu` builds**, so Linux on ARM64 is a first-class target.
- **Release preflight:** the release workflow refuses a tag whose version does not match `Cargo.toml`/`package.json`, or whose `CHANGELOG.md` section is missing, before anything is built or published.
- **`publish-check` and `version-check` gates** in `make check`: the crate must package cleanly and `package.json` must carry `Cargo.toml`'s version.
- **`language` parameter:** pass the spoken language ISO code (e.g. `es`, `en`) to skip fragile per-call auto-detection. Defaults to `auto`.
- **`initial_prompt` parameter:** vocabulary hint with the jargon, acronyms and proper nouns expected in the audio, so Whisper transcribes `WebMCP` or `knot.kz` instead of a similarly-sounding word.
- **`model` parameter:** select `large-v3-turbo-q5_0` (default), `medium`, `small` or `base`. `WHISPER_MODEL_PATH` still takes precedence.
- **`vad` parameter:** Silero VAD (on by default) removes silence and music before decoding, which is where most hallucinated sentences come from. The VAD model is downloaded and cached automatically.
- **Model resolution and caching** (`WhisperModel`): named models with their download URLs, atomic `.part` + rename downloads, and `~/.cache/media-transcriber-mcp/` reuse across sessions.
- **Quality gates:** `Makefile` (`make check`: `fmt-check`, `clippy`, `test`, `dupes`), `clippy.toml` thresholds, `dupes.toml` (duplication must stay at 0%) and the `[lints]` table denying `unsafe` and bare `#[allow]`.
- **`CHANGELOG.md`:** release notes moved out of `README.md`.

### Changed
- **Default model is now `large-v3-turbo-q5_0`** (was `base`). The small models replace words they cannot resolve with nonsense, which is far worse than being slow.
- **Beam-search decoding** with 5 candidates (was greedy, `best_of: 1`).
- **`whisper-rs` 0.11 → 0.16** (`whisper-rs-sys` 0.15), bringing VAD support and a segment iterator API.
- **Automatic thread sizing:** half the logical CPU count, capped at 16. Whisper is memory-bandwidth bound and SMT siblings make it *slower* — measured on a 16-core/32-thread Ryzen 9 7950X, 16 threads took 104 s for a 5-minute clip while 32 threads took 768–1397 s. Previously whisper.cpp's `min(4, cores)` default was used.
- **Transcription runs on a blocking thread** (`tokio::task::spawn_blocking`); it no longer stalls the async runtime for the whole decode.
- **`tinydiarize` is enabled only for `text_speakers`** (it was always on, feeding a meaningless token with multilingual models).
- `handle_transcribe_media` split into small pipeline helpers; `TranscribeOptions` replaces a growing positional argument list.
- Models are resolved and downloaded **after** the WAV conversion, so an invalid input file fails fast instead of pulling ~550 MB first.

### Fixed
- **`.gitignore` was hiding project shell scripts.** The bare `*.sh` rule would have kept `.github/scripts/preflight.sh` (and any future `tests/*.sh`) out of the repository, so the release `preflight` job could not have run. Those two paths are now negated.
- **Windows support in the cache path:** uses `std::env::home_dir()` instead of `HOME`, which is not defined on Windows.
- **Truncated model downloads** could previously load as valid; a partial file is now renamed into place only after the transfer completes.
- **`sample_video_scenes` on videos with no scene cut** returned a misleading "ffmpeg failed" error; the test fixture now uses a real cut (a single continuous `testsrc` pattern produces no frame above the scene threshold).
- `set_initial_prompt` panics on interior NUL bytes; the prompt is sanitized before it reaches the decoder.
- WAV sample reading no longer `unwrap()`s per sample; malformed files return an error.

---

## [0.7.4] - 2026-04-03

### Added
- **TikTok support** across all three tools, including `vm.tiktok.com` short links, with auto-detection from the URL or `source: "tiktok"`. Use `browser_cookies` if your region blocks the video.

---

## [0.7.3] - 2026-04-02

### Added
- **Instagram support** across all three tools.
- **`browser_cookies` parameter** (`chrome`, `firefox`, `safari`, `edge`) to authenticate with sites like Instagram or access private videos.

---

## [0.7.2]

### Added
- **Twitter/X support** across all three tools, with auto-detection from the URL or `source: "twitter"`.

---

## [0.7.1]

### Added
- **Reddit support** across all three tools, with auto-detection from the URL or `source: "reddit"`.

---

## [0.7.0]

### Added
- **Vimeo support** across all three tools, with auto-detection from the URL or `source: "vimeo"`.

---

## [0.6.0]

### Added
- **Streaming / chunked processing:** `transcribe_media` accepts `start_timestamp` and `duration_secs` so the LLM can process long media in manageable windows and avoid context window overflow.

---

## [0.5.0] - 2026-03-29

### Added
- **Native translation:** translate media directly to English with Whisper's translation engine (`task: "translate"`).
- **Plain-text output:** request clean plain text instead of SRT.

---

## [0.4.2] - 2026-03-29

### Added
- **YouTube subtitle optimization:** official/auto-generated subtitles (SRT) are downloaded first for near-instant results, falling back to Whisper only when necessary.

---

## [0.4.1]

### Added
- **Multimodal visual sampling:** the `sample_video_scenes` tool extracts keyframes based on scene changes for a complete visual summary.

---

## [0.4.0]

### Added
- **Speaker diarization:** transcriptions are segmented by speaker turns so the LLM knows *who* is speaking, not just what is being said.

---

## [0.3.1] - 2026-03-22

### Added
- **YouTube support:** download audio directly by passing a URL or a search query (requires `yt-dlp`).

---

## [0.3.0] - 2026-03-22

### Added
- **YouTube support:** `transcribe_media` accepts a YouTube URL or a search query and downloads the best audio track with `yt-dlp` before transcribing.
- Unit tests for Whisper model resolution (`WHISPER_MODEL_PATH` override, missing path, cache discovery).

### Changed
- README reorganised around a Quick Start (prebuilt binaries, `cargo install`, shell installer).

---

## [0.2.0] - 2026-03-22

### Added
- **Screenshot capture:** take screenshots from videos at specific timestamps via `capture_screenshot`.

---

## [0.1.0] - 2026-03-21

### Added
- Initial release: a Whisper-based MCP server exposing `transcribe_media` for local audio and video files.

[0.8.1]: https://github.com/raultov/media-transcriber-mcp/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/raultov/media-transcriber-mcp/compare/v0.7.4...v0.8.0
[0.7.4]: https://github.com/raultov/media-transcriber-mcp/compare/v0.7.3...v0.7.4
[0.7.3]: https://github.com/raultov/media-transcriber-mcp/compare/v0.7.2...v0.7.3
[0.7.2]: https://github.com/raultov/media-transcriber-mcp/compare/v0.7.1...v0.7.2
[0.7.1]: https://github.com/raultov/media-transcriber-mcp/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/raultov/media-transcriber-mcp/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/raultov/media-transcriber-mcp/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/raultov/media-transcriber-mcp/compare/v0.4.2...v0.5.0
[0.4.2]: https://github.com/raultov/media-transcriber-mcp/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/raultov/media-transcriber-mcp/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/raultov/media-transcriber-mcp/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/raultov/media-transcriber-mcp/compare/v0.2.0...v0.3.1
[0.2.0]: https://github.com/raultov/media-transcriber-mcp/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/raultov/media-transcriber-mcp/releases/tag/v0.1.0
