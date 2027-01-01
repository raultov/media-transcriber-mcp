//! End-to-end reference for `transcribe_media`: golden transcripts and a
//! latency benchmark, both on a local corpus and a real Whisper model.
//!
//! Ignored by default: they need ffmpeg, a model and a corpus built with
//! `tests/build_golden_corpus.sh`, which stays out of the repository because
//! real recordings are rarely redistributable. The goldens live next to the
//! corpus, under `golden/<model file stem>/`, and only hold for the machine,
//! model and thread count they were recorded with.
//!
//! ```text
//! MT_E2E_CORPUS=/path/to/corpus MT_E2E_MODEL=/path/to/ggml-base.bin \
//!     cargo test --release --test e2e_transcribe -- --ignored --nocapture
//! ```
//!
//! `MT_RECORD_GOLDEN=1` records the goldens instead of comparing, and
//! `MT_BENCH_REPEAT` sets the warm repetitions per clip (default 30).

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use common::{StdioServer, check_golden};

/// Generous: the long clip without VAD takes minutes on a slow CPU.
const CALL_TIMEOUT: Duration = Duration::from_secs(900);
/// Fresh processes timed for the cold start.
const COLD_RUNS: usize = 5;
const DEFAULT_WARM_RUNS: usize = 30;
/// The long clip is only repeated a few times: it is about throughput.
const LONG_WARM_RUNS: usize = 3;

/// A local corpus and the model to run it with.
struct E2eEnv {
    corpus: PathBuf,
    model: PathBuf,
}

impl E2eEnv {
    fn from_env() -> Self {
        let var = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .unwrap_or_else(|| panic!("set {name}; see the docs of tests/e2e_transcribe.rs"))
        };
        Self {
            corpus: var("MT_E2E_CORPUS"),
            model: var("MT_E2E_MODEL"),
        }
    }

    fn clip(&self, name: &str) -> PathBuf {
        self.corpus.join(name)
    }

    /// The server on the CPU, with the model kept loaded between calls.
    ///
    /// On Linux it runs through `sh`, which records its PID before `exec`, so
    /// the benchmark can read the peak memory of the server itself.
    fn server(&self, pid_file: &Path) -> StdioServer {
        let bin = env!("CARGO_BIN_EXE_media-transcriber-mcp");
        let mut command = if cfg!(target_os = "linux") {
            let mut sh = Command::new("sh");
            sh.args(["-c", "echo $$ > \"$1\"; shift; exec \"$@\"", "sh"])
                .arg(pid_file)
                .arg(bin);
            sh
        } else {
            Command::new(bin)
        };
        command
            .env("WHISPER_MODEL_PATH", &self.model)
            .env("WHISPER_NO_GPU", "1")
            .env("WHISPER_MODEL_IDLE_TIMEOUT", "0")
            .env_remove("WHISPER_GPU_DEVICE");
        let mut server = StdioServer::spawn(command, CALL_TIMEOUT);
        server.handshake(0, "e2e-transcribe");
        server
    }
}

/// One `transcribe_media` call on a corpus clip.
struct Case {
    name: &'static str,
    clip: &'static str,
    args: Value,
}

fn case(name: &'static str, clip: &'static str, args: Value) -> Case {
    Case { name, clip, args }
}

/// Every output format, VAD on and off, prompt, replacements, offset, a short
/// clip, translation, pauses, silence and a long run without VAD.
fn cases() -> Vec<Case> {
    let speech = "speech_30s.wav";
    vec![
        case("speech_text_auto", speech, json!({})),
        case("speech_text", speech, json!({"language": "es"})),
        case(
            "speech_srt",
            speech,
            json!({"language": "es", "output_format": "srt"}),
        ),
        case(
            "speech_timestamped",
            speech,
            json!({"language": "es", "output_format": "timestamped_text"}),
        ),
        case(
            "speech_speakers",
            speech,
            json!({"language": "es", "output_format": "text_speakers"}),
        ),
        case(
            "speech_text_no_vad",
            speech,
            json!({"language": "es", "vad": false}),
        ),
        case(
            "speech_prompt_replacements",
            speech,
            json!({
                "language": "es",
                "initial_prompt": "JavaScript, API, LLM, Ollama, Hugging Face",
                "replacements": {"que": "QUE", " de ": " DE "}
            }),
        ),
        case(
            "speech_offset_srt",
            speech,
            json!({
                "language": "es", "output_format": "srt",
                "start_timestamp": "00:00:10", "duration_secs": 15
            }),
        ),
        case("short_text", "speech_15s.wav", json!({"language": "es"})),
        case(
            "speech_translate",
            speech,
            json!({"language": "es", "task": "translate"}),
        ),
        case(
            "pauses_srt",
            "pauses.wav",
            json!({"language": "es", "output_format": "srt"}),
        ),
        case(
            "pauses_srt_no_vad",
            "pauses.wav",
            json!({"language": "es", "output_format": "srt", "vad": false}),
        ),
        case("silence_text", "silence_10s.wav", json!({"language": "es"})),
        case(
            "silence_text_no_vad",
            "silence_10s.wav",
            json!({"language": "es", "vad": false}),
        ),
        case(
            "long_text_no_vad",
            "long_5min.wav",
            json!({"language": "es", "vad": false}),
        ),
        case(
            "long_timestamped",
            "long_5min.wav",
            json!({"language": "es", "output_format": "timestamped_text"}),
        ),
    ]
}

