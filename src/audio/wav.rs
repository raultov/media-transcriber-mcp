//! WAV input for the media pipeline, which converts every file to a 16 kHz
//! mono 16-bit WAV with ffmpeg before decoding.

use anyhow::{Context, Result};

/// Loads a 16-bit WAV file as the float samples whisper.rs expects
/// (`-1.0..1.0`).
pub fn read_wav_samples(wav_path: &str) -> Result<Vec<f32>> {
    let mut reader = hound::WavReader::open(wav_path)
        .with_context(|| format!("Failed to open WAV file {wav_path}"))?;
    let samples: Result<Vec<f32>, _> = reader
        .samples::<i16>()
        .map(|s| s.map(|v| f32::from(v) / 32768.0))
        .collect();
    samples.with_context(|| format!("Failed to read samples from {wav_path}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Writes `samples` as a 16 kHz mono 16-bit WAV file at `path`.
    pub(crate) fn write_wav(path: &std::path::Path, samples: &[i16]) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for &s in samples {
            writer.write_sample(s).unwrap();
        }
        writer.finalize().unwrap();
    }

    #[test]
    fn test_read_wav_samples_missing_file() {
        let err = read_wav_samples("non_existent_file.wav").unwrap_err();
        assert!(err.to_string().contains("non_existent_file.wav"));
    }

    #[test]
    fn test_read_wav_samples_normalises_16_bit_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pcm.wav");
        write_wav(&path, &[i16::MIN, -1, 0, 1, i16::MAX]);
        assert_eq!(
            read_wav_samples(path.to_str().unwrap()).unwrap(),
            [-1.0, -1.0 / 32768.0, 0.0, 1.0 / 32768.0, 32767.0 / 32768.0]
        );
    }
}
