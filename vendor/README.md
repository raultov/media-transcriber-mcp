# Vendored crates

## `whisper-rs-sys` 0.15.0

A copy of the [crates.io release](https://crates.io/crates/whisper-rs-sys/0.15.0)
(upstream `sys/` at `7558e1b72f54f2f22a53589afb77e65681834c36`), wired in through
`[patch.crates-io]` in `Cargo.toml`. It is excluded from the published crate, so
`cargo install media-transcriber-mcp` uses the upstream crate; the patch only
affects builds from this repository, i.e. the release binaries.

### Why

Upstream links `ggml-vulkan` against the Vulkan loader (`libvulkan.so.1`,
`vulkan-1.dll`). A binary built with the `vulkan` feature then refuses to
start on a machine without it: the dynamic linker aborts before `main`. That
rules out shipping one Vulkan-enabled binary to every user.

The patch opens the loader at run time instead, the way games do: if it is
missing, `ggml-vulkan` reports no devices and whisper.cpp decodes on the CPU.

### What changed

The commit after `chore(vendor): vendor whisper-rs-sys 0.15.0 unmodified`
holds the whole patch; review it with
`git diff <that commit> -- vendor/whisper-rs-sys`.

`whisper.cpp/ggml/src/ggml-vulkan/ggml-vulkan.cpp`:

- `ggml_vk_instance_init()` opens the loader with Vulkan-Hpp's
  `DynamicLoader` and seeds the dispatcher with its `vkGetInstanceProcAddr`.
  `DynamicLoader` throws when the library is missing; `ggml_backend_vk_reg()`
  already catches that and leaves the backend unregistered.
- The remaining direct calls into the loader (`vkGetInstanceProcAddr`,
  `vkGetPhysicalDeviceFeatures2`, `vkCmdCopyBuffer`) go through the dispatcher.
  After the patch the binary imports no `vk*` symbol
  (`nm -D --undefined-only <bin> | grep ' vk'` is empty).
- `ggml_backend_vk_get_device_count()` catches exceptions and returns 0. It is
  a C entry point (called by `whisper_rs::vulkan::list_devices`), and a C++
  exception crossing it aborts the Rust process.
- `ggml_backend_vk_try_graph_compute()` stands in for `..._graph_compute()` and
  turns what Vulkan throws into an error, for the same reason. It throws when the
  memory of the GPU ends halfway, or its driver gives up.
- `ggml_backend_vk_buffer_type()` and `ggml_backend_vk_init()` return null when the
  device cannot be opened, as with less than 15 MiB of its memory free on an
  NVIDIA. `list_devices` opens them all, only to list them, so the process ended
  as soon as it started. `ggml_vk_get_device()` keeps a device only once it is
  whole, as upstream's `master` does now, so that it can be opened later.
- `ggml_vk_create_buffer()` takes 64 KiB and frees them each time it is denied
  memory. NVIDIA's driver (580.196.11) remembers the smallest amount that it has
  denied to a device, and denies as much or more, however much is free, until some
  of that device is freed. If that happened while the model was being loaded, there
  was nothing to free, and the process stayed on the CPU for good.

`whisper.cpp/ggml/src/ggml-backend.cpp`:

- `ggml_backend_sched_alloc_splits()` returns an error when it gets no memory for
  a graph. It went on with a buffer that was not there. Upstream's `master` does
  the same now.

`whisper.cpp/src/whisper.cpp`:

- `whisper_model_load()` returns an error when a buffer of the model cannot be
  allocated. Upstream skips that buffer, and a `GGML_ASSERT` ends the process
  when its tensors are used, so the fallback to the CPU never happened on a
  GPU with too little free memory.
- `whisper_init_state()` and `whisper_full_with_state()` return an error when they
  get no memory. The first freed a batch that it had not made yet, and the second
  the state of its caller, who freed it again. Upstream's `master` only has the
  second one fixed.
- `whisper_encode_internal()` does not encode the same audio twice in a row.
  Detecting the language encodes the first window, and the transcription then
  starts with the same one, so upstream pays for it twice. On a CPU it is most
  of the wait for a short recording. The text does not change.
- `whisper_tune_decoder()` gives the decoder fewer threads, down to 2, when they
  spend over 15 % of the time asleep at the barriers described below, and more
  again after 16 tokens without that. Each token is hundreds of tiny operations,
  and with a full CPU 2 threads may take a third of the time of 8.

`whisper.cpp/ggml/src/ggml-cpu/ggml-cpu.c` and `ggml/include/ggml-cpu.h`:

- `ggml_barrier()` sleeps when it has waited for 100 µs. Upstream spins for as
  long as it takes. The threads wait for each other after every operation,
  thousands of times in a text, and when one of them is not running, because
  another program or another of them has its processor, the ones that spin only
  keep it from running: each barrier takes the milliseconds of a turn. With 12 of
  16 processors taken by other programs, 9 s of speech with `base` and 8 threads
  took over 30 s, and takes 0.8; with all of them, 11 s and 1.5. On a free CPU it
  takes what it did. llama.cpp has the same problem. A change that yielded after
  2048 turns ([#29258](https://github.com/ggml-org/llama.cpp/pull/29258)) was
  closed, as it cost up to 10 % on a free Apple CPU, where a turn lasts next to
  nothing; yielding did not help with a full CPU either. Hence the time and the
  sleep.
- The threads of a graph end with it. Upstream's spin up to 85 ms more for
  another graph, which whisper.cpp never gives them.
- `ggml_barrier_asleep_us()` tells how long threads have slept at barriers.

`whisper.cpp/ggml/src/ggml-vulkan/CMakeLists.txt`:

- The `vulkan-shaders-gen` sub-project builds in `vsg/` and `vsg-b/` at the top
  of the CMake build tree. Its default location
  (`ggml/src/ggml-vulkan/vulkan-shaders-gen-prefix/src/vulkan-shaders-gen-build`)
  under Cargo's `OUT_DIR` pushed its try-compile files past Windows' 260-character
  `MAX_PATH`, and `cl.exe` failed with C1041, so the Windows release build broke.

`build.rs`:

- Passes `/O2 /Ob2 /DNDEBUG` (and `/EHsc` for C++) when the target is MSVC.
  Upstream passes no optimization flags there: the `cmake` crate strips them
  from `CMAKE_<LANG>_FLAGS_RELEASE` with the Visual Studio generator, and
  whisper.cpp ends up 15 times slower on the CPU, with ggml's `assert`s on.
- No longer emits `rustc-link-lib=vulkan` / `vulkan-1`. The Vulkan SDK (headers
  and `glslc`) is still needed at build time.
- Reruns when `whisper.cpp/` changes and refreshes the copy of it in `OUT_DIR`.
  Upstream copies the sources there once and never again, so later edits were
  silently ignored and stale objects could be linked.

### Known noise

Cargo does not cap lints for path dependencies, so building shows upstream
warnings that crates.io builds hide: an unused `mut` in `build.rs` and
`unnecessary transmute` in the bindgen output. They are upstream code and are
left untouched; they do not affect this crate's `-D warnings` gates.

### Updating

1. Replace `whisper-rs-sys/` with the new crates.io release (unpacked
   `.crate`), commit it unmodified.
2. Reapply the patch above, or drop the vendored copy once upstream loads the
   Vulkan loader at run time.
3. Check the binary: `readelf -d` must not list `libvulkan`, and a transcription
   must succeed in a container without it.
4. The release job checks the optimization flags of every target
   (`.github/scripts/release-cpu-flags.sh --check`).
5. Run the workflow *Busy CPU* of media-transcriber-dictate, which times a text
   while other programs use the CPU, on Linux, macOS and Windows.
6. Fill the memory of a GPU with another program, before the process starts,
   while it loads the model, before a transcription and halfway through it: it must
   go on with the CPU or fail, and the process live. Once the memory is free, it
   must use the GPU again.
