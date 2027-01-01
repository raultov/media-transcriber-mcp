use rust_mcp_sdk::{macros, schema::*};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tempfile::NamedTempFile;
use tokio::sync::watch;

use media_transcriber_core::{
    DEFAULT_IDLE_TIMEOUT, DecodeOptions, Engine, EngineConfig, Language, ModelSpec,
    ProgressCallback, Replacements, Task, default_threads, sanitize_prompt,
};

pub mod evictor;
mod output;
mod replacement_map;

use crate::audio::transcribe_wav;
use crate::audio::transcript::{self, OutputFormat};
use crate::audio::utils::convert_to_wav;
use crate::audio::whisper::{
    DEFAULT_MODEL, WhisperModel, default_cache_dir, get_or_download_model,
    get_or_download_vad_model,
};
use crate::sources::instagram::{download_instagram_audio, is_instagram_url};
use crate::sources::reddit::{download_reddit_audio, is_reddit_url};
use crate::sources::tiktok::{download_tiktok_audio, is_tiktok_url};
use crate::sources::twitter::{download_twitter_audio, is_twitter_url};
use crate::sources::vimeo::{download_vimeo_audio, is_vimeo_url};
use crate::sources::youtube::{download_youtube_audio, is_youtube_query};
use crate::sources::ytdlp::{DownloadedAudio, parse_timestamp_to_secs};
use replacement_map::ReplacementMap;

#[macros::mcp_tool(
    name = "transcribe_media",
    description = "Transcribes media to text. PROTOCOL: 1. Start with 'output_format: text' (semantic only, most token-efficient). 2. If this is a TECHNICAL talk/tutorial with slides/code, INFORM the user and switch to 'timestamped_text' (one '[mm:ss] text' line per segment, about 30% smaller than 'srt') to map the text to screenshots; use 'srt' only when exact start/end times are needed. 3. 'text_speakers' only tells speakers apart when the server runs an English '*-tdrz' model through WHISPER_MODEL_PATH; with the bundled models every line is 'Speaker 1', so do not rely on it to identify WHO says what. 4. Use 'translate' task for non-English audio. QUALITY: pass 'language' when known (skips fragile per-call auto-detection) and 'initial_prompt' with the jargon/acronyms expected in the audio - Whisper has no way to guess 'WebMCP' or 'knot.kz' otherwise. If a proper noun still comes out wrong, call again with 'replacements' (e.g. {'Not.cafeta': 'knot.kz'}): literal, case-sensitive fixes applied to the transcript text. LONG MEDIA: pass 'output_path' (an absolute file path) for media longer than ~20 min; the full transcript is saved there and only a summary with the first lines is returned, so read the file in pieces instead of chunking. SOURCES: pass a local path, a YouTube URL/search query, a Vimeo URL, a Reddit URL, a Twitter/X URL, an Instagram URL, or a TikTok URL (use 'source: tiktok' etc. or let the server auto-detect from the URL). CHUNKING: chunking does NOT reduce total processing time, it only bounds output size. If 'output_path' is not an option, for long media (>20 min) use 'start_timestamp' (e.g. '00:20:00' or '1200') and 'duration_secs' (e.g. 1200 for 20 min); overlap consecutive windows by ~5 s and drop the duplicated sentences, otherwise words at the boundaries are lost. AUTHENTICATION: For sites like Instagram or private videos, pass 'browser_cookies' (e.g. 'chrome', 'firefox')."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct TranscribeTool {
    /// Local path to the video/audio file, a YouTube URL/search query, a Vimeo URL, a Reddit URL, a Twitter/X URL, an Instagram URL, or a TikTok URL
    pub file_path: String,
    /// Task to perform: 'transcribe' (default) or 'translate' (directly to English)
    pub task: Option<String>,
    /// Format of the output: 'text' (pure semantics, default), 'timestamped_text' (one line per segment, prefixed with its mm:ss start time), 'srt' (subtitles with start and end times), or 'text_speakers' (speaker turns; needs an English '*-tdrz' model loaded through WHISPER_MODEL_PATH)
    pub output_format: Option<String>,
    /// Chunking: start offset for partial transcription (e.g. "00:20:00" or "1200"). Omit to start from the beginning.
    pub start_timestamp: Option<String>,
    /// Chunking: how many seconds to transcribe from start_timestamp. Omit to transcribe to the end.
    pub duration_secs: Option<u64>,
    /// Optional source hint: 'youtube', 'vimeo', 'reddit', 'twitter', 'instagram', or 'tiktok'. Auto-detected from the URL when omitted.
    pub source: Option<String>,
    /// Optional: Extract cookies from a browser for authentication (e.g., 'chrome', 'firefox', 'safari', 'edge'). Required for Instagram, may be needed for TikTok.
    pub browser_cookies: Option<String>,
    /// Optional Whisper model: 'large-v3-turbo-q5_0' (default, best accuracy), 'medium', 'small' or 'base' (fastest, least accurate). Ignored when the server was started with WHISPER_MODEL_PATH.
    pub model: Option<String>,
    /// Optional spoken language ISO code (e.g. 'es', 'en'). Strongly recommended when known; defaults to 'auto', which is detected per call from the first seconds of audio.
    pub language: Option<String>,
    /// Optional vocabulary hint: jargon, acronyms and proper nouns expected in the audio (e.g. 'WebMCP, knot.kz, chrome-debug'). Greatly improves technical terms.
    pub initial_prompt: Option<String>,
    /// Optional: run Voice Activity Detection to skip silence and reduce hallucinations. Defaults to true.
    pub vad: Option<bool>,
    /// Optional fixes for words Whisper keeps getting wrong, as an object {"wrong": "right"} (e.g. {"Not.cafeta": "knot.kz", "Raúl Togar": "Raúl Tovar"}). Literal and case-sensitive; the longest match wins. Applied to the text only, never to timestamps. A phrase split across two segments is not matched.
    pub replacements: Option<ReplacementMap>,
    /// Optional absolute file path. The full transcript, in the requested format, is written there (parent directories are created, an existing file is replaced) and the result only has the path, its size and the first lines. Recommended for media longer than ~20 min.
    pub output_path: Option<String>,
}

