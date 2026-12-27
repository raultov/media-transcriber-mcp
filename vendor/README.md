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

`whisper.cpp/src/whisper.cpp`:

- `whisper_model_load()` returns an error when a buffer of the model cannot be
  allocated. Upstream skips that buffer, and a `GGML_ASSERT` ends the process
  when its tensors are used, so the fallback to the CPU never happened on a
  GPU with too little free memory.
- `whisper_encode_internal()` does not encode the same audio twice in a row.
  Detecting the language encodes the first window, and the transcription then
  starts with the same one, so upstream pays for it twice. On a CPU it is most
  of the wait for a short recording. The text does not change.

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
