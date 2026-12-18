//! Screenshots and videos attached to a PR (and, where reachable, to its
//! ticket and docs), downloaded so they can be shown next to the code.
//!
//! GitHub serves uploads on private repositories from signed URLs that
//! expire within minutes, so media is fetched as soon as it is discovered
//! and kept in the cache directory.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use crate::{
    github::{self, PrRef},
    tour,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    Video,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub kind: Kind,
    pub url: String,
    pub caption: String,
    /// Where it was found: "PR description", a ticket key, a doc title.
    pub source: String,
    /// The downloaded file; `None` if it could not be fetched.
    pub file: Option<PathBuf>,
    /// For videos: a still frame to show in the panel.
    pub poster: Option<PathBuf>,
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    // Match ` name="` so `src` does not match `data-canonical-src`.
    let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    let end = tag[start..].find('"')? + start;
    Some(
        tag[start..end]
            .replace("&amp;", "&")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">"),
    )
}

fn is_video_url(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    [".mp4", ".mov", ".webm", ".m4v"].iter().any(|ext| path.ends_with(ext))
}

/// Images and videos in rendered HTML, in document order: `(kind, url, caption)`.
pub fn parse_html(html: &str) -> Vec<(Kind, String, String)> {
    let mut found: Vec<(Kind, String, String)> = Vec::new();
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        rest = &rest[open..];
        let Some(close) = rest.find('>') else { break };
        let tag = &rest[..=close];
        rest = &rest[close + 1..];
        let name = tag[1..]
            .split(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .next()
            .unwrap_or("");
        let kind = match name {
            "img" => Kind::Image,
            "video" | "source" => Kind::Video,
            // A bare link to a video file counts too.
            "a" if attribute(tag, "href").is_some_and(|href| is_video_url(&href)) => Kind::Video,
            _ => continue,
        };
        let Some(url) = attribute(tag, "src").or_else(|| attribute(tag, "href")) else { continue };
        let class = attribute(tag, "class").unwrap_or_default();
        let tiny = attribute(tag, "width")
            .and_then(|w| w.parse::<u32>().ok())
            .is_some_and(|w| w < 48);
        // Emoji, badges and icons are not screenshots.
        if !url.starts_with("http")
            || class.contains("emoji")
            || url.contains("/images/icons/emoji/")
            || url.contains("shields.io")
            || url.contains("/badge")
            || tiny
        {
            continue;
        }
        if found.iter().any(|(_, seen, _)| *seen == url) {
            continue;
        }
        let caption = attribute(tag, "alt")
            .or_else(|| attribute(tag, "title"))
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case("image"))
            .unwrap_or_default();
        found.push((kind, url, caption));
    }
    found
}

fn media_dir() -> PathBuf {
    tour::cache_dir().join("media")
}

/// Where a URL's download lives. The query string (the signature, which
/// changes on every fetch) is ignored, so the same upload is fetched once.
pub fn cache_file(url: &str, kind: Kind) -> PathBuf {
    let stable = url.split('?').next().unwrap_or(url);
    let hash = stable
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    let ext = Path::new(stable.rsplit('/').next().unwrap_or(""))
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| if kind == Kind::Video { "mp4".into() } else { "img".into() });
    media_dir().join(format!("{hash:016x}.{ext}"))
}

/// What the first bytes of a file say it is.
fn sniff(path: &Path) -> Option<Kind> {
    use std::io::Read;
    let mut head = [0u8; 16];
    let n = std::fs::File::open(path).ok()?.read(&mut head).ok()?;
    let head = &head[..n];
    let image = head.starts_with(b"\x89PNG")
        || head.starts_with(b"\xFF\xD8")
        || head.starts_with(b"GIF8")
        || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"));
    let video = head.get(4..8) == Some(b"ftyp") || head.starts_with(b"\x1A\x45\xDF\xA3");
    if image {
        Some(Kind::Image)
    } else if video {
        Some(Kind::Video)
    } else {
        None
    }
}

/// Download `url` (once). Returns the file only if it really is media: a
/// sign-in page saved under a `.png` name is not shown as a broken image.
pub fn download(url: &str, kind: Kind) -> Option<PathBuf> {
    let file = cache_file(url, kind);
    if sniff(&file).is_some() {
        return Some(file);
    }
    std::fs::create_dir_all(media_dir()).ok()?;
    let partial = file.with_extension("part");
    let status = Command::new("curl")
        .args(["-sSLf", "--max-time", "90", "--max-filesize", "157286400", "-o"])
        .arg(&partial)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if !status.success() || sniff(&partial).is_none() {
        let _ = std::fs::remove_file(&partial);
        return None;
    }
    std::fs::rename(&partial, &file).ok()?;
    Some(file)
}