/// A parsed and validated `transcribe_media` request.
///
/// Flattening the tool arguments once keeps the pipeline helpers small: each
/// step takes this struct instead of re-unwrapping the same six options.
#[derive(Debug)]
struct TranscribeRequest {
    file_path: String,
    task: String,
    output_format: OutputFormat,
    start_ts: Option<String>,
    duration: Option<u64>,
    cookies: Option<String>,
    source: MediaSource,
    model: WhisperModel,
    language: Language,
    initial_prompt: Option<String>,
    vad: bool,
    replacements: Replacements,
    output_path: Option<PathBuf>,
}

/// Resolved media source after auto-detection.
#[derive(Debug)]
enum MediaSource {
    YouTube,
    Vimeo,
    Reddit,
    Twitter,
    Instagram,
    TikTok,
    Local,
}

impl MediaSource {
    fn detect(file_path: &str, source_hint: Option<&str>) -> Self {
        match source_hint {
            Some(s) if s.eq_ignore_ascii_case("tiktok") => MediaSource::TikTok,
            Some(s) if s.eq_ignore_ascii_case("instagram") => MediaSource::Instagram,
            Some(s) if s.eq_ignore_ascii_case("twitter") => MediaSource::Twitter,
            Some(s) if s.eq_ignore_ascii_case("reddit") => MediaSource::Reddit,
            Some(s) if s.eq_ignore_ascii_case("vimeo") => MediaSource::Vimeo,
            Some(s) if s.eq_ignore_ascii_case("youtube") => MediaSource::YouTube,
            _ => Self::detect_from_url(file_path),
        }
    }

    /// URL-based detection, used when no explicit hint was given.
    fn detect_from_url(file_path: &str) -> Self {
        if is_tiktok_url(file_path) {
            MediaSource::TikTok
        } else if is_instagram_url(file_path) {
            MediaSource::Instagram
        } else if is_twitter_url(file_path) {
            MediaSource::Twitter
        } else if is_reddit_url(file_path) {
            MediaSource::Reddit
        } else if is_vimeo_url(file_path) {
            MediaSource::Vimeo
        } else if is_youtube_query(file_path) {
            MediaSource::YouTube
        } else {
            MediaSource::Local
        }
    }
}

/// Validates the raw tool arguments into a [`TranscribeRequest`].
fn parse_request(
    model_path: Option<&Path>,
    params: CallToolRequestParams,
) -> std::result::Result<TranscribeRequest, CallToolError> {
    let args_value: serde_json::Value = params.arguments.unwrap_or_default().into();
    let args: TranscribeTool = serde_json::from_value(args_value)
        .map_err(|e| CallToolError::from_message(format!("Invalid arguments: {}", e)))?;

    let model_name = args.model.as_deref().unwrap_or_default();
    let model = if model_name.is_empty() {
        DEFAULT_MODEL
    } else {
        WhisperModel::parse(model_name).map_err(|e| CallToolError::from_message(e.to_string()))?
    };
    if model_path.is_some() && args.model.is_some() {
        eprintln!("Ignoring 'model' argument: WHISPER_MODEL_PATH takes precedence");
    }

    let language = Language::parse(args.language.as_deref())
        .map_err(|e| CallToolError::from_message(e.to_string()))?;
    let output_format = OutputFormat::parse(args.output_format.as_deref())
        .map_err(|e| CallToolError::from_message(e.to_string()))?;
    let initial_prompt = args.initial_prompt.as_deref().and_then(sanitize_prompt);
    let source = MediaSource::detect(&args.file_path, args.source.as_deref());
    let replacements = args
        .replacements
        .unwrap_or_default()
        .compile()
        .map_err(|e| CallToolError::from_message(e.to_string()))?;
    let output_path = args
        .output_path
        .as_deref()
        .map(output::parse_output_path)
        .transpose()
        .map_err(|e| CallToolError::from_message(e.to_string()))?;

    Ok(TranscribeRequest {
        file_path: args.file_path,
        task: args.task.unwrap_or_else(|| "transcribe".to_string()),
        output_format,
        start_ts: args.start_timestamp,
        duration: args.duration_secs,
        cookies: args.browser_cookies,
        source,
        model,
        language,
        initial_prompt,
        // VAD is on by default; only an explicit `false` disables it.
        vad: args.vad.unwrap_or(true),
        replacements,
        output_path,
    })
}

/// The media to transcribe.
#[derive(Debug)]
enum MediaFile {
    /// The caller's own file, used in place.
    Local(PathBuf),
    /// Audio downloaded for this call, deleted when dropped.
    Downloaded(DownloadedAudio),
}

impl MediaFile {
    fn path(&self) -> &Path {
        match self {
            Self::Local(path) => path,
            Self::Downloaded(audio) => audio.path(),
        }
    }
}

