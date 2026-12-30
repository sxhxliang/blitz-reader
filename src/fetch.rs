//! Live-page fetching.
//!
//! The document itself is downloaded with reqwest (timeout, size cap,
//! charset sniffing — Blitz's own loader decodes UTF-8 lossily, which turns
//! GBK pages into mojibake). Sub-resources go through a restricted
//! [`NetProvider`]: only stylesheets are fetched, with their own timeout and
//! size cap. Images, fonts and iframes are refused immediately — extraction
//! needs their URLs and attributes, not their bytes, and refusing them keeps
//! a page with 200 images from costing 200 requests.

use std::sync::Arc;
use std::time::{Duration, Instant};

use blitz_html::HtmlDocument;
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use url::Url;

use crate::{
    Article, Error, Options, document_config, finish, log_timing, resolve_catching_panics,
};

const MAX_CSS_BYTES: usize = 3 * 1024 * 1024;

/// Process-wide HTTP client: connection pooling is the whole point.
/// Building a client per extraction throws away keep-alive, so sequential
/// crawling paid a fresh TCP+TLS handshake (through a proxy, ~450ms) for
/// every page — measured 427s vs Lightpanda's 281s for 940 pages, purely
/// from connection churn. The cookie jar is therefore process-wide too,
/// like a browser session; per-request timeout/UA still come from
/// [`Options`].
pub(crate) fn shared_client() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .cookie_store(true)
                .build()
                .expect("reqwest client with rustls should build")
        })
        .clone()
}

/// Download `url` and extract its article. Must be called inside a Tokio
/// runtime (the stylesheet provider spawns tasks).
pub async fn extract_url(url: &str, options: &Options) -> Result<Article, Error> {
    // WAF challenge pages (Juejin "Please wait…", WeChat 环境异常,
    // Cloudflare interstitials) are often intermittent per-IP: the same
    // URL may serve the article seconds later, and any cookie the
    // challenge set rides along in the shared jar. Retry twice with
    // backoff before giving the caller a placeholder.
    let mut attempt = 0;
    loop {
        let result = extract_url_once(url, options).await;
        let challenged = match &result {
            Ok(article) => looks_like_challenge(&article.markdown),
            Err(Error::NoContent) => true,
            Err(_) => false,
        };
        if !challenged || attempt >= 2 {
            return result;
        }
        attempt += 1;
        tokio::time::sleep(Duration::from_secs(2 * attempt)).await;
    }
}

fn looks_like_challenge(markdown: &str) -> bool {
    markdown.chars().count() < 2000
        && [
            "Please wait",
            "环境异常",
            "完成验证后即可继续访问",
            "Just a moment",
            "Checking your browser",
            "Verify you are human",
        ]
        .iter()
        .any(|marker| markdown.contains(marker))
}