/// A still frame for a video, made with macOS Quick Look.
pub fn poster(video: &Path) -> Option<PathBuf> {
    let made = media_dir().join(format!("{}.png", video.file_name()?.to_string_lossy()));
    if made.exists() {
        return Some(made);
    }
    Command::new("qlmanage")
        .args(["-t", "-s", "1200", "-o"])
        .arg(media_dir())
        .arg(video)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    made.exists().then_some(made)
}

/// Download one item and, for a video, make its poster.
pub fn resolve(kind: Kind, url: String, caption: String, source: String) -> Media {
    let file = download(&url, kind);
    // Trust the bytes over the tag: a "video" link can be a GIF and vice versa.
    let kind = file.as_deref().and_then(sniff).unwrap_or(kind);
    let poster = match (&file, kind) {
        (Some(file), Kind::Video) => poster(file),
        _ => None,
    };
    Media { kind, url, caption, source, file, poster }
}

/// Everything attached to the PR's description. Blocking; run off the main thread.
pub fn fetch_pr_media(pr: &PrRef) -> Vec<Media> {
    let endpoint = format!("repos/{}/pulls/{}", pr.slug(), pr.number);
    // The rendered HTML carries freshly signed URLs; the markdown does not.
    let Ok(html) = github::gh(
        &["api", &endpoint, "-H", "Accept: application/vnd.github.full+json", "--jq", ".body_html"],
        None,
    ) else {
        return Vec::new();
    };
    parse_html(&html)
        .into_iter()
        .map(|(kind, url, caption)| resolve(kind, url, caption, "PR description".into()))
        .collect()
}

/// Open a file (a video) or a URL in whatever macOS uses for it.
pub fn open_externally(target: &str) {
    let _ = Command::new("open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A valid 1x1 PNG.
    pub const PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00,
        0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF,
        0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn finds_screenshots_and_videos_and_skips_decoration() {
        let html = r#"<p>Fixes it <img class="emoji" alt=":tada:" src="https://github.githubassets.com/images/icons/emoji/unicode/1f389.png" width="20"></p>
<table><tr><td><img width="345" alt="Before: flat text" src="https://private-user-images.githubusercontent.com/1/a.png?jwt=x&amp;y=1" style="max-width: 100%;"></td>
<td><a href="https://x"><img alt="image" data-canonical-src="https://wrong" src="https://private-user-images.githubusercontent.com/1/b.jpg?jwt=z"></a></td></tr></table>
<img src="https://img.shields.io/badge/build-passing-green">
<details><video src="https://private-user-images.githubusercontent.com/1/demo.mp4?jwt=q" controls="controls" muted="muted" title="Walkthrough"></video></details>
<a href="https://example.com/clip.mov">clip</a> <a href="https://example.com/readme">docs</a>
<img alt="dupe" src="https://private-user-images.githubusercontent.com/1/a.png?jwt=x&amp;y=1"> <img src="relative.png">"#;
        let found = parse_html(html);
        let brief: Vec<(Kind, &str, &str)> =
            found.iter().map(|(k, u, c)| (*k, u.rsplit('/').next().unwrap(), c.as_str())).collect();
        assert_eq!(
            brief,
            vec![
                (Kind::Image, "a.png?jwt=x&y=1", "Before: flat text"),
                (Kind::Image, "b.jpg?jwt=z", ""),
                (Kind::Video, "demo.mp4?jwt=q", "Walkthrough"),
                (Kind::Video, "clip.mov", ""),
            ]
        );
    }

    #[test]
    fn the_cache_name_ignores_the_expiring_signature() {
        let a = cache_file("https://h/1/shot.PNG?jwt=one", Kind::Image);
        let b = cache_file("https://h/1/shot.PNG?jwt=two", Kind::Image);
        assert_eq!(a, b);
        assert_eq!(a.extension().unwrap(), "png");
        assert_ne!(a, cache_file("https://h/1/other.png", Kind::Image));
        assert_eq!(cache_file("https://github.com/user-attachments/assets/abc-123", Kind::Video).extension().unwrap(), "mp4");
        assert_eq!(cache_file("https://github.com/user-attachments/assets/abc-123", Kind::Image).extension().unwrap(), "img");
    }

    #[test]
    fn only_real_media_counts_as_downloaded() {
        let dir = std::env::temp_dir().join(format!("pr-tour-media-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("a.png");
        std::fs::write(&png, PNG).unwrap();
        assert_eq!(sniff(&png), Some(Kind::Image));
        let html = dir.join("b.png");
        std::fs::write(&html, b"<!DOCTYPE html><html>Sign in").unwrap();
        assert_eq!(sniff(&html), None, "a login page saved as .png is not an image");
        let mp4 = dir.join("c.bin");
        std::fs::write(&mp4, b"\x00\x00\x00\x20ftypisom\x00\x00\x02\x00").unwrap();
        assert_eq!(sniff(&mp4), Some(Kind::Video));
        assert_eq!(sniff(&dir.join("missing")), None);
    }
}