/// Obtains the media to transcribe: a local path as-is, or a remote download.
fn resolve_media(req: &TranscribeRequest) -> std::result::Result<MediaFile, CallToolError> {
    let file_path = req.file_path.as_str();
    let cookies = req.cookies.as_deref();

    let downloaded = match req.source {
        MediaSource::YouTube => download_youtube_audio(file_path, cookies),
        MediaSource::Vimeo => download_vimeo_audio(file_path, cookies),
        MediaSource::Reddit => download_reddit_audio(file_path, cookies),
        MediaSource::Twitter => download_twitter_audio(file_path, cookies),
        MediaSource::Instagram => download_instagram_audio(file_path, cookies),
        MediaSource::TikTok => download_tiktok_audio(file_path, cookies),
        MediaSource::Local => return Ok(MediaFile::Local(file_path.into())),
    };

    downloaded
        .map(MediaFile::Downloaded)
        .map_err(|e| CallToolError::from_message(e.to_string()))
}

/// Cuts the requested window out of `media`, as the WAV the decoder reads.
fn window_to_wav(req: &TranscribeRequest, media: &Path) -> anyhow::Result<NamedTempFile> {
    let start = req.start_ts.as_deref().map(|ts| match req.source {
        MediaSource::Local => ts.to_string(),
        // Online videos also take starts that ffmpeg rejects, such as "90:00".
        _ => parse_timestamp_to_secs(ts).to_string(),
    });
    convert_to_wav(&media.to_string_lossy(), start.as_deref(), req.duration)
}

/// Default interval between MCP progress heartbeats.
///
/// MCP clients such as `opencode` and `@modelcontextprotocol/sdk` enforce a
/// 30–60 s per-call inactivity timeout with `resetTimeoutOnProgress: true`.
/// Sending a progress notification every 5 s keeps long Whisper transcriptions
/// and model downloads alive until completion.
pub const PROGRESS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

/// Serializes Whisper model downloads and CPU-bound decoding across
/// concurrent tool calls so parallel requests do not thrash SMT threads or
/// race on `.part` downloads.
static WHISPER_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn whisper_lock() -> &'static tokio::sync::Mutex<()> {
    WHISPER_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Receiver for MCP `notifications/progress` updates.
///
/// Abstracted behind a trait so unit tests can record emitted notifications
/// without spinning up a full [`rust_mcp_sdk::McpServer`] transport.
#[async_trait::async_trait]
pub trait ProgressSink: Send + Sync + 'static {
    /// Forward a progress notification to the client.
    async fn notify(&self, params: ProgressNotificationParams);
}

#[async_trait::async_trait]
impl ProgressSink for Arc<dyn rust_mcp_sdk::McpServer> {
    async fn notify(&self, params: ProgressNotificationParams) {
        let _ = self.notify_progress(params).await;
    }
}

/// Background task that emits `notifications/progress` while a tool call runs.
///
/// Aborts the background task automatically when dropped.
pub struct ProgressGuard {
    tx: watch::Sender<i32>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl ProgressGuard {
    /// Starts a heartbeat task when both `token` and `sink` are present.
    pub fn start(
        token: Option<ProgressToken>,
        sink: Option<Arc<dyn ProgressSink>>,
        interval_duration: Duration,
    ) -> Self {
        let (tx, rx) = watch::channel(0_i32);
        let handle = match (token, sink) {
            (Some(token), Some(sink)) => Some(tokio::spawn(run_progress_loop(
                token,
                sink,
                rx,
                interval_duration,
            ))),
            _ => None,
        };
        Self { tx, handle }
    }

    /// Decoder progress callback feeding this guard's notifications.
    pub fn callback(&self) -> ProgressCallback {
        let tx = self.tx.clone();
        Arc::new(move |pct| report_progress(&tx, i32::from(pct)))
    }
}

impl Drop for ProgressGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

/// Forwards a progress percentage into `tx` when it changes, so the
/// heartbeat loop only wakes up for new values.
fn report_progress(tx: &watch::Sender<i32>, pct: i32) {
    let clamped = pct.clamp(0, 100);
    tx.send_if_modified(|current| {
        let changed = *current != clamped;
        *current = clamped;
        changed
    });
}

async fn run_progress_loop(
    token: ProgressToken,
    sink: Arc<dyn ProgressSink>,
    mut rx: watch::Receiver<i32>,
    interval_duration: Duration,
) {
    let mut interval = tokio::time::interval(interval_duration);
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            changed = rx.changed() => {
                if changed.is_err() {
                    break;
                }
                interval.reset();
            }
        }
        let pct = (*rx.borrow_and_update()).clamp(0, 100);
        let params = ProgressNotificationParams {
            progress_token: token.clone(),
            progress: f64::from(pct),
            total: Some(100.0),
            message: Some(format!("Transcribing media ({pct}%)")),
            meta: None,
        };
        sink.notify(params).await;
    }
}