/// Calls `transcribe_media` on `clip` and returns the text of the result.
fn transcribe(server: &mut StdioServer, id: u64, clip: &Path, args: &Value) -> String {
    let mut arguments = args.clone();
    arguments["file_path"] = clip.to_string_lossy().into_owned().into();
    server.send(&json!({
        "jsonrpc": "2.0", "id": id, "method": "tools/call",
        "params": {"name": "transcribe_media", "arguments": arguments}
    }));
    let response = server.response(id);
    let result = &response["result"];
    assert_ne!(result["isError"], true, "{clip:?}: {response}");
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{clip:?}: no text in {response}"))
        .to_string()
}

#[test]
#[ignore = "needs ffmpeg, a Whisper model and a local corpus; see the module docs"]
fn transcripts_match_the_goldens() {
    let env = E2eEnv::from_env();
    let stem = env.model.file_stem().expect("model file name");
    let golden_dir = env.corpus.join("golden").join(stem);
    let pid_file = tempfile::NamedTempFile::new().expect("PID file");
    let mut server = env.server(pid_file.path());

    let mut mismatches = Vec::new();
    for (id, case) in (1..).zip(cases()) {
        let started = Instant::now();
        let text = transcribe(&mut server, id, &env.clip(case.clip), &case.args);
        eprintln!(
            "{:<28} {:>8.2} s",
            case.name,
            started.elapsed().as_secs_f64()
        );
        let golden = golden_dir.join(format!("{}.txt", case.name));
        if let Err(e) = check_golden(&golden, &text) {
            mismatches.push(e);
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n\n"));
}

/// Clip length in seconds, read from its WAV header.
fn clip_secs(path: &Path) -> f64 {
    let reader = hound::WavReader::open(path).expect("corpus clips are WAV files");
    f64::from(reader.duration()) / f64::from(reader.spec().sample_rate)
}

/// Minimum, median and 95th percentile, in seconds.
fn summarise(mut secs: Vec<f64>) -> (f64, f64, f64) {
    secs.sort_by(f64::total_cmp);
    let at = |q: f64| secs[((secs.len() - 1) as f64 * q).round() as usize];
    (secs[0], at(0.5), at(0.95))
}

/// Peak resident memory of process `pid`, in MiB, where `/proc` exists.
fn peak_rss_mib(pid_file: &Path) -> Option<f64> {
    let pid = std::fs::read_to_string(pid_file).ok()?;
    let status = std::fs::read_to_string(format!("/proc/{}/status", pid.trim())).ok()?;
    let kib: f64 = status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some(kib / 1024.0)
}

#[test]
#[ignore = "needs ffmpeg, a Whisper model and a local corpus; see the module docs"]
fn latency_benchmark() {
    let env = E2eEnv::from_env();
    let warm_runs = std::env::var("MT_BENCH_REPEAT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_WARM_RUNS);
    let args = json!({"language": "es"});
    let pid_file = tempfile::NamedTempFile::new().expect("PID file");

    // Process start, model load and the first decode, in a fresh process each.
    let first = env.clip("speech_5s.wav");
    let cold: Vec<f64> = (0..COLD_RUNS)
        .map(|_| {
            let started = Instant::now();
            let mut server = env.server(pid_file.path());
            transcribe(&mut server, 1, &first, &args);
            started.elapsed().as_secs_f64()
        })
        .collect();
    let (min, median, p95) = summarise(cold);
    eprintln!(
        "cold speech_5s     runs={COLD_RUNS:<3} min={min:.3} median={median:.3} p95={p95:.3}"
    );

    let mut server = env.server(pid_file.path());
    transcribe(&mut server, 1, &first, &args);
    let mut id = 2;
    let clips = [
        ("speech_5s.wav", warm_runs),
        ("speech_15s.wav", warm_runs),
        ("speech_30s.wav", warm_runs),
        ("long_5min.wav", LONG_WARM_RUNS),
    ];
    for (clip, runs) in clips {
        let path = env.clip(clip);
        let secs: Vec<f64> = (0..runs)
            .map(|_| {
                id += 1;
                let started = Instant::now();
                transcribe(&mut server, id, &path, &args);
                started.elapsed().as_secs_f64()
            })
            .collect();
        let (min, median, p95) = summarise(secs);
        eprintln!(
            "warm {clip:<16} runs={runs:<3} min={min:.3} median={median:.3} p95={p95:.3} rtf={:.4}",
            median / clip_secs(&path)
        );
    }
    match peak_rss_mib(pid_file.path()) {
        Some(mib) => eprintln!("peak RSS of the warm server: {mib:.0} MiB"),
        None => eprintln!("peak RSS not available on this platform"),
    }
}