async fn extract_url_once(url: &str, options: &Options) -> Result<Article, Error> {
    let parsed = Url::parse(url).map_err(|_| Error::InvalidUrl(url.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Error::InvalidUrl(url.to_string()));
    }

    let client = shared_client();

    // Follow <meta http-equiv="refresh"> redirects (common on static blogs)
    // in addition to HTTP redirects, which reqwest already handles.
    let download_started = Instant::now();
    let mut current = parsed.clone();
    let mut refresh_hops = 0;
    let (html, final_url) = loop {
        let mut response = client
            .get(current.clone())
            .timeout(options.timeout)
            .header(reqwest::header::USER_AGENT, &options.user_agent)
            .header(
                reqwest::header::ACCEPT,
                "text/html,application/xhtml+xml;q=0.9,*/*;q=0.8",
            )
            .header(reqwest::header::ACCEPT_LANGUAGE, &options.accept_language)
            // Navigation headers a real browser sends; their absence is
            // an easy bot signal for WAFs (Juejin/ByteDance, Cloudflare).
            .header("sec-fetch-dest", "document")
            .header("sec-fetch-mode", "navigate")
            .header("sec-fetch-site", "none")
            .header("sec-fetch-user", "?1")
            .header("upgrade-insecure-requests", "1")
            .send()
            .await
            .map_err(|e| Error::Network(e.to_string()))?;

        let final_url = response.url().clone();
        if !response.status().is_success() {
            return Err(Error::Http {
                status: response.status().as_u16(),
                url: final_url.to_string(),
            });
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let mime = content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !mime.is_empty()
            && !matches!(
                mime.as_str(),
                "text/html"
                    | "application/xhtml+xml"
                    | "text/plain"
                    | "application/xml"
                    | "text/xml"
            )
        {
            return Err(Error::NotHtml {
                content_type,
                url: final_url.to_string(),
            });
        }

        let mut bytes: Vec<u8> = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| Error::Network(e.to_string()))?
        {
            if bytes.len() + chunk.len() > options.max_bytes {
                return Err(Error::TooLarge {
                    limit: options.max_bytes,
                    url: final_url.to_string(),
                });
            }
            bytes.extend_from_slice(&chunk);
        }
        let html = decode_html(&bytes, &content_type);
        match meta_refresh_target(&html, &final_url) {
            Some(target) if target != final_url && refresh_hops < 3 => {
                refresh_hops += 1;
                current = target;
                continue;
            }
            _ => break (html, final_url),
        }
    };

    log_timing("download", download_started.elapsed());
    if let Some(article) =
        crate::sites::try_extract(&html, Some(final_url.as_str()), options)
    {
        return Ok(article);
    }
    let base = options
        .base_url
        .as_deref()
        .and_then(|u| Url::parse(u).ok())
        .unwrap_or_else(|| final_url.clone());

    #[cfg(feature = "js")]
    if options.javascript == crate::JsMode::Always {
        return crate::js::extract_downloaded_js(&html, &base, &final_url, options, &client).await;
    }
    #[cfg(feature = "js")]
    if options.javascript == crate::JsMode::Auto && crate::looks_like_csr_shell(&html) {
        return crate::js::extract_downloaded_js(&html, &base, &final_url, options, &client).await;
    }
    let article = extract_downloaded_no_js(&html, &base, &final_url, options, client.clone()).await;
    #[cfg(feature = "js")]
    if options.javascript == crate::JsMode::Auto
        && article.as_ref().map_or(true, |a| a.text_length < 200)
        && let Ok(js_article) =
            crate::js::extract_downloaded_js(&html, &base, &final_url, options, &client).await
        && article
            .as_ref()
            .map_or(true, |a| js_article.text_length > a.text_length)
    {
        return Ok(js_article);
    }
    article
}

