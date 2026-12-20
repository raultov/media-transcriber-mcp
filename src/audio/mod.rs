pub mod backend;
pub mod cache;
pub mod replacements;
pub mod segment;
pub mod transcript;
pub mod utils;
pub mod vad;
pub mod wav;
pub mod whisper;

use anyhow::{Context, Result};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext};

use backend::GpuSettings;
use cache::{Lookup, ModelCache, ModelKey, Replaced};
use replacements::Replacements;
use segment::Segment;
use transcript::OutputFormat;
use vad::{SpeechAudio, Timeline};

/// Upper bound on decoder threads.
///
/// Whisper's decoder is memory-bandwidth bound: past this point extra threads
/// only add contention. Measured on a 16-core/32-thread Ryzen 9 7950X, going
/// from 16 to 32 threads made a 5-minute clip roughly **13x slower**.
pub const MAX_THREADS: i32 = 16;

/// What Whisper does with the speech.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    /// Text in the spoken language.
    Transcribe,
    /// Text in English, whatever the spoken language.
    Translate,
}

/// Receives decoding progress in percent (`0..=100`).
///
/// Called on the decoding thread, so it must return quickly and do no I/O.
pub type ProgressCallback = Arc<dyn Fn(u8) + Send + Sync + 'static>;

/// Knobs for one decode, independent of how the result is rendered.
///
/// Owned, so it can move into a blocking task as it is. Grouped into a
/// struct so new options do not push helpers past clippy's argument limit.
pub struct DecodeOptions {
    pub task: Task,
    /// ISO-639-1 code, or `"auto"` to detect per call from the first seconds.
    pub language: String,
    /// Vocabulary hint: jargon, acronyms and proper nouns expected in the audio.
    pub initial_prompt: Option<String>,
    /// Beam width. `1` selects greedy decoding.
    pub beam_size: i32,
    /// Decoder threads.
    pub threads: i32,
    /// Detect speaker turns with tinydiarize; only the English `*-tdrz`
    /// models support it.
    pub speaker_turns: bool,
    /// Start offset in seconds when the audio was cut from a longer file,
    /// added to segment timestamps so they match the original media.
    pub start_offset_secs: u64,
    /// Substitutions applied to every segment's text after decoding.
    pub replacements: Replacements,
    /// Silero VAD model; `None` disables VAD.
    pub vad_model_path: Option<PathBuf>,
    pub progress: Option<ProgressCallback>,
}

/// Shifts a Whisper timestamp (in 10 ms ticks) by `start_offset_secs`.
pub fn offset_timestamp_ticks(ticks: i64, start_offset_secs: u64) -> i64 {
    let offset_ticks = i64::try_from(start_offset_secs)
        .unwrap_or(i64::MAX / 100)
        .saturating_mul(100);
    ticks.saturating_add(offset_ticks)
}

/// Clamps a Whisper progress value to a percentage.
fn percent(pct: i32) -> u8 {
    u8::try_from(pct.clamp(0, 100)).unwrap_or(100)
}

/// Default decoder thread count.
///
/// [`std::thread::available_parallelism`] reports **logical** CPUs, and SMT
/// siblings hurt this workload, so the count is halved first (a no-op on CPUs
/// without SMT) and then clamped to [`MAX_THREADS`].
pub fn default_threads() -> i32 {
    let logical = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let physical_estimate = (logical / 2).max(1);
    (physical_estimate.min(MAX_THREADS as usize)) as i32
}

/// Normalizes a caller-supplied language tag.
///
/// `None`, `""` and `"auto"` all mean auto-detection. Anything else must be a
/// short ASCII code so a typo cannot silently become part of the audio prompt.
pub fn normalize_language(lang: Option<&str>) -> Result<String> {
    let Some(raw) = lang else {
        return Ok("auto".to_string());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return Ok("auto".to_string());
    }
    if !trimmed.chars().all(|c| c.is_ascii_alphabetic()) || !(2..=3).contains(&trimmed.len()) {
        anyhow::bail!("Invalid language code '{trimmed}': use a 2-3 letter ISO-639 code or 'auto'");
    }
    Ok(trimmed.to_ascii_lowercase())
}

