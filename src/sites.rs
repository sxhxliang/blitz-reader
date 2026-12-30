//! Site-specific extractors for pages whose article body never reaches
//! the DOM (CSR shells with the content embedded as JSON state).
//!
//! Xiaohongshu / RedNote note pages are the motivating case: the DOM is
//! an empty Vue shell, hydration needs the full app bundle, but the note
//! (title, desc, images, author) ships in `window.__INITIAL_STATE__`.
//! Share links (`xhslink.com/o/…`) redirect to
//! `/discovery/item/<id>?…&xsec_token=…`; without the token the platform
//! serves a 404 page instead, which simply won't match here.

use serde_json::Value;

use crate::metadata::Metadata;
use crate::{Article, Options, front_matter};

/// Try site-specific extraction. Returns `None` when no extractor
/// recognises the page, so the generic pipeline runs as usual.
pub(crate) fn try_extract(
    html: &str,
    source_url: Option<&str>,
    options: &Options,
) -> Option<Article> {
    xiaohongshu(html, source_url, options)
}

fn xiaohongshu(html: &str, source_url: Option<&str>, options: &Options) -> Option<Article> {
    if !html.contains("noteDetailMap") {
        return None;
    }
    let state = initial_state(html)?;
    let map = state
        .get("note")?
        .get("noteDetailMap")?
        .as_object()?;
    // The map holds the viewed note (usually the only entry).
    let note = map
        .values()
        .filter_map(|entry| entry.get("note"))
        .find(|note| note.get("desc").and_then(Value::as_str).is_some())?;

    let text = |key: &str| {
        note.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let title = text("title");
    let desc = text("desc")?;
    let byline = note
        .get("user")
        .and_then(|u| u.get("nickname"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let published_at = note
        .get("time")
        .and_then(Value::as_i64)
        .and_then(|ms| chrono_like_rfc3339(ms / 1000));
    let tags: Vec<String> = note
        .get("tagList")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|t| t.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let mut images: Vec<String> = Vec::new();
    if let Some(list) = note.get("imageList").and_then(Value::as_array) {
        for image in list {
            let url = ["urlDefault", "urlPre", "url"]
                .iter()
                .filter_map(|k| image.get(k).and_then(Value::as_str))
                .find(|u| u.starts_with("http"));
            if let Some(url) = url {
                images.push(url.to_string());
            }
        }
    }

    let mut body = String::new();
    if options.include_title_heading
        && let Some(title) = &title
    {
        body.push_str(&format!("# {title}\n\n"));
    }
    for image in &images {
        body.push_str(&format!("![]({image})\n\n"));
    }
    // desc is plain text with \n paragraph breaks; keep them as-is,
    // dropping stray tabs the app editor leaves behind.
    let desc = desc.replace('\t', "");
    body.push_str(desc.trim());
    body.push('\n');

    // Share URLs carry the xsec_token credential; never persist it.
    let clean_url = source_url.map(|u| u.split(['?', '#']).next().unwrap_or(u).to_string());
    let source_url = clean_url.as_deref();
    let text_length = desc.chars().filter(|c| !c.is_whitespace()).count();
    let meta = Metadata {
        title: title.clone(),
        byline: byline.clone(),
        excerpt: Some(desc.chars().take(200).collect()),
        site_name: Some("小红书".to_string()),
        lang: Some("zh".to_string()),
        published_at: published_at.clone(),
        canonical_url: source_url.map(str::to_string),
        tags: tags.clone(),
        cover_image: images.first().cloned(),
    };
    let markdown = if options.front_matter {
        format!("{}{}", front_matter(&meta, source_url), body)
    } else {
        body
    };
    Some(Article {
        title,
        byline,
        excerpt: meta.excerpt,
        site_name: meta.site_name,
        lang: meta.lang,
        published_at,
        source_url: source_url.map(str::to_string),
        canonical_url: meta.canonical_url,
        tags,
        cover_image: meta.cover_image,
        markdown,
        text_length,
        images,
        links: Vec::new(),
    })
}

/// Extract and parse `window.__INITIAL_STATE__ = {…}`. The value is a JS
/// object literal: JSON plus bare `undefined` tokens.
fn initial_state(html: &str) -> Option<Value> {
    let start = html.find("__INITIAL_STATE__")?;
    let rest = &html[start..];
    let brace = rest.find('{')?;
    let json = balanced_object(&rest[brace..])?;
    // `undefined` only appears as a bare value in this state blob;
    // a literal occurrence inside a note's text would be quoted.
    let json = json
        .replace(":undefined", ":null")
        .replace("[undefined", "[null")
        // The app state also embeds empty JS collections verbatim.
        .replace("new Set([])", "[]")
        .replace("new Map([])", "[]");
    serde_json::from_str(&json).ok()
}

/// The `{…}` prefix of `s`, respecting strings and escapes.
fn balanced_object(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(s[..=i].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

/// Unix seconds → RFC 3339 UTC, without pulling in a date crate.
fn chrono_like_rfc3339(secs: i64) -> Option<String> {
    if secs <= 0 {
        return None;
    }
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    Some(format!(
        "{year:04}-{month:02}-{d:02}T{h:02}:{m:02}:{s:02}Z"
    ))
}