async fn extract_downloaded_no_js(
    html: &str,
    base: &Url,
    final_url: &Url,
    options: &Options,
    client: reqwest::Client,
) -> Result<Article, Error> {
    let base = base.clone();
    let provider: Arc<dyn NetProvider> = Arc::new(StylesheetOnlyProvider {
        client,
        user_agent: options.user_agent.clone(),
        timeout: options.stylesheet_timeout,
    });
    let config = document_config(options, Some(&base), Some(provider));
    let parse_started = Instant::now();
    let mut doc = HtmlDocument::from_markup(html, config).into_inner();
    log_timing("parse", parse_started.elapsed());
    let resolve_started = Instant::now();

    // Resolve style/layout, waiting for render-blocking stylesheets. If a
    // stylesheet hangs, its provider-side timeout fails the request, which
    // clears the pending flag and lets resolution proceed without it.
    let deadline = Instant::now() + options.stylesheet_timeout + Duration::from_secs(2);
    let mut resolved;
    let mut iterations = 0;
    loop {
        iterations += 1;
        let iteration_started = Instant::now();
        resolved = resolve_catching_panics(&mut doc);
        log_timing(
            &format!("resolve iteration {iterations}"),
            iteration_started.elapsed(),
        );
        if !resolved || !doc.has_pending_critical_resources() || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    if resolved {
        let final_started = Instant::now();
        resolve_catching_panics(&mut doc);
        log_timing("resolve final", final_started.elapsed());
    } else {
        // Layout panicked with the page's full CSS. Reparse without external
        // stylesheets (inline <style> still applies) and try again; if that
        // also panics, extract from the DOM as-is.
        let config = document_config(options, Some(&base), None);
        doc = HtmlDocument::from_markup(html, config).into_inner();
        resolve_catching_panics(&mut doc);
    }

    log_timing("resolve+css-wait", resolve_started.elapsed());
    finish(&doc, Some(base), options, Some(final_url.to_string()))
}

/// Target of a `<meta http-equiv="refresh" content="0; url=...">`, if any.
/// Only immediate refreshes (delay <= 1s) count as redirects.
fn meta_refresh_target(html: &str, base: &Url) -> Option<Url> {
    // ASCII lower-casing preserves byte offsets, so positions found in the
    // lower-cased copy slice the original (case-preserved) HTML correctly.
    let lower = html.to_ascii_lowercase();
    let head_len = lower.len().min(8192);
    let pos = lower[..head_len].find("http-equiv")?;
    if !lower[pos..(pos + 64).min(head_len)].contains("refresh") {
        return None;
    }
    let content_pos = lower[pos..head_len].find("content")? + pos;
    let rest = &html[content_pos..];
    let quote = rest.find(['"', '\''])?;
    let rest = &rest[quote + 1..];
    let end = rest.find(['"', '\''])?;
    let content = &rest[..end];
    let (delay, target) = content.split_once(';')?;
    if delay.trim().parse::<f32>().unwrap_or(99.0) > 1.0 {
        return None;
    }
    let target = target.trim();
    let target = target
        .get(..4)
        .filter(|prefix| prefix.eq_ignore_ascii_case("url="))
        .map(|_| target[4..].trim().trim_matches(['"', '\'']))?;
    base.join(target).ok()
}

/// Decode HTML bytes honouring BOM, the `Content-Type` charset and a
/// `<meta charset>` prescan — in that order, like a browser.
pub fn decode_html(bytes: &[u8], content_type: &str) -> String {
    if let Some((encoding, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        let (text, _, _) = encoding.decode(&bytes[bom_len..]);
        return text.into_owned();
    }
    let charset = charset_from_content_type(content_type)
        .or_else(|| charset_from_meta(bytes))
        .unwrap_or_else(|| "utf-8".to_string());
    let encoding =
        encoding_rs::Encoding::for_label(charset.as_bytes()).unwrap_or(encoding_rs::UTF_8);
    let (text, _, _) = encoding.decode(bytes);
    text.into_owned()
}

fn charset_from_content_type(content_type: &str) -> Option<String> {
    for part in content_type.split(';').skip(1) {
        let part = part.trim();
        if let Some(value) = part.to_ascii_lowercase().strip_prefix("charset=") {
            let value = value.trim().trim_matches('"').trim_matches('\'');
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn charset_from_meta(bytes: &[u8]) -> Option<String> {
    // Prescan the first 2 KiB for `charset=...` inside a meta tag.
    let head = &bytes[..bytes.len().min(2048)];
    let head = String::from_utf8_lossy(head).to_ascii_lowercase();
    let mut search = head.as_str();
    while let Some(pos) = search.find("charset") {
        let rest = &search[pos + "charset".len()..];
        let rest = rest.trim_start();
        if let Some(rest) = rest.strip_prefix('=') {
            let value: String = rest
                .trim_start()
                .trim_start_matches(['"', '\''])
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                .collect();
            if !value.is_empty() {
                return Some(value);
            }
        }
        search = &search[pos + "charset".len()..];
    }
    None
}

/// NetProvider that only serves stylesheets. Blitz marks stylesheet requests
/// with `Accept: text/css,...` and image requests with `Accept: image/...`;
/// everything else (fonts, iframes, media) is refused.
pub(crate) struct StylesheetOnlyProvider {
    client: reqwest::Client,
    user_agent: String,
    timeout: Duration,
}

#[cfg(feature = "js")]
pub(crate) fn stylesheet_provider(
    client: reqwest::Client,
    options: &Options,
) -> Arc<dyn NetProvider> {
    Arc::new(StylesheetOnlyProvider {
        client,
        user_agent: options.user_agent.clone(),
        timeout: options.stylesheet_timeout,
    })
}

impl NetProvider for StylesheetOnlyProvider {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let accept = request
            .headers
            .get("accept")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let url = request.url.clone();
        if !accept.contains("text/css") {
            handler.error(
                url.to_string(),
                "sub-resource skipped by blitz-reader".into(),
            );
            return;
        }
        if url.scheme() == "data" {
            // Inline data: stylesheets (the Blitz browser's net provider
            // serves these too); no network involved.
            match decode_data_url(url.as_str()) {
                Some(bytes) if bytes.len() <= MAX_CSS_BYTES => {
                    handler.bytes(url.to_string(), Bytes::from(bytes))
                }
                _ => handler.error(url.to_string(), "invalid data: stylesheet".into()),
            }
            return;
        }
        if !matches!(url.scheme(), "http" | "https") {
            handler.error(
                url.to_string(),
                "sub-resource skipped by blitz-reader".into(),
            );
            return;
        }
        let client = self.client.clone();
        let user_agent = self.user_agent.clone();
        let timeout = self.timeout;
        tokio::spawn(async move {
            let fetch_started = Instant::now();
            let result = tokio::time::timeout(timeout, async {
                let mut response = client
                    .get(url.clone())
                    .header(reqwest::header::ACCEPT, "text/css,*/*;q=0.1")
                    .header(reqwest::header::USER_AGENT, &user_agent)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !response.status().is_success() {
                    return Err(format!("HTTP {}", response.status().as_u16()));
                }
                let final_url = response.url().to_string();
                let mut bytes: Vec<u8> = Vec::new();
                while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
                    if bytes.len() + chunk.len() > MAX_CSS_BYTES {
                        return Err("stylesheet too large".to_string());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok::<(String, Bytes), String>((final_url, Bytes::from(bytes)))
            })
            .await;
            log_timing(&format!("stylesheet fetch {url}"), fetch_started.elapsed());
            match result {
                Ok(Ok((final_url, bytes))) => handler.bytes(final_url, bytes),
                Ok(Err(e)) => handler.error(url.to_string(), e),
                Err(_) => handler.error(url.to_string(), "stylesheet fetch timed out".into()),
            }
        });
    }
}

/// Decode a `data:` URL (percent-encoded or base64). Used for inline
/// stylesheets; returns `None` on malformed input.
fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if meta.to_ascii_lowercase().ends_with(";base64") {
        base64_decode(data.trim())
    } else {
        let bytes = data.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%'
                && i + 2 < bytes.len()
                && let Ok(value) = u8::from_str_radix(&data[i + 1..i + 3], 16)
            {
                out.push(value);
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        Some(out)
    }
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut table = [255u8; 256];
    for (i, c) in b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
        .iter()
        .enumerate()
    {
        table[*c as usize] = i as u8;
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for &byte in input.as_bytes() {
        if byte == b'=' {
            break;
        }
        if byte.is_ascii_whitespace() {
            continue;
        }
        let value = table[byte as usize];
        if value == 255 {
            return None;
        }
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::decode_data_url;

    #[test]
    fn decodes_data_urls() {
        assert_eq!(
            decode_data_url("data:text/css,body%7Bcolor%3Ared%7D").unwrap(),
            b"body{color:red}"
        );
        assert_eq!(
            decode_data_url("data:text/css;base64,Ym9keXtjb2xvcjpyZWR9").unwrap(),
            b"body{color:red}"
        );
        assert!(decode_data_url("data:text/css;base64,!!!").is_none());
        assert!(decode_data_url("https://example.com/x.css").is_none());
    }
}