/// Cleans a vocabulary hint before it reaches the decoder.
///
/// [`whisper_rs::FullParams::set_initial_prompt`] panics on interior NUL bytes,
/// so they are stripped here and the call site never has to know.
pub fn sanitize_prompt(prompt: &str) -> Option<String> {
    let cleaned: String = prompt
        .trim()
        .chars()
        .filter(|c| *c != '\0')
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Beam search above one candidate, greedy otherwise.
fn sampling_strategy(beam_size: i32) -> SamplingStrategy {
    if beam_size > 1 {
        SamplingStrategy::BeamSearch {
            beam_size,
            patience: -1.0,
        }
    } else {
        SamplingStrategy::Greedy { best_of: 1 }
    }
}

/// Transcribes the 16 kHz mono 16-bit WAV at `wav_path` and renders it as
/// `format`.
///
/// Temporary facade for the media pipeline, which converts every input to a
/// WAV file with ffmpeg first. Reading, decoding and rendering are separate
/// steps: [`wav::read_wav_samples`], [`transcribe_pcm`] and
/// [`transcript::render`].
pub fn transcribe_audio(
    wav_path: &str,
    ctx: &WhisperContext,
    opts: &DecodeOptions,
    format: OutputFormat,
) -> Result<String> {
    let samples = wav::read_wav_samples(wav_path)?;
    let segments = transcribe_pcm(ctx, samples, opts)?;
    Ok(transcript::render(format, &segments))
}

/// Transcribes 16 kHz mono PCM, normalised to `-1.0..=1.0`, with an already
/// loaded model.
///
/// Every call gets its own [`whisper_rs::WhisperState`], so calls that share
/// a cached context stay independent. Empty input, or input in which VAD
/// finds no speech, gives no segments.
///
/// `samples` is never copied whole. Passed by value, it is also freed as
/// soon as VAD has cut the speech out of it, so long media does not hold
/// both copies while decoding.
pub fn transcribe_pcm<'a>(
    ctx: &WhisperContext,
    samples: impl Into<Cow<'a, [f32]>>,
    opts: &DecodeOptions,
) -> Result<Vec<Segment>> {
    transcribe_with(samples.into(), opts, |audio, vad_applied| {
        decode(ctx, audio, opts, vad_applied)
    })
}

/// A segment as the decoder returns it, timed in the decoded audio.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DecodedSegment {
    t0: i64,
    t1: i64,
    text: String,
    /// The decoder saw a speaker turn right after this segment.
    speaker_turn_next: bool,
}

/// VAD, then `decode`, then the segment post-processing.
///
/// `decode` gets the audio to decode and whether VAD cut anything out of it;
/// it is a parameter so the pipeline is tested without a model.
fn transcribe_with(
    samples: Cow<'_, [f32]>,
    opts: &DecodeOptions,
    decode: impl FnOnce(&[f32], bool) -> Result<Vec<DecodedSegment>>,
) -> Result<Vec<Segment>> {
    let SpeechAudio {
        samples: audio,
        timeline,
    } = speech_samples(samples, opts.vad_model_path.as_deref());
    if audio.is_empty() {
        return Ok(Vec::new());
    }
    let decoded = decode(&audio, !timeline.is_identity())?;
    Ok(finish_segments(decoded, &timeline, opts))
}

/// Applies VAD when it is enabled, keeping only the speech in `samples`.
///
/// A VAD failure degrades quality but must not fail the transcription, so it
/// is reported and the whole audio is decoded instead. When VAD succeeds,
/// `samples` is dropped here, before decoding.
fn speech_samples<'a>(samples: Cow<'a, [f32]>, vad_model: Option<&Path>) -> SpeechAudio<'a> {
    let Some(vad_path) = vad_model else {
        return SpeechAudio::whole(samples);
    };
    match vad::keep_speech(vad_path, &samples) {
        Ok(speech) => speech,
        Err(e) => {
            eprintln!("WARNING: {e}; transcribing without VAD");
            SpeechAudio::whole(samples)
        }
    }
}

