use anyhow::Result;
use std::path::{Path, PathBuf};

use super::ytdlp::{ytdlp_download_audio, ytdlp_download_video};

/// Returns `true` when `query` is a YouTube URL or a free-text search query
/// (i.e. not a local file path and not a Vimeo / other-platform URL).
pub fn is_youtube_query(query: &str) -> bool {
    // Explicit YouTube URLs
    if query.starts_with("http") {
        return query.contains("youtube.com") || query.contains("youtu.be");
    }

    // If it's an existing file, it's a local file
    let path = Path::new(query);
    if path.exists() {
        return false;
    }

    // If it has a media extension but doesn't exist, it's a broken local path
    if let Some(ext) = path.extension() {
        let ext = ext.to_string_lossy().to_lowercase();
        if matches!(
            ext.as_str(),
            "mp4" | "mkv" | "avi" | "mov" | "mp3" | "wav" | "flac" | "ogg" | "m4a"
        ) {
            return false;
        }
    }

    // Otherwise treat as a free-text YouTube search query
    true
}

pub fn download_youtube_video(query: &str, browser_cookies: Option<&str>) -> Result<PathBuf> {
    let url = youtube_query_to_url(query);
    ytdlp_download_video(&url, browser_cookies)
}

pub fn download_youtube_audio(
    query: &str,
    start_timestamp: Option<&str>,
    duration_secs: Option<u64>,
    browser_cookies: Option<&str>,
) -> Result<PathBuf> {
    let url = youtube_query_to_url(query);
    ytdlp_download_audio(&url, start_timestamp, duration_secs, browser_cookies)
}

// ── internal helpers ──────────────────────────────────────────────────────────

/// Converts a free-text query to a `ytsearch1:` URL; leaves explicit URLs untouched.
fn youtube_query_to_url(query: &str) -> String {
    if query.starts_with("http") {
        query.to_string()
    } else {
        format!("ytsearch1:{}", query)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use tempfile::tempdir;

    #[test]
    fn test_is_youtube_query() {
        assert!(is_youtube_query(
            "https://www.youtube.com/watch?v=Ux2acdla414"
        ));
        assert!(is_youtube_query("https://youtu.be/Ux2acdla414"));
        assert!(is_youtube_query("Rick Roll"));
        assert!(!is_youtube_query("Cargo.toml")); // exists in repo

        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test_file.mp4");
        File::create(&file_path).unwrap();
        assert!(!is_youtube_query(file_path.to_str().unwrap()));
    }

    #[test]
    fn test_is_youtube_query_does_not_match_vimeo() {
        assert!(!is_youtube_query("https://vimeo.com/76979871"));
        assert!(!is_youtube_query("https://player.vimeo.com/video/76979871"));
    }
}