/// Converts to WAV and runs Whisper on a blocking thread.
///
/// The Whisper decode runs for minutes and would otherwise stall the async
/// runtime, so it is moved to [`tokio::task::spawn_blocking`].
async fn transcribe_with_whisper(
    engine: &WhisperEngine,
    req: &TranscribeRequest,
    media: MediaFile,
    progress: Option<ProgressCallback>,
) -> std::result::Result<String, CallToolError> {
    let wav_file = window_to_wav(req, media.path())
        .map_err(|e| CallToolError::from_message(format!("Error converting to WAV: {e}")))?;
    // Decoding only needs the WAV: free the disk space of a download now.
    drop(media);

    // Serialize model downloads and Whisper decoding so concurrent calls
    // neither race on `.part` files nor spawn 32+ threads at once.
    let _whisper_guard = whisper_lock().lock().await;

    let resolved_model = get_or_download_model(
        engine.model_path.as_deref(),
        req.model,
        &default_cache_dir(),
    )
    .map_err(|e| CallToolError::from_message(e.to_string()))?;

    let model = ModelSpec {
        whisper: resolved_model,
        vad: resolve_vad_model(req),
    };
    let opts = decode_options(req, model.vad.is_some());
    let output_format = req.output_format;
    let engine = Arc::clone(&engine.engine);

    // The engine is locked on the blocking thread, never across an await.
    let handle = tokio::task::spawn_blocking(move || {
        let wav_path = wav_file
            .path()
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("Temporary WAV path is not valid UTF-8"))?;
        let mut engine = evictor::lock(&engine);
        let transcript = transcribe_wav(&mut engine, &model, wav_path, &opts, progress)?;
        Ok::<_, anyhow::Error>(transcript::render(output_format, &transcript.segments))
    });

    match handle.await {
        Ok(Ok(text)) => Ok(text),
        Ok(Err(e)) => Err(CallToolError::from_message(format!(
            "Transcription error: {e}"
        ))),
        Err(e) => Err(CallToolError::from_message(format!(
            "Transcription task failed: {e}"
        ))),
    }
}

/// Beam width of every decode. Changing it changes the transcripts.
const BEAM_SIZE: u8 = 5;

/// The decoder settings for `req`. `vad` is whether the silence is cut out
/// before decoding.
///
/// The output format matters here, not only when rendering: `text_speakers`
/// switches speaker-turn detection on in the decoder itself.
fn decode_options(req: &TranscribeRequest, vad: bool) -> DecodeOptions {
    let speaker_turns = req.output_format.needs_speaker_turns();
    DecodeOptions {
        task: if req.task == "translate" {
            Task::Translate
        } else {
            Task::Transcribe
        },
        language: req.language.clone(),
        initial_prompt: req.initial_prompt.clone(),
        beam_size: BEAM_SIZE,
        // Not capped on the GPU: it made no measurable difference there, and
        // whisper.cpp may silently decode on the CPU (no device found), where
        // a cap made a 30 s clip ~3x slower.
        threads: default_threads(),
        speaker_turns,
        start_offset_secs: req.start_ts.as_deref().map_or(0, parse_timestamp_to_secs),
        replacements: req.replacements.clone(),
        // As good as the whole window in 390 sentences of FLEURS, in some 40 %
        // less time. Without VAD, `base` got 1.4 % more of the words wrong in
        // 120. With speaker turns it was not tried.
        fit_window: vad && !speaker_turns,
    }
}

/// Resolves the VAD model for this call.
///
/// A missing VAD model degrades quality but must not fail the transcription,
/// so a download problem is reported and VAD is simply turned off.
fn resolve_vad_model(req: &TranscribeRequest) -> Option<PathBuf> {
    if !req.vad {
        return None;
    }
    match get_or_download_vad_model(&default_cache_dir()) {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("VAD model unavailable, continuing without it: {e}");
            None
        }
    }
}

/// Server-wide Whisper settings, fixed at startup from the CLI.
#[derive(Debug, Clone)]
pub struct WhisperEngine {
    /// `WHISPER_MODEL_PATH` override; wins over the per-call `model`.
    pub model_path: Option<PathBuf>,
    /// Keeps the model loaded across calls. Locked only on the blocking
    /// thread that decodes, and by the idle evictor (see [`evictor`]).
    pub engine: Arc<Mutex<Engine>>,
}

impl WhisperEngine {
    pub fn new(model_path: Option<PathBuf>, config: EngineConfig) -> Self {
        Self {
            model_path,
            engine: Arc::new(Mutex::new(Engine::new(config))),
        }
    }
}

impl Default for WhisperEngine {
    /// No model override, the CPU and the default idle timeout.
    fn default() -> Self {
        Self::new(
            None,
            EngineConfig {
                no_gpu: true,
                gpu_device: 0,
                idle_timeout: Some(DEFAULT_IDLE_TIMEOUT),
            },
        )
    }
}

pub async fn handle_transcribe_media(
    engine: &WhisperEngine,
    params: CallToolRequestParams,
    sink: Option<Arc<dyn ProgressSink>>,
) -> std::result::Result<CallToolResult, CallToolError> {
    let progress_token = params.meta.as_ref().and_then(|m| m.progress_token.clone());
    let req = parse_request(engine.model_path.as_deref(), params)?;
    let guard = ProgressGuard::start(progress_token, sink, PROGRESS_HEARTBEAT_INTERVAL);

    let media = resolve_media(&req)?;
    let text = transcribe_with_whisper(engine, &req, media, Some(guard.callback())).await?;
    deliver(&req, &text)
}

