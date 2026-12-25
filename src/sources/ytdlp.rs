/// Shared yt-dlp primitives used by all source backends (YouTube, Vimeo, …).
///
/// Each backend (`youtube.rs`, `vimeo.rs`, …) is responsible for building the
/// correct query string / URL and then delegates the actual yt-dlp invocation
/// to the helpers in this module.
use anyhow::{Result, anyhow};
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// The whole audio track of an online video, downloaded for one call and
/// deleted when dropped.
///
/// Every download gets a directory of its own: yt-dlp takes a file that
/// already has the target name for the finished download, so a shared one
/// could serve the leftovers of another call.
#[derive(Debug)]
pub struct DownloadedAudio {
    path: PathBuf,
    _dir: TempDir,
}

impl DownloadedAudio {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Verify that `yt-dlp` is installed and reachable in PATH.
pub fn check_ytdlp_available() -> Result<()> {
    if Command::new("yt-dlp").arg("--version").output().is_err() {
        return Err(anyhow!("yt-dlp is not installed or not found in PATH"));
    }
    Ok(())
}

/// Download the best video (≤720p) for `url` and return the path to the merged mp4 file.
///
/// The file is kept on purpose, so every screenshot of a video reuses the
/// same download.
///
/// When `browser_cookies` is provided (e.g. `"chrome"`, `"firefox"`), yt-dlp
/// will extract cookies from the named browser so that authentication-gated
/// sources like Instagram can be accessed.
pub fn ytdlp_download_video(url: &str, browser_cookies: Option<&str>) -> Result<PathBuf> {
    check_ytdlp_available()?;

    let output_template = "/tmp/%(id)s.%(ext)s";

    let mut cmd = Command::new("yt-dlp");
    cmd.arg("-f")
        .arg("bestvideo[height<=720][vcodec^=avc]+bestaudio/bestvideo[height<=720]+bestaudio/best[height<=720]/best")
        .arg("--merge-output-format")
        .arg("mp4")
        .arg("-o")
        .arg(output_template)
        .arg("--print")
        .arg("after_move:filepath");

    if let Some(browser) = browser_cookies {
        cmd.arg("--cookies-from-browser").arg(browser);
    }

    cmd.arg(url);

    run_download(&mut cmd)
}

/// Download the best audio track of `url`, in the format the site serves.
///
/// It is always the whole track, and the caller cuts the part it needs.
/// yt-dlp can download a single section, but it leaves that to ffmpeg, which
/// YouTube slows down to about playback speed: a 20-minute section takes some
/// 14 minutes, and the whole audio of a 98-minute video about 15 seconds.
///
/// When `browser_cookies` is provided (e.g. `"chrome"`, `"firefox"`), yt-dlp
/// will extract cookies from the named browser for authentication-gated sources.
pub fn ytdlp_download_audio(url: &str, browser_cookies: Option<&str>) -> Result<DownloadedAudio> {
    check_ytdlp_available()?;

    let dir = tempfile::tempdir()?;

    let mut cmd = Command::new("yt-dlp");
    cmd.arg("-f")
        .arg("bestaudio/best")
        .arg("-P")
        .arg(dir.path())
        .arg("-o")
        .arg("%(id)s.%(ext)s")
        .arg("--print")
        .arg("after_move:filepath");

    if let Some(browser) = browser_cookies {
        cmd.arg("--cookies-from-browser").arg(browser);
    }

    cmd.arg(url);

    let path = run_download(&mut cmd)?;
    Ok(DownloadedAudio { path, _dir: dir })
}

// ── helpers ──────────────────────────────────────────────────────────────────

/// Times yt-dlp is run for a download that keeps being rejected.
const DOWNLOAD_ATTEMPTS: u32 = 5;

/// What yt-dlp reports when it could read the page of a video, but the server
/// refused its media.
const MEDIA_REJECTED: &str = "unable to download video data: HTTP Error 403";

/// Runs `cmd`, a yt-dlp download that prints the path of the finished file,
/// and returns that path.
///
/// YouTube refuses about one in five of the media URLs it hands out, even to
/// an up-to-date yt-dlp. yt-dlp does not retry those, but running it again
/// gets new URLs.
fn run_download(cmd: &mut Command) -> Result<PathBuf> {
    let mut attempt = 1;
    loop {
        let output = cmd
            .output()
            .map_err(|e| anyhow!("Failed to execute yt-dlp: {}", e))?;
        if output.status.success() {
            return parse_last_filepath(&output.stdout);
        }

        let stderr = String::from_utf8_lossy(&output.stderr);
        if attempt == DOWNLOAD_ATTEMPTS || !stderr.contains(MEDIA_REJECTED) {
            return Err(anyhow!("yt-dlp failed: {}", stderr));
        }
        attempt += 1;
        eprintln!("yt-dlp: HTTP 403 for the media, attempt {attempt} of {DOWNLOAD_ATTEMPTS}");
    }
}

/// Pick the last non-empty line from `stdout` and treat it as the file path.
fn parse_last_filepath(stdout: &[u8]) -> Result<PathBuf> {
    let file_path_str = String::from_utf8_lossy(stdout).trim().to_string();
    if file_path_str.is_empty() {
        return Err(anyhow!(
            "yt-dlp succeeded but did not return a filepath in stdout"
        ));
    }
    let final_path = file_path_str
        .lines()
        .last()
        .unwrap_or(&file_path_str)
        .trim();
    Ok(PathBuf::from(final_path))
}

/// Parses a human-readable timestamp ("HH:MM:SS", "MM:SS", or plain seconds) into seconds (u64).
pub fn parse_timestamp_to_secs(ts: &str) -> u64 {
    let parts: Vec<&str> = ts.split(':').collect();
    match parts.len() {
        3 => {
            let h: u64 = parts[0].parse().unwrap_or(0);
            let m: u64 = parts[1].parse().unwrap_or(0);
            let s: u64 = parts[2].parse().unwrap_or(0);
            h * 3600 + m * 60 + s
        }
        2 => {
            let m: u64 = parts[0].parse().unwrap_or(0);
            let s: u64 = parts[1].parse().unwrap_or(0);
            m * 60 + s
        }
        _ => ts.parse().unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_downloaded_audio_is_deleted_when_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("video.webm");
        std::fs::write(&path, "audio").unwrap();

        let audio = DownloadedAudio {
            path: path.clone(),
            _dir: dir,
        };
        assert_eq!(audio.path(), path);
        assert!(path.exists());
        drop(audio);
        assert!(!path.exists());
    }

    /// Runs a download with `script` standing in for yt-dlp. The script finds
    /// the number of the current attempt in `$n`. Returns the result and the
    /// attempts made.
    #[cfg(unix)]
    fn run_stub(script: &str) -> (Result<PathBuf>, usize) {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("attempts");
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(format!("echo >> \"$0\"; n=$(grep -c '' \"$0\"); {script}"))
            .arg(&log);
        let result = run_download(&mut cmd);
        let attempts = std::fs::read_to_string(&log).unwrap().lines().count();
        (result, attempts)
    }

    #[cfg(unix)]
    #[test]
    fn test_download_is_retried_when_the_media_is_rejected() {
        let (result, attempts) = run_stub(
            "[ $n -eq 3 ] && echo /tmp/video.webm && exit
             echo 'ERROR: unable to download video data: HTTP Error 403: Forbidden' >&2; exit 1",
        );
        assert_eq!(result.unwrap(), Path::new("/tmp/video.webm"));
        assert_eq!(attempts, 3);
    }

    #[cfg(unix)]
    #[test]
    fn test_download_gives_up_when_the_media_is_always_rejected() {
        let (result, attempts) = run_stub(
            "echo 'ERROR: unable to download video data: HTTP Error 403: Forbidden' >&2; exit 1",
        );
        let error = result.unwrap_err().to_string();
        assert!(error.contains("HTTP Error 403: Forbidden"), "{error}");
        assert_eq!(attempts, DOWNLOAD_ATTEMPTS as usize);
    }

    #[cfg(unix)]
    #[test]
    fn test_other_download_errors_are_not_retried() {
        let (result, attempts) = run_stub("echo 'ERROR: Video unavailable' >&2; exit 1");
        let error = result.unwrap_err().to_string();
        assert_eq!(error, "yt-dlp failed: ERROR: Video unavailable\n");
        assert_eq!(attempts, 1);
    }

    #[test]
    fn test_parse_timestamp_to_secs() {
        assert_eq!(parse_timestamp_to_secs("0"), 0);
        assert_eq!(parse_timestamp_to_secs("90"), 90);
        assert_eq!(parse_timestamp_to_secs("01:30"), 90);
        assert_eq!(parse_timestamp_to_secs("00:01:30"), 90);
        assert_eq!(parse_timestamp_to_secs("01:00:00"), 3600);
        assert_eq!(parse_timestamp_to_secs("01:30:00"), 5400);
    }
}