/// Runs Whisper on `audio` in a fresh state and reads its segments.
fn decode(
    ctx: &WhisperContext,
    audio: &[f32],
    opts: &DecodeOptions,
    vad_applied: bool,
) -> Result<Vec<DecodedSegment>> {
    let mut state = ctx
        .create_state()
        .map_err(|e| anyhow::anyhow!("Failed to create state: {e}"))?;

    let mut params = FullParams::new(sampling_strategy(opts.beam_size));
    configure_params(&mut params, opts, vad_applied);

    state
        .full(params, audio)
        .map_err(|e| anyhow::anyhow!("Failed to run model: {e}"))?;

    state
        .as_iter()
        .map(|seg| {
            let text = seg
                .to_str_lossy()
                .map_err(|e| anyhow::anyhow!("Failed to read segment text: {e}"))?;
            Ok(DecodedSegment {
                t0: seg.start_timestamp(),
                t1: seg.end_timestamp(),
                text: text.into_owned(),
                speaker_turn_next: seg.next_segment_speaker_turn(),
            })
        })
        .collect()
}

/// Returns the model at `model_path` from `cache`, loading it on a miss.
///
/// Logs whether the model was reused or loaded, and how long the load took,
/// so users can tell why the first call is slower than the next ones.
pub fn cached_context(
    cache: &Mutex<ModelCache<WhisperContext>>,
    model_path: &Path,
    gpu: GpuSettings,
) -> Result<Arc<WhisperContext>> {
    let key = ModelKey {
        path: model_path.to_path_buf(),
        gpu,
    };
    let mut guard = cache::lock(cache);
    // Taken after the lock so a queued call does not count its wait as load
    // time, nor start the model's idle clock early.
    let started = Instant::now();
    let (ctx, lookup) = guard.get_or_load(&key, started, || load_context(model_path, gpu))?;
    drop(guard);
    match lookup {
        Lookup::Hit => eprintln!(
            "Whisper model: reusing {} (already loaded)",
            key.file_name()
        ),
        Lookup::Miss { replaced } => {
            log_replaced(replaced);
            eprintln!(
                "Whisper model: loaded {} in {:.1} s",
                key.file_name(),
                started.elapsed().as_secs_f64()
            );
        }
    }
    Ok(ctx)
}

fn log_replaced(replaced: Option<Replaced>) {
    match replaced {
        Some(old) if old.still_in_use => eprintln!(
            "WARNING: Whisper model {} is still in use; it is freed when that transcription ends",
            old.key.file_name()
        ),
        Some(old) => eprintln!("Whisper model: unloaded {}", old.key.file_name()),
        None => {}
    }
}

/// Loads the model on the requested backend, retrying on the CPU on failure.
///
/// A GPU build must keep working on machines without a usable GPU (no
/// device, missing driver, too little VRAM), so a GPU load error degrades to
/// CPU decoding with a warning instead of failing the tool call. whisper.cpp
/// already falls back on its own when it finds no GPU device at all.
fn load_context(model_path: &Path, gpu: GpuSettings) -> Result<WhisperContext> {
    let model_str = model_path
        .to_str()
        .with_context(|| format!("Model path is not valid UTF-8: {model_path:?}"))?;
    let load = |settings: GpuSettings| {
        WhisperContext::new_with_params(model_str, settings.context_params())
            .map_err(|e| anyhow::anyhow!("Failed to load model at {model_path:?}: {e}"))
    };

    match load(gpu) {
        Err(e) if gpu.uses_gpu() => {
            eprintln!(
                "WARNING: {} initialisation failed ({e}); falling back to CPU",
                gpu.backend.name()
            );
            load(GpuSettings::cpu())
        }
        result => result,
    }
}

/// Whether each 30 s window is decoded with the text before it as prompt.
///
/// Without VAD, that rolling context makes long runs degrade to one or two
/// words per segment until the end of the file: the fragmented output,
/// timestamp tokens included, conditions the next window. On a 42-minute
/// talk, 78% of the segments had two words or fewer with it and 4% without.
/// whisper.cpp only feeds `initial_prompt` through the same context, so it is
/// kept when there is a prompt; [`segment::merge_fragments`] then joins any
/// fragments back into sentences.
fn conditions_on_previous_text(vad_applied: bool, has_prompt: bool) -> bool {
    vad_applied || has_prompt
}