/// Returns the transcript, or writes it to `output_path` and returns a
/// summary. A write failure is an error: falling back to the full text would
/// hand the client the very output it asked to keep out of the result.
fn deliver(
    req: &TranscribeRequest,
    text: &str,
) -> std::result::Result<CallToolResult, CallToolError> {
    let Some(path) = req.output_path.as_deref() else {
        return Ok(CallToolResult::text_content(vec![text.to_string().into()]));
    };
    output::write_transcript(path, text).map_err(|e| CallToolError::from_message(e.to_string()))?;
    let summary = output::summary(path, req.output_format, text);
    Ok(CallToolResult::text_content(vec![summary.into()]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::wav::{read_wav_samples, tests::write_wav};
    use serde_json::json;

    #[test]
    fn test_transcribe_tool_deserialization() {
        let json = json!({
            "file_path": "test.mp4",
            "task": "translate",
            "output_format": "srt",
            "browser_cookies": "chrome",
            "source": "youtube"
        });
        let args: TranscribeTool = serde_json::from_value(json).unwrap();
        assert_eq!(args.file_path, "test.mp4");
        assert_eq!(args.task, Some("translate".to_string()));
        assert_eq!(args.output_format, Some("srt".to_string()));
        assert_eq!(args.start_timestamp, None);
        assert_eq!(args.duration_secs, None);
        assert_eq!(args.source, Some("youtube".to_string()));
        assert_eq!(args.browser_cookies, Some("chrome".to_string()));
    }

    #[test]
    fn test_transcribe_tool_quality_parameters() {
        let json = json!({
            "file_path": "talk.mp4",
            "model": "large-v3-turbo-q5_0",
            "language": "es",
            "initial_prompt": "WebMCP, knot.kz",
            "vad": false
        });
        let args: TranscribeTool = serde_json::from_value(json).unwrap();
        assert_eq!(args.model.as_deref(), Some("large-v3-turbo-q5_0"));
        assert_eq!(args.language.as_deref(), Some("es"));
        assert_eq!(args.initial_prompt.as_deref(), Some("WebMCP, knot.kz"));
        assert_eq!(args.vad, Some(false));
    }

    #[test]
    fn test_transcribe_tool_default_values() {
        let json = json!({ "file_path": "test.mp4" });
        let args: TranscribeTool = serde_json::from_value(json).unwrap();
        assert_eq!(args.task, None);
        assert_eq!(args.output_format, None);
        assert_eq!(args.model, None);
        assert_eq!(args.language, None);
        assert_eq!(args.initial_prompt, None);
        assert_eq!(args.vad, None);
    }

    #[test]
    fn test_transcribe_tool_chunk_parameters() {
        let json = json!({
            "file_path": "test.mp4",
            "start_timestamp": "00:20:00",
            "duration_secs": 1200
        });
        let args: TranscribeTool = serde_json::from_value(json).unwrap();
        assert_eq!(args.start_timestamp, Some("00:20:00".to_string()));
        assert_eq!(args.duration_secs, Some(1200));
    }

    #[test]
    fn test_transcribe_tool_tiktok_source() {
        let json = json!({
            "file_path": "https://vm.tiktok.com/ZMhABC123/",
            "source": "tiktok",
            "browser_cookies": "chrome"
        });
        let args: TranscribeTool = serde_json::from_value(json).unwrap();
        assert_eq!(args.source, Some("tiktok".to_string()));
        assert_eq!(args.browser_cookies, Some("chrome".to_string()));
    }

    #[test]
    fn test_transcribe_tool_instagram_source() {
        let json = json!({
            "file_path": "https://www.instagram.com/reel/C72x942o0oG/",
            "source": "instagram",
            "browser_cookies": "firefox"
        });
        let args: TranscribeTool = serde_json::from_value(json).unwrap();
        assert_eq!(args.source, Some("instagram".to_string()));
        assert_eq!(args.browser_cookies, Some("firefox".to_string()));
    }

    #[test]
    fn test_transcribe_tool_vimeo_source() {
        let json = json!({ "file_path": "https://vimeo.com/123456", "source": "vimeo" });
        let args: TranscribeTool = serde_json::from_value(json).unwrap();
        assert_eq!(args.source, Some("vimeo".to_string()));
    }

    #[test]
    fn test_transcribe_tool_reddit_source() {
        let json = json!({
            "file_path": "https://www.reddit.com/r/rust/comments/abc123/",
            "source": "reddit"
        });
        let args: TranscribeTool = serde_json::from_value(json).unwrap();
        assert_eq!(args.source, Some("reddit".to_string()));
    }

    #[test]
    fn test_transcribe_tool_twitter_source() {
        let json = json!({
            "file_path": "https://x.com/SpaceX/status/2039670491066011747",
            "source": "twitter"
        });
        let args: TranscribeTool = serde_json::from_value(json).unwrap();
        assert_eq!(args.source, Some("twitter".to_string()));
    }

    fn request_from(json: serde_json::Value) -> TranscribeRequest {
        parse_request(None, params_from(json)).unwrap()
    }

    fn params_from(json: serde_json::Value) -> CallToolRequestParams {
        CallToolRequestParams {
            name: "transcribe_media".to_string(),
            arguments: Some(json.as_object().unwrap().clone().into_iter().collect()),
            meta: None,
            task: None,
        }
    }

    /// Text of a single-block tool result.
    fn text_of(result: &CallToolResult) -> &str {
        match result.content.first() {
            Some(ContentBlock::TextContent(t)) => t.text.as_str(),
            other => panic!("expected a text content block, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_request_defaults() {
        let req = request_from(json!({ "file_path": "local.mp4" }));
        assert_eq!(req.task, "transcribe");
        assert_eq!(req.output_format, OutputFormat::Text);
        assert_eq!(req.model, DEFAULT_MODEL);
        assert_eq!(req.language, Language::auto());
        assert_eq!(req.initial_prompt, None);
        assert!(req.vad, "VAD should default to enabled");
        assert!(matches!(req.source, MediaSource::Local));
        assert!(req.replacements.is_empty());
        assert_eq!(req.output_path, None);
    }

    #[test]
    fn test_parse_request_post_processing_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("talk.txt");
        let req = request_from(json!({
            "file_path": "a.mp4",
            "replacements": { "Not.cafeta": "knot.kz" },
            "output_path": out.to_str().unwrap()
        }));
        assert_eq!(req.replacements.apply("Not.cafeta"), "knot.kz");
        assert_eq!(req.output_path, Some(out));
    }

    /// The message `parse_request` rejects `json` with.
    fn rejection(json: serde_json::Value) -> String {
        parse_request(None, params_from(json))
            .unwrap_err()
            .0
            .to_string()
    }

    #[test]
    fn test_parse_request_rejects_bad_post_processing_arguments() {
        assert_eq!(
            rejection(json!({ "file_path": "a.mp4", "output_path": "talk.txt" })),
            "Invalid output_path 'talk.txt': use an absolute path"
        );
        assert_eq!(
            rejection(json!({ "file_path": "a.mp4", "output_path": "  " })),
            "Invalid output_path: it must not be empty"
        );
        let dir = tempfile::tempdir().unwrap();
        let no_file = dir.path().join("..");
        let no_file = no_file.to_str().unwrap();
        assert_eq!(
            rejection(json!({ "file_path": "a.mp4", "output_path": no_file })),
            format!("Invalid output_path '{no_file}': it must name a file")
        );

        assert_eq!(
            rejection(json!({ "file_path": "a.mp4", "replacements": { "": "x" } })),
            "Invalid replacements: keys must not be empty"
        );
        assert_eq!(
            rejection(json!({ "file_path": "a.mp4", "replacements": ["x"] })),
            "Invalid arguments: invalid type: sequence, expected a map"
        );
    }

    #[test]
    fn test_parse_request_caps_replacements_at_200() {
        let rules = |n: usize| -> serde_json::Map<String, serde_json::Value> {
            (0..n).map(|i| (format!("k{i}"), json!("v"))).collect()
        };
        let at_cap = request_from(json!({ "file_path": "a.mp4", "replacements": rules(200) }));
        assert!(!at_cap.replacements.is_empty());
        assert_eq!(
            rejection(json!({ "file_path": "a.mp4", "replacements": rules(201) })),
            "Too many replacements (201): at most 200 are allowed"
        );
    }

    #[test]
    fn test_deliver_returns_the_text_without_output_path() {
        let req = request_from(json!({ "file_path": "a.mp4" }));
        let result = deliver(&req, "Hola mundo").unwrap();
        assert_eq!(text_of(&result), "Hola mundo");
    }

    #[test]
    fn test_deliver_writes_output_path_and_returns_a_summary() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("nested").join("talk.txt");
        let req = request_from(json!({
            "file_path": "a.mp4",
            "output_format": "timestamped_text",
            "output_path": out.to_str().unwrap()
        }));
        let result = deliver(&req, "[00:01] Hola\n[00:05] mundo").unwrap();
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "[00:01] Hola\n[00:05] mundo"
        );
        let summary = text_of(&result);
        assert!(summary.contains("format: timestamped_text, 2 lines"));
        assert!(summary.ends_with("[00:01] Hola\n[00:05] mundo"));
    }

    #[test]
    fn test_deliver_reports_write_errors() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("file");
        std::fs::write(&blocker, "x").unwrap();
        let req = request_from(json!({
            "file_path": "a.mp4",
            "output_path": blocker.join("talk.txt").to_str().unwrap()
        }));
        assert!(deliver(&req, "text").is_err());
    }

    #[test]
    fn test_parse_request_rejects_unknown_model() {
        assert_eq!(
            rejection(json!({ "file_path": "a.mp4", "model": "huge" })),
            "Unknown model 'huge'. Valid values: base, small, medium, large-v3-turbo-q5_0"
        );
    }

    #[test]
    fn test_parse_request_rejects_invalid_language() {
        assert_eq!(
            rejection(json!({ "file_path": "a.mp4", "language": "spanish" })),
            "Invalid language code 'spanish': use a 2-3 letter ISO-639 code or 'auto'"
        );
    }

    #[test]
    fn test_parse_request_strips_nul_from_prompt() {
        let req = request_from(json!({
            "file_path": "a.mp4",
            "initial_prompt": "WebMCP\0knot"
        }));
        assert_eq!(req.initial_prompt.as_deref(), Some("WebMCPknot"));
    }

    #[test]
    fn test_parse_request_vad_explicit_false() {
        let req = request_from(json!({ "file_path": "a.mp4", "vad": false }));
        assert!(!req.vad);
    }

    #[test]
    fn test_parse_request_ignores_model_when_override_present() {
        let dir = tempfile::tempdir().unwrap();
        let override_path = dir.path().join("custom.bin");
        std::fs::write(&override_path, "x").unwrap();
        let params = params_from(json!({ "file_path": "a.mp4", "model": "base" }));
        let req = parse_request(Some(&override_path), params).unwrap();
        // The override wins later, but parsing still resolves the requested name.
        assert_eq!(req.model, WhisperModel::Base);
    }

    #[test]
    fn test_parse_request_output_formats() {
        let req =
            request_from(json!({ "file_path": "a.mp4", "output_format": "timestamped_text" }));
        assert_eq!(req.output_format, OutputFormat::TimestampedText);
        assert_eq!(
            rejection(json!({ "file_path": "a.mp4", "output_format": "json" })),
            "Invalid output_format 'json': use 'text', 'timestamped_text', 'srt' or 'text_speakers'"
        );
    }

    #[test]
    fn test_resolve_media_uses_a_local_file_in_place() {
        let req = request_from(json!({ "file_path": "/tmp/local.mp4" }));
        let media = resolve_media(&req).unwrap();
        assert!(matches!(media, MediaFile::Local(_)));
        assert_eq!(media.path(), Path::new("/tmp/local.mp4"));
    }

    /// Ten seconds of sound followed by ten seconds of silence.
    fn sound_then_silence(dir: &Path) -> PathBuf {
        let path = dir.join("audio.wav");
        let half = 10 * 16_000;
        write_wav(&path, &[vec![8_000; half], vec![0; half]].concat());
        path
    }

    #[test]
    fn test_every_window_of_an_online_video_gets_its_own_audio() {
        let dir = tempfile::tempdir().unwrap();
        let audio = sound_then_silence(dir.path());
        // The seconds of audio in a window, and whether there is sound in it.
        let window = |args: serde_json::Value| {
            let mut json = json!({ "file_path": "https://youtu.be/abc" });
            json.as_object_mut()
                .unwrap()
                .extend(args.as_object().unwrap().clone());
            let wav = window_to_wav(&request_from(json), &audio).unwrap();
            let samples = read_wav_samples(wav.path().to_str().unwrap()).unwrap();
            (samples.len() / 16_000, samples.iter().any(|&s| s > 0.1))
        };
        assert_eq!(
            window(json!({ "start_timestamp": "2", "duration_secs": 5 })),
            (5, true)
        );
        assert_eq!(
            window(json!({ "start_timestamp": "00:12", "duration_secs": 5 })),
            (5, false)
        );
        assert_eq!(window(json!({ "start_timestamp": "12" })), (8, false));
        assert_eq!(window(json!({})), (20, true));
    }

    #[test]
    fn test_online_videos_take_minutes_past_the_hour_as_start() {
        let dir = tempfile::tempdir().unwrap();
        let audio = sound_then_silence(dir.path());
        let start = json!({ "file_path": "https://youtu.be/abc", "start_timestamp": "90:00" });
        assert!(window_to_wav(&request_from(start), &audio).is_ok());
    }

    #[test]
    fn test_report_progress_clamps_and_updates_watch() {
        let (tx, rx) = tokio::sync::watch::channel(0_i32);
        report_progress(&tx, 42);
        assert_eq!(*rx.borrow(), 42);
        report_progress(&tx, 150);
        assert_eq!(*rx.borrow(), 100);
        report_progress(&tx, -10);
        assert_eq!(*rx.borrow(), 0);
    }

    #[test]
    fn test_decode_options_detect_speaker_turns_only_for_text_speakers() {
        for (format, turns) in [
            ("text", false),
            ("srt", false),
            ("timestamped_text", false),
            ("text_speakers", true),
        ] {
            let req = request_from(json!({ "file_path": "a.mp4", "output_format": format }));
            let opts = decode_options(&req, true);
            assert_eq!(opts.speaker_turns, turns, "{format}");
            assert_eq!(opts.fit_window, !turns, "{format}");
            assert!(!decode_options(&req, false).fit_window, "{format}");
        }
    }

    #[test]
    fn test_decode_options_keep_the_quality_settings() {
        let req = request_from(json!({
            "file_path": "a.mp4",
            "language": "ES",
            "initial_prompt": " WebMCP\0 ",
            "start_timestamp": "00:15:00",
            "replacements": { "Not.cafeta": "knot.kz" }
        }));
        let opts = decode_options(&req, true);
        assert_eq!(opts.task, Task::Transcribe);
        assert_eq!(opts.language.as_str(), "es");
        assert_eq!(opts.initial_prompt.as_deref(), Some("WebMCP"));
        assert_eq!(opts.beam_size, 5);
        assert_eq!(opts.threads, default_threads());
        assert_eq!(opts.start_offset_secs, 900);
        assert_eq!(opts.replacements.apply("Not.cafeta"), "knot.kz");
    }

    #[test]
    fn test_decode_options_translate_only_for_the_exact_task_name() {
        let task = |name: &str| {
            let req = request_from(json!({ "file_path": "a.mp4", "task": name }));
            decode_options(&req, true).task
        };
        assert_eq!(task("translate"), Task::Translate);
        assert_eq!(task("transcribe"), Task::Transcribe);
        assert_eq!(task("Translate"), Task::Transcribe);
    }

    #[test]
    fn test_resolve_vad_model_disabled() {
        let req = request_from(json!({ "file_path": "a.mp4", "vad": false }));
        assert!(resolve_vad_model(&req).is_none());
    }

    #[test]
    fn test_media_source_detect_explicit_hints() {
        assert!(matches!(
            MediaSource::detect("anything", Some("TikTok")),
            MediaSource::TikTok
        ));
        assert!(matches!(
            MediaSource::detect("anything", Some("Instagram")),
            MediaSource::Instagram
        ));
        assert!(matches!(
            MediaSource::detect("anything", Some("Twitter")),
            MediaSource::Twitter
        ));
        assert!(matches!(
            MediaSource::detect("anything", Some("Reddit")),
            MediaSource::Reddit
        ));
        assert!(matches!(
            MediaSource::detect("anything", Some("Vimeo")),
            MediaSource::Vimeo
        ));
        assert!(matches!(
            MediaSource::detect("anything", Some("YouTube")),
            MediaSource::YouTube
        ));
    }

    #[test]
    fn test_media_source_detect_unknown_hint_falls_back_to_url() {
        assert!(matches!(
            MediaSource::detect("/tmp/video.mp4", Some("bogus")),
            MediaSource::Local
        ));
    }

    #[test]
    fn test_media_source_detect_youtube() {
        assert!(matches!(
            MediaSource::detect("https://www.youtube.com/watch?v=abc", None),
            MediaSource::YouTube
        ));
        assert!(matches!(
            MediaSource::detect("rust lang tutorial", None),
            MediaSource::YouTube
        ));
    }

    #[test]
    fn test_media_source_detect_tiktok() {
        assert!(matches!(
            MediaSource::detect(
                "https://www.tiktok.com/@mrbeast/video/7266155702008433953",
                None
            ),
            MediaSource::TikTok
        ));
        assert!(matches!(
            MediaSource::detect("https://vm.tiktok.com/ZMhABC123/", None),
            MediaSource::TikTok
        ));
    }

    #[test]
    fn test_media_source_detect_instagram() {
        assert!(matches!(
            MediaSource::detect("https://www.instagram.com/reel/C72x942o0oG/", None),
            MediaSource::Instagram
        ));
    }

    #[test]
    fn test_media_source_detect_twitter() {
        assert!(matches!(
            MediaSource::detect("https://x.com/SpaceX/status/2039670491066011747", None),
            MediaSource::Twitter
        ));
    }

    #[test]
    fn test_media_source_detect_reddit() {
        assert!(matches!(
            MediaSource::detect("https://www.reddit.com/r/rust/comments/abc123/", None),
            MediaSource::Reddit
        ));
    }

    #[test]
    fn test_media_source_detect_vimeo() {
        assert!(matches!(
            MediaSource::detect("https://vimeo.com/123456", None),
            MediaSource::Vimeo
        ));
    }

    #[test]
    fn test_media_source_detect_local() {
        assert!(matches!(
            MediaSource::detect("/home/user/video.mp4", None),
            MediaSource::Local
        ));
    }

    #[tokio::test]
    async fn test_handle_transcribe_invalid_args() {
        let params = params_from(json!({ "wrong_key": "value" }));
        let result = handle_transcribe_media(&WhisperEngine::default(), params, None).await;
        assert_eq!(
            result.unwrap_err().0.to_string(),
            "Invalid arguments: missing field `file_path`"
        );
    }

    #[tokio::test]
    async fn test_handle_transcribe_non_existent_file() {
        let params = params_from(json!({ "file_path": "/non/existent/file.mp4" }));
        let result = handle_transcribe_media(&WhisperEngine::default(), params, None).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_handle_transcribe_invalid_model() {
        let params = params_from(json!({ "file_path": "a.mp4", "model": "huge" }));
        let result = handle_transcribe_media(&WhisperEngine::default(), params, None).await;
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.0.to_string().contains("Unknown model 'huge'"));
    }

    #[tokio::test]
    async fn test_handle_transcribe_invalid_language() {
        let params = params_from(json!({ "file_path": "a.mp4", "language": "spanish" }));
        let result = handle_transcribe_media(&WhisperEngine::default(), params, None).await;
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .0
                .to_string()
                .contains("Invalid language code")
        );
    }

    #[derive(Default)]
    struct RecordingSink {
        events: std::sync::Mutex<Vec<ProgressNotificationParams>>,
    }

    #[async_trait::async_trait]
    impl ProgressSink for RecordingSink {
        async fn notify(&self, params: ProgressNotificationParams) {
            self.events.lock().unwrap().push(params);
        }
    }

    #[tokio::test]
    async fn test_progress_guard_emits_heartbeats_and_updates() {
        let sink = Arc::new(RecordingSink::default());
        let token = ProgressToken::from(7_i64);
        let guard = ProgressGuard::start(
            Some(token),
            Some(sink.clone() as Arc<dyn ProgressSink>),
            Duration::from_millis(20),
        );

        tokio::time::sleep(Duration::from_millis(10)).await;
        guard.callback()(65);
        tokio::time::sleep(Duration::from_millis(30)).await;
        drop(guard);

        let recorded = sink.events.lock().unwrap();
        assert!(
            !recorded.is_empty(),
            "expected at least one progress notification"
        );
        assert_eq!(recorded[0].total, Some(100.0));
        assert!(
            recorded
                .iter()
                .any(|p| (p.progress - 65.0).abs() < f64::EPSILON),
            "expected a 65% progress update, got {recorded:?}"
        );
    }

    #[tokio::test]
    async fn test_progress_guard_noop_without_token() {
        let sink = Arc::new(RecordingSink::default());
        let _guard = ProgressGuard::start(
            None,
            Some(sink.clone() as Arc<dyn ProgressSink>),
            Duration::from_millis(10),
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(sink.events.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_whisper_lock_serializes_concurrent_acquisitions() {
        let first = whisper_lock().lock().await;
        assert!(whisper_lock().try_lock().is_err());
        drop(first);
        assert!(whisper_lock().try_lock().is_ok());
    }
}
