//! Image localisation: download the images an [`Article`] references and
//! rewrite the Markdown to point at local files, so the document works
//! offline and survives the source site disappearing.
//!
//! Downloads run concurrently (bounded), send the article URL as `Referer`
//! (many CDNs refuse hot-linking without it), and are validated by magic
//! bytes — an anti-hotlink HTML placeholder page is a failure, not an image.
//! A failed image keeps its remote URL in the Markdown; localisation never
//! makes the document worse than it was.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use url::Url;

use crate::fetch::shared_client;
use crate::{Article, Error, Options};

#[derive(Debug, Clone)]
pub struct LocalizeOptions {
    /// Maximum simultaneous downloads.
    pub concurrency: usize,
    /// Per-image size cap in bytes.
    pub max_bytes: usize,
    /// Per-image download timeout.
    pub timeout: Duration,
    /// Reuse an existing file with the same generated name instead of
    /// downloading again. Names embed a hash of the source URL, so a hit
    /// means this exact URL was localised before.
    pub skip_existing: bool,
}

impl Default for LocalizeOptions {
    fn default() -> Self {
        Self {
            concurrency: 8,
            max_bytes: 20 * 1024 * 1024,
            timeout: Duration::from_secs(30),
            skip_existing: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LocalizedImage {
    pub url: String,
    /// Path of the downloaded file.
    pub path: PathBuf,
    /// Reference written into the Markdown (link prefix + file name).
    pub reference: String,
    pub bytes: usize,
    /// True when an existing file was reused without downloading.
    pub reused: bool,
}

#[derive(Debug, Default)]
pub struct LocalizeReport {
    pub downloaded: Vec<LocalizedImage>,
    /// `(url, error)` for images that kept their remote URL.
    pub failed: Vec<(String, String)>,
    /// Non-HTTP(S) references left untouched (e.g. small `data:` URIs).
    pub skipped: usize,
    pub total_bytes: usize,
}

/// Download every image referenced by `article` (body images plus the cover)
/// into `dir`, then rewrite `article.markdown`, `article.images` and
/// `article.cover_image` to local references of the form
/// `{link_prefix}{file_name}`. Pass the prefix that is correct relative to
/// where the Markdown file will live, e.g. `"post.assets/"` when `dir` is
/// the `post.assets` folder next to `post.md`.
///
/// `options` supplies the user agent / accept-language; the article's
/// `source_url` is sent as `Referer`. Must be called inside a Tokio runtime.
pub async fn localize_images(
    article: &mut Article,
    dir: &Path,
    link_prefix: &str,
    options: &Options,
    localize: &LocalizeOptions,
) -> Result<LocalizeReport, Error> {
    let mut urls: Vec<String> = Vec::new();
    for url in article.images.iter().chain(article.cover_image.iter()) {
        if !urls.contains(url) {
            urls.push(url.clone());
        }
    }

    let mut report = LocalizeReport::default();
    let downloadable: Vec<String> = urls
        .into_iter()
        .filter(|url| {
            let ok = Url::parse(url)
                .map(|u| matches!(u.scheme(), "http" | "https"))
                .unwrap_or(false);
            if !ok {
                report.skipped += 1;
            }
            ok
        })
        .collect();
    if downloadable.is_empty() {
        return Ok(report);
    }

    std::fs::create_dir_all(dir)
        .map_err(|e| Error::Network(format!("创建图片目录 {} 失败: {e}", dir.display())))?;

    let client = shared_client();

    let prefix = if link_prefix.is_empty() || link_prefix.ends_with('/') {
        link_prefix.to_string()
    } else {
        format!("{link_prefix}/")
    };
    let semaphore = Arc::new(tokio::sync::Semaphore::new(localize.concurrency.max(1)));
    let mut join_set = tokio::task::JoinSet::new();
    for (index, url) in downloadable.iter().enumerate() {
        let client = client.clone();
        let semaphore = semaphore.clone();
        let url = url.clone();
        let dir = dir.to_path_buf();
        let prefix = prefix.clone();
        let referer = article.source_url.clone();
        let accept_language = options.accept_language.clone();
        let user_agent = options.user_agent.clone();
        let timeout = localize.timeout;
        let max_bytes = localize.max_bytes;
        let skip_existing = localize.skip_existing;
        join_set.spawn(async move {
            let _permit = semaphore.acquire_owned().await.expect("semaphore open");
            let result = download_one(
                &client,
                &url,
                &dir,
                &prefix,
                referer.as_deref(),
                &accept_language,
                &user_agent,
                timeout,
                max_bytes,
                skip_existing,
            )
            .await;
            (index, url, result)
        });
    }

    // Collect in document order regardless of completion order.
    let mut results: Vec<Option<Result<LocalizedImage, String>>> =
        (0..downloadable.len()).map(|_| None).collect();
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok((index, _url, result)) => results[index] = Some(result),
            Err(e) => return Err(Error::Network(format!("图片下载任务失败: {e}"))),
        }
    }

    let mut replacements: HashMap<String, String> = HashMap::new();
    for (url, result) in downloadable.into_iter().zip(results) {
        match result.expect("every task reported") {
            Ok(image) => {
                report.total_bytes += image.bytes;
                replacements.insert(url, image.reference.clone());
                report.downloaded.push(image);
            }
            Err(e) => report.failed.push((url, e)),
        }
    }

    if !replacements.is_empty() {
        article.markdown = rewrite_markdown(&article.markdown, &replacements);
        for image in &mut article.images {
            if let Some(local) = replacements.get(image) {
                *image = local.clone();
            }
        }
        if let Some(cover) = &mut article.cover_image
            && let Some(local) = replacements.get(cover)
        {
            *cover = local.clone();
        }
    }
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
async fn download_one(
    client: &reqwest::Client,
    url: &str,
    dir: &Path,
    prefix: &str,
    referer: Option<&str>,
    accept_language: &str,
    user_agent: &str,
    timeout: Duration,
    max_bytes: usize,
    skip_existing: bool,
) -> Result<LocalizedImage, String> {
    let parsed = Url::parse(url).map_err(|e| e.to_string())?;
    let stem = file_stem(&parsed);
    let hash = url_hash(url);

    // When the URL carries a known image extension the final name is known
    // up front, so an existing file can be reused without a request.
    if skip_existing && let Some(ext) = url_extension(&parsed) {
        let name = format!("{stem}-{hash}.{ext}");
        let path = dir.join(&name);
        if let Ok(meta) = std::fs::metadata(&path)
            && meta.len() > 0
        {
            return Ok(LocalizedImage {
                url: url.to_string(),
                reference: format!("{prefix}{name}"),
                path,
                bytes: meta.len() as usize,
                reused: true,
            });
        }
    }

    let mut request = client
        .get(parsed.clone())
        .timeout(timeout)
        .header(reqwest::header::USER_AGENT, user_agent)
        .header(
            reqwest::header::ACCEPT,
            "image/avif,image/webp,image/png,image/jpeg,image/gif,image/svg+xml,*/*;q=0.8",
        )
        .header(reqwest::header::ACCEPT_LANGUAGE, accept_language);
    if let Some(referer) = referer {
        request = request.header(reqwest::header::REFERER, referer);
    }
    let mut response = request.send().await.map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();

    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if bytes.len() + chunk.len() > max_bytes {
            return Err(format!("图片超过 {max_bytes} 字节上限"));
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return Err("空响应".to_string());
    }

    // Trust the bytes over the URL and the header: CDNs happily serve WebP
    // from a .jpg URL, and anti-hotlink pages are HTML with a 200 status.
    let ext = sniff_extension(&bytes)
        .or_else(|| extension_for_content_type(&content_type))
        .or_else(|| url_extension(&parsed))
        .ok_or_else(|| format!("无法识别的图片格式（Content-Type: {content_type}）"))?;
    if content_type.starts_with("text/html") && sniff_extension(&bytes).is_none() {
        return Err("服务器返回了 HTML 而非图片（可能防盗链）".to_string());
    }

    let name = format!("{stem}-{hash}.{ext}");
    let path = dir.join(&name);
    if skip_existing
        && let Ok(meta) = std::fs::metadata(&path)
        && meta.len() > 0
    {
        return Ok(LocalizedImage {
            url: url.to_string(),
            reference: format!("{prefix}{name}"),
            path,
            bytes: meta.len() as usize,
            reused: true,
        });
    }
    // Write via a temp file so an interrupted run never leaves a truncated
    // image that a later skip_existing pass would mistake for complete.
    let tmp = dir.join(format!(".{name}.part"));
    std::fs::write(&tmp, &bytes).map_err(|e| format!("写图片失败: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("写图片失败: {e}"))?;

    Ok(LocalizedImage {
        url: url.to_string(),
        reference: format!("{prefix}{name}"),
        path,
        bytes: bytes.len(),
        reused: false,
    })
}

/// Rewrite `](url)` / `](url "title")` destinations and the front-matter
/// `cover: "url"` value. Exact-URL matching only, so the same URL mentioned
/// in prose or code is left alone.
fn rewrite_markdown(markdown: &str, replacements: &HashMap<String, String>) -> String {
    let mut out = markdown.to_string();
    for (url, local) in replacements {
        out = out.replace(&format!("]({url})"), &format!("]({local})"));
        out = out.replace(&format!("]({url} \""), &format!("]({local} \""));
        out = out.replace(&format!("]({url} '"), &format!("]({local} '"));
        out = out.replace(
            &format!("cover: {}", serde_json::to_string(url).unwrap_or_default()),
            &format!(
                "cover: {}",
                serde_json::to_string(local).unwrap_or_default()
            ),
        );
    }
    out
}

/// Sanitised file stem from the URL's last path segment.
fn file_stem(url: &Url) -> String {
    let segment = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or_default();
    let decoded = percent_decode(segment);
    let stem = decoded
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(&decoded);
    let mut cleaned: String = stem
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    while cleaned.contains("--") {
        cleaned = cleaned.replace("--", "-");
    }
    let cleaned = cleaned.trim_matches('-');
    let truncated: String = cleaned.chars().take(60).collect();
    if truncated.is_empty() {
        "image".to_string()
    } else {
        truncated
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(value) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(value);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// FNV-1a over the full URL: stable across runs, no extra dependency.
fn url_hash(url: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in url.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:08x}", hash as u32)
}

const IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "avif", "svg", "bmp", "ico", "tif", "tiff",
];

fn url_extension(url: &Url) -> Option<&'static str> {
    let segment = url.path_segments()?.next_back()?;
    let ext = segment.rsplit_once('.')?.1.to_ascii_lowercase();
    IMAGE_EXTENSIONS.iter().copied().find(|&known| known == ext)
}

fn extension_for_content_type(content_type: &str) -> Option<&'static str> {
    Some(match content_type {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/avif" => "avif",
        "image/svg+xml" => "svg",
        "image/bmp" | "image/x-ms-bmp" => "bmp",
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
        "image/tiff" => "tiff",
        _ => return None,
    })
}

/// Extension from magic bytes, when recognisable.
fn sniff_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" && &bytes[8..12] == b"avif" {
        Some("avif")
    } else if bytes.starts_with(b"BM") {
        Some("bmp")
    } else if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        Some("ico")
    } else if bytes.starts_with(&[0x49, 0x49, 0x2A, 0x00])
        || bytes.starts_with(&[0x4D, 0x4D, 0x00, 0x2A])
    {
        Some("tiff")
    } else {
        // SVG is text: optional BOM / XML declaration / comments, then <svg.
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
        let text = text.trim_start_matches('\u{feff}').trim_start();
        if text.starts_with("<svg") || (text.starts_with("<?xml") && text.contains("<svg")) {
            Some("svg")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stem_sanitises_and_decodes() {
        let url = Url::parse("https://cdn.example.com/a/%E5%9B%BE%20片 (1).png?w=800").unwrap();
        assert_eq!(file_stem(&url), "图-片-1");
        let url = Url::parse("https://cdn.example.com/").unwrap();
        assert_eq!(file_stem(&url), "image");
    }

    #[test]
    fn hash_is_stable_and_distinct() {
        assert_eq!(
            url_hash("https://a.example.com/x.png"),
            url_hash("https://a.example.com/x.png")
        );
        assert_ne!(
            url_hash("https://a.example.com/x.png"),
            url_hash("https://a.example.com/y.png")
        );
    }

    #[test]
    fn sniff_recognises_formats() {
        assert_eq!(
            sniff_extension(&[0x89, b'P', b'N', b'G', 13, 10, 26, 10]),
            Some("png")
        );
        assert_eq!(sniff_extension(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(sniff_extension(b"RIFF....WEBPVP8 "), Some("webp"));
        assert_eq!(
            sniff_extension(b"<?xml version=\"1.0\"?><svg xmlns=...>"),
            Some("svg")
        );
        assert_eq!(
            sniff_extension(b"<html><body>hotlink denied</body></html>"),
            None
        );
    }

    #[test]
    fn rewrite_only_touches_destinations_and_cover() {
        let mut replacements = HashMap::new();
        replacements.insert(
            "https://cdn.example.com/a.png".to_string(),
            "post.assets/a-12345678.png".to_string(),
        );
        let md = "---\ncover: \"https://cdn.example.com/a.png\"\n---\n\n\
                  ![图](https://cdn.example.com/a.png) \
                  [![](https://cdn.example.com/a.png \"标题\")](https://example.com) \
                  正文里提到 https://cdn.example.com/a.png 不改。";
        let out = rewrite_markdown(md, &replacements);
        assert!(out.contains("cover: \"post.assets/a-12345678.png\""));
        assert!(out.contains("![图](post.assets/a-12345678.png)"));
        assert!(out.contains("![](post.assets/a-12345678.png \"标题\")"));
        assert!(out.contains("正文里提到 https://cdn.example.com/a.png 不改。"));
    }
}