/// Applies the decoding options to a fresh parameter set.
///
/// VAD is not set here: whisper.cpp ignores it on a `WhisperState` (see
/// [`vad`]); `vad_applied` only tells whether the speech was already cut out.
/// The lifetimes are tied together because `FullParams` borrows the language
/// and prompt strings for its whole life.
fn configure_params<'a>(
    params: &mut FullParams<'a, 'a>,
    opts: &'a DecodeOptions,
    vad_applied: bool,
) {
    params.set_language(Some(&opts.language));
    params.set_n_threads(opts.threads);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_special(false);
    params.set_print_timestamps(false);
    params.set_suppress_nst(true);
    // tinydiarize only ships with the English `*-tdrz` models, so it stays
    // off unless the caller asks for speaker turns, to avoid feeding a
    // meaningless token in.
    params.set_tdrz_enable(opts.speaker_turns);
    params.set_translate(opts.task == Task::Translate);
    // `no_context` would not help: it only drops the context left over from
    // a previous call on the same state.
    if !conditions_on_previous_text(vad_applied, opts.initial_prompt.is_some()) {
        params.set_n_max_text_ctx(0);
    }

    if let Some(prompt) = &opts.initial_prompt {
        params.set_initial_prompt(prompt);
    }
    if let Some(progress) = opts.progress.clone() {
        params.set_progress_callback_safe(move |pct| progress(percent(pct)));
    }
}

