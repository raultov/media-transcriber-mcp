//! The media side of transcription: ffmpeg conversion, WAV input, model
//! downloads and output formats. Decoding is `media-transcriber-core`'s.

pub mod transcript;
pub mod utils;
pub mod wav;
pub mod whisper;

use anyhow::Result;
use std::path::Path;

use media_transcriber_core::{
    DecodeOptions, Engine, ModelLoad, ModelSpec, Pcm16kMono, ProgressCallback, Transcript,
    display_name,
};

/// Transcribes the 16 kHz mono 16-bit WAV at `wav_path`.
///
/// Loads the model first and logs how, as before the engine was extracted:
/// users tell from it why the first call is slower than the next ones.
pub fn transcribe_wav(
    engine: &mut Engine,
    model: &ModelSpec,
    wav_path: &str,
    opts: &DecodeOptions,
    progress: Option<ProgressCallback>,
) -> Result<Transcript> {
    let load = engine.load(model)?;
    log_lines(load_messages(&model.whisper, &load));
    let audio = Pcm16kMono::try_new(wav::read_wav_samples(wav_path)?)?;
    let transcript = engine.transcribe(model, audio, opts, progress)?;
    log_lines(transcript_messages(&transcript));
    Ok(transcript)
}

fn log_lines(lines: Vec<String>) {
    for line in lines {
        eprintln!("{line}");
    }
}

/// The stderr lines reporting how the model was obtained.
fn load_messages(model: &Path, load: &ModelLoad) -> Vec<String> {
    let name = display_name(model);
    match load {
        ModelLoad::Reused => vec![format!("Whisper model: reusing {name} (already loaded)")],
        ModelLoad::Loaded {
            elapsed,
            replaced,
            gpu_fallback,
        } => {
            let mut lines = Vec::new();
            if let Some(reason) = gpu_fallback {
                lines.push(format!("WARNING: {reason}"));
            }
            if let Some(old) = replaced {
                lines.push(format!("Whisper model: unloaded {}", display_name(old)));
            }
            lines.push(format!(
                "Whisper model: loaded {name} in {:.1} s",
                elapsed.as_secs_f64()
            ));
            lines
        }
        _ => Vec::new(),
    }
}

/// The stderr lines reporting what VAD did and what degraded the result.
fn transcript_messages(transcript: &Transcript) -> Vec<String> {
    let vad = transcript.vad.iter().map(ToString::to_string);
    let warnings = transcript.warnings.iter().map(|w| format!("WARNING: {w}"));
    vad.chain(warnings).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn test_load_messages_keep_the_previous_log_lines() {
        let model = Path::new("/models/ggml-base.bin");
        assert_eq!(
            load_messages(model, &ModelLoad::Reused),
            ["Whisper model: reusing ggml-base.bin (already loaded)"]
        );
        let loaded = ModelLoad::Loaded {
            elapsed: Duration::from_millis(1_300),
            replaced: Some(PathBuf::from("/models/ggml-small.bin")),
            gpu_fallback: Some("Vulkan initialisation failed (x); falling back to CPU".into()),
        };
        assert_eq!(
            load_messages(model, &loaded),
            [
                "WARNING: Vulkan initialisation failed (x); falling back to CPU",
                "Whisper model: unloaded ggml-small.bin",
                "Whisper model: loaded ggml-base.bin in 1.3 s",
            ]
        );
    }

    #[test]
    fn test_transcribe_wav_reports_a_missing_model_before_reading_audio() {
        let mut engine = Engine::new(media_transcriber_core::EngineConfig {
            no_gpu: true,
            ..Default::default()
        });
        let model = ModelSpec {
            whisper: PathBuf::from("non_existent_model.bin"),
            vad: None,
        };
        let err = transcribe_wav(
            &mut engine,
            &model,
            "non_existent.wav",
            &DecodeOptions::default(),
            None,
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Whisper model not found at \"non_existent_model.bin\""
        );
    }
}