/// Turns decoded segments into transcript segments of the original media.
///
/// The order matters. Timestamps go through `timeline` first, so they point
/// at the original audio even when VAD removed the silence, and then get the
/// start offset, once. Speaker numbers follow the decoder's turns. Fragments
/// are merged back into sentences, and only then are the replacements
/// applied, so they match across fragments but never touch a timestamp.
fn finish_segments(
    decoded: Vec<DecodedSegment>,
    timeline: &Timeline,
    opts: &DecodeOptions,
) -> Vec<Segment> {
    let mut segments = Vec::with_capacity(decoded.len());
    let mut speaker = 1;
    for seg in decoded {
        let (t0, t1) = timeline.segment_to_original(seg.t0, seg.t1);
        segments.push(Segment {
            t0: offset_timestamp_ticks(t0, opts.start_offset_secs),
            t1: offset_timestamp_ticks(t1, opts.start_offset_secs),
            text: seg.text,
            speaker,
        });
        if seg.speaker_turn_next {
            speaker += 1;
        }
    }

    let mut segments = segment::merge_fragments(segments);
    for seg in &mut segments {
        seg.text = opts.replacements.apply(&seg.text);
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use transcript::format_timestamp;

    #[test]
    fn test_cached_context_missing_model_fails_and_caches_nothing() {
        let cache = Mutex::new(ModelCache::new(None));
        let result = cached_context(
            &cache,
            &PathBuf::from("non_existent_model.bin"),
            GpuSettings::cpu(),
        );
        assert!(result.is_err());
        assert!(cache::lock(&cache).loaded().is_none());
    }

    #[test]
    fn test_offset_timestamp_ticks_shifts_srt_time() {
        assert_eq!(offset_timestamp_ticks(150, 0), 150);
        // 900 s (15 min) = 90_000 ticks of 10 ms.
        let shifted_t0 = offset_timestamp_ticks(0, 900);
        let shifted_t1 = offset_timestamp_ticks(250, 900);
        assert_eq!(format_timestamp(shifted_t0), "00:15:00,000");
        assert_eq!(format_timestamp(shifted_t1), "00:15:02,500");
    }

    #[test]
    fn test_percent_clamps_whisper_progress() {
        assert_eq!(percent(42), 42);
        assert_eq!(percent(150), 100);
        assert_eq!(percent(-10), 0);
    }

    #[test]
    fn test_sampling_strategy_beam_vs_greedy() {
        assert!(matches!(
            sampling_strategy(1),
            SamplingStrategy::Greedy { best_of: 1 }
        ));
        assert!(matches!(
            sampling_strategy(5),
            SamplingStrategy::BeamSearch { beam_size: 5, .. }
        ));
        // Zero and negatives fall back to greedy rather than underflowing.
        assert!(matches!(
            sampling_strategy(0),
            SamplingStrategy::Greedy { .. }
        ));
    }

    #[test]
    fn test_conditions_on_previous_text_only_with_vad_or_prompt() {
        assert!(!conditions_on_previous_text(false, false));
        assert!(conditions_on_previous_text(false, true));
        assert!(conditions_on_previous_text(true, false));
        assert!(conditions_on_previous_text(true, true));
    }

    #[test]
    fn test_normalize_language_defaults_to_auto() {
        assert_eq!(normalize_language(None).unwrap(), "auto");
        assert_eq!(normalize_language(Some("")).unwrap(), "auto");
        assert_eq!(normalize_language(Some("   ")).unwrap(), "auto");
        assert_eq!(normalize_language(Some("auto")).unwrap(), "auto");
        assert_eq!(normalize_language(Some("AUTO")).unwrap(), "auto");
    }

    #[test]
    fn test_normalize_language_lowercases_valid_codes() {
        assert_eq!(normalize_language(Some("ES")).unwrap(), "es");
        assert_eq!(normalize_language(Some(" eng ")).unwrap(), "eng");
    }

    #[test]
    fn test_normalize_language_rejects_invalid() {
        assert!(normalize_language(Some("spanish")).is_err());
        assert!(normalize_language(Some("e")).is_err());
        assert!(normalize_language(Some("es1")).is_err());
        assert!(normalize_language(Some("españa")).is_err());
    }

    #[test]
    fn test_sanitize_prompt_strips_nul_and_trims() {
        assert_eq!(
            sanitize_prompt("  WebMCP, knot.kz\0  ").as_deref(),
            Some("WebMCP, knot.kz")
        );
    }

    #[test]
    fn test_sanitize_prompt_none_for_empty() {
        assert_eq!(sanitize_prompt(""), None);
        assert_eq!(sanitize_prompt("   "), None);
        assert_eq!(sanitize_prompt("\0\0"), None);
    }

    #[test]
    fn test_default_threads_within_bounds() {
        let t = default_threads();
        assert!((1..=MAX_THREADS).contains(&t), "threads out of range: {t}");
    }

    fn options(vad_model_path: Option<PathBuf>) -> DecodeOptions {
        DecodeOptions {
            task: Task::Transcribe,
            language: "auto".to_string(),
            initial_prompt: None,
            beam_size: 5,
            threads: 1,
            speaker_turns: false,
            start_offset_secs: 0,
            replacements: Replacements::default(),
            vad_model_path,
            progress: None,
        }
    }

    fn decoded(t0: i64, t1: i64, text: &str, speaker_turn_next: bool) -> DecodedSegment {
        DecodedSegment {
            t0,
            t1,
            text: text.to_string(),
            speaker_turn_next,
        }
    }

    fn seg(t0: i64, t1: i64, text: &str, speaker: usize) -> Segment {
        Segment {
            t0,
            t1,
            text: text.to_string(),
            speaker,
        }
    }

    /// The audio and the `vad_applied` flag each decoder call received.
    type Calls = RefCell<Vec<(Vec<f32>, bool)>>;

    /// Decoder stand-in that records its input and returns `out`.
    fn recorder(
        calls: &Calls,
        out: Vec<DecodedSegment>,
    ) -> impl FnOnce(&[f32], bool) -> Result<Vec<DecodedSegment>> + '_ {
        move |audio, vad_applied| {
            calls.borrow_mut().push((audio.to_vec(), vad_applied));
            Ok(out)
        }
    }

    #[test]
    fn test_speech_samples_without_vad_borrows_the_audio() {
        let samples = vec![0.25_f32; 1_600];
        let speech = speech_samples(Cow::Borrowed(&samples), None);
        assert!(matches!(speech.samples, Cow::Borrowed(s) if s.as_ptr() == samples.as_ptr()));
        assert!(speech.timeline.is_identity());
    }

    #[test]
    fn test_wav_and_pcm_inputs_reach_the_decoder_identically() {
        let raw = [i16::MIN, -12_345, -1, 0, 1, 12_345, i16::MAX];
        let pcm: Vec<f32> = raw.iter().map(|&v| f32::from(v) / 32768.0).collect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.wav");
        wav::tests::write_wav(&path, &raw);
        let from_wav = wav::read_wav_samples(path.to_str().unwrap()).unwrap();

        let opts = options(None);
        let calls = Calls::default();
        let out = vec![decoded(0, 100, " Hola", false)];
        let via_wav =
            transcribe_with(Cow::Owned(from_wav), &opts, recorder(&calls, out.clone())).unwrap();
        let via_pcm = transcribe_with(Cow::Borrowed(&pcm), &opts, recorder(&calls, out)).unwrap();

        assert_eq!(via_wav, via_pcm);
        assert_eq!(calls.into_inner(), [(pcm.clone(), false), (pcm, false)]);
    }

    #[test]
    fn test_empty_audio_never_reaches_the_decoder() {
        let segments = transcribe_with(Cow::Borrowed(&[]), &options(None), |_, _| {
            panic!("decoder called")
        })
        .unwrap();
        assert!(segments.is_empty());
    }

    #[test]
    fn test_vad_failure_decodes_the_whole_audio_uncopied_as_not_cut() {
        // A VAD model path alone does not mean the audio was cut: a failed
        // VAD falls back to the whole audio, which the decoder must treat as
        // uncut, so it does not carry the previous text as context.
        let samples = vec![0.25_f32; 16_000];
        let buffer = samples.as_ptr();
        let opts = options(Some(PathBuf::from("non_existent_vad.bin")));
        let mut seen = None;
        transcribe_with(Cow::Owned(samples), &opts, |audio, vad_applied| {
            seen = Some((audio.as_ptr(), audio.len(), vad_applied));
            Ok(Vec::new())
        })
        .unwrap();
        assert_eq!(seen, Some((buffer, 16_000, false)));
    }

    /// Speech at 10-12 s and 60-65 s of a 70 s clip. In the decoded audio it
    /// sits at 0-2 s and 2.1-7.1 s (after the 0.1 s gap).
    fn two_span_timeline() -> Timeline {
        let s = 16_000;
        let spans = [
            vad::Span {
                start: 10 * s,
                end: 12 * s,
            },
            vad::Span {
                start: 60 * s,
                end: 65 * s,
            },
        ];
        vad::splice(&vec![0.0; 70 * s], &spans).timeline
    }

    #[test]
    fn test_finish_segments_maps_offsets_turns_merges_then_replaces() {
        let mut opts = options(None);
        opts.start_offset_secs = 900;
        opts.replacements = Replacements::new([("Raúl Togar", "Raúl Tovar")]).unwrap();
        let decoded = vec![
            decoded(0, 50, " Soy Raúl", false),
            decoded(50, 120, " Togar.", true),
            decoded(120, 120, " Sí.", false),
            decoded(210, 300, " Sí.", false),
            decoded(300, 400, " el componente", false),
            decoded(400, 450, " de React", false),
        ];

        let segments = finish_segments(decoded, &two_span_timeline(), &opts);

        // Original time plus the offset, once; the rule matches only after
        // the two fragments of the name are merged; the turn starts speaker
        // 2; the zero-length segment and the repeated "Sí." are kept.
        assert_eq!(
            segments,
            [
                seg(91_000, 91_120, " Soy Raúl Tovar.", 1),
                seg(91_120, 91_120, " Sí.", 2),
                seg(96_000, 96_090, " Sí.", 2),
                seg(96_090, 96_240, " el componente de React", 2),
            ]
        );
    }

    #[test]
    fn test_every_format_renders_the_finished_segments() {
        let segments = [
            seg(91_000, 91_120, " Soy Raúl Tovar.", 1),
            seg(91_120, 91_120, " Sí.", 2),
            seg(96_000, 96_090, " Sí.", 2),
            seg(96_090, 96_240, " el componente de React", 2),
        ];
        let render = |format| transcript::render(format, &segments);
        assert_eq!(
            render(OutputFormat::Text),
            "Soy Raúl Tovar.  Sí.  Sí.  el componente de React"
        );
        assert_eq!(
            render(OutputFormat::TextSpeakers),
            "[Speaker 1] Soy Raúl Tovar. [Speaker 2] Sí. [Speaker 2] Sí. \
             [Speaker 2] el componente de React"
        );
        assert_eq!(
            render(OutputFormat::Srt),
            "1\n00:15:10,000 --> 00:15:11,200\nSoy Raúl Tovar.\n\n\
             2\n00:15:11,200 --> 00:15:11,200\nSí.\n\n\
             3\n00:16:00,000 --> 00:16:00,900\nSí.\n\n\
             4\n00:16:00,900 --> 00:16:02,400\nel componente de React"
        );
        assert_eq!(
            render(OutputFormat::TimestampedText),
            "[15:10] Soy Raúl Tovar.\n[15:11] Sí.\n[16:00] Sí.\n[16:00] el componente de React"
        );
    }
}
