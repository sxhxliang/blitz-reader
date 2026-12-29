//! Article metadata: OpenGraph / Twitter cards / plain meta tags, JSON-LD,
//! and a few in-page fallbacks (`<h1>`, `<time>`, `rel="author"`).

use blitz_dom::NodeId;

use crate::dom::{Ctx, collapse_ws};

#[derive(Debug, Default, Clone)]
pub struct Metadata {
    pub title: Option<String>,
    pub byline: Option<String>,
    pub excerpt: Option<String>,
    pub site_name: Option<String>,
    pub lang: Option<String>,
    pub published_at: Option<String>,
    pub canonical_url: Option<String>,
    pub tags: Vec<String>,
    pub cover_image: Option<String>,
}

fn clean(s: &str) -> Option<String> {
    let s = collapse_ws(s);
    if s.is_empty() { None } else { Some(s) }
}

pub fn extract(ctx: &Ctx<'_>, body: NodeId) -> Metadata {
    let root = ctx.doc.root_node().id;
    let mut meta = Metadata::default();

    // <meta name/property/itemprop="..." content="...">
    let mut by_key: Vec<(String, String)> = Vec::new();
    for id in ctx.find_all(root, "meta") {
        let key = ctx
            .attr(id, "property")
            .or_else(|| ctx.attr(id, "name"))
            .or_else(|| ctx.attr(id, "itemprop"));
        if let (Some(key), Some(content)) = (key, ctx.attr(id, "content")) {
            by_key.push((key.to_ascii_lowercase(), content));
        }
    }
    let get = |keys: &[&str]| -> Option<String> {
        for key in keys {
            if let Some((_, v)) = by_key.iter().find(|(k, _)| k == key)
                && let Some(v) = clean(v)
            {
                return Some(v);
            }
        }
        None
    };

    meta.title = get(&["og:title", "twitter:title", "headline"]);
    meta.excerpt = get(&[
        "og:description",
        "twitter:description",
        "description",
        "abstract",
    ]);
    meta.byline = get(&[
        "author",
        "article:author",
        "og:article:author",
        "byline",
        "creator",
    ]);
    meta.site_name = get(&["og:site_name", "application-name", "publisher"]);
    meta.published_at = get(&[
        "article:published_time",
        "og:article:published_time",
        "datepublished",
        "publishdate",
        "pubdate",
        "date",
        "dc.date",
    ]);
    meta.cover_image =
        get(&["og:image", "twitter:image", "image"]).and_then(|src| ctx.resolve_url(&src));
    if let Some(keywords) = get(&["keywords", "article:tag"]) {
        meta.tags = keywords
            .split([',', '，', ';', '；'])
            .filter_map(clean)
            .take(10)
            .collect();
    }
    // Repeated article:tag entries.
    for (k, v) in &by_key {
        if k == "article:tag"
            && let Some(v) = clean(v)
            && !meta.tags.contains(&v)
        {
            meta.tags.push(v);
        }
    }

    // JSON-LD fills gaps (and is often the only place the author/date live).
    for id in ctx.find_all(root, "script") {
        if ctx.attr(id, "type").as_deref() != Some("application/ld+json") {
            continue;
        }
        let text = ctx.text_of(id);
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            fill_from_json_ld(&value, &mut meta);
        }
    }

    // <link rel="canonical">
    for id in ctx.find_all(root, "link") {
        let rel = ctx.attr(id, "rel").unwrap_or_default().to_ascii_lowercase();
        if rel.split_whitespace().any(|r| r == "canonical")
            && let Some(href) = ctx.attr(id, "href")
        {
            meta.canonical_url = ctx.resolve_url(&href);
        }
    }

    // <html lang="...">
    if let Some(html) = ctx.find_first(root, "html") {
        meta.lang = ctx.attr(html, "lang").and_then(|l| clean(&l));
    }

    // <title>, with a trailing " - Site Name" / " | Site Name" trimmed when
    // the site name is known or the suffix is short.
    if meta.title.is_none()
        && let Some(title_node) = ctx.find_first(root, "title")
    {
        let raw = collapse_ws(&ctx.text_of(title_node));
        meta.title = Some(trim_site_suffix(&raw, meta.site_name.as_deref()));
    }

    // og:title often carries the site suffix too ("... - Wikipedia").
    if let Some(mut title) = meta.title.take() {
        // "<table> element - HTML | MDN" needs two passes.
        for _ in 0..3 {
            let trimmed = trim_site_suffix(&title, meta.site_name.as_deref());
            if trimmed == title {
                break;
            }
            title = trimmed;
        }
        meta.title = Some(title);
    }

    // In-page fallbacks.
    if meta.title.is_none()
        && let Some(h1) = ctx.find_first(body, "h1")
    {
        meta.title = clean(&ctx.text_of(h1));
    }
    if meta.byline.is_none() {
        meta.byline = find_byline(ctx, body);
    }
    if meta.published_at.is_none() {
        for id in ctx.find_all(body, "time") {
            if let Some(dt) = ctx.attr(id, "datetime")
                && let Some(dt) = clean(&dt)
            {
                meta.published_at = Some(dt);
                break;
            }
        }
    }
    if let Some(byline) = meta.byline.take() {
        meta.byline = Some(clean_byline(&byline));
    }
    meta
}

/// "Feb. 20, 2025 · The Rust Release Team" -> "The Rust Release Team".
fn clean_byline(byline: &str) -> String {
    if let Some((head, tail)) = byline.split_once('·') {
        let head = head.trim();
        let looks_like_date = head.chars().filter(|c| c.is_ascii_digit()).count() >= 4;
        if looks_like_date && !tail.trim().is_empty() {
            return tail.trim().to_string();
        }
    }
    byline.to_string()
}

fn trim_site_suffix(title: &str, site_name: Option<&str>) -> String {
    for sep in [" | ", " - ", " – ", " — ", " · ", " :: ", "_"] {
        if let Some((head, tail)) = title.rsplit_once(sep) {
            let tail = tail.trim();
            let matches_site = site_name.is_some_and(|s| {
                tail.eq_ignore_ascii_case(s)
                    || s.to_ascii_lowercase()
                        .starts_with(&tail.to_ascii_lowercase())
                    || tail
                        .to_ascii_lowercase()
                        .starts_with(&s.to_ascii_lowercase())
            });
            if matches_site
                || (head.chars().count() >= 4
                    && tail.chars().count() <= 20
                    && head.chars().count() > tail.chars().count())
            {
                return head.trim().to_string();
            }
        }
    }
    title.to_string()
}

fn find_byline(ctx: &Ctx<'_>, body: NodeId) -> Option<String> {
    let mut found = None;
    ctx.walk(body, &mut |ctx, id| {
        if found.is_some() {
            return false;
        }
        let rel = ctx.attr(id, "rel").unwrap_or_default();
        let class_id = ctx.class_id(id);
        let looks_like_author = rel.split_whitespace().any(|r| r == "author")
            || crate::score::tokens(&class_id)
                .iter()
                .any(|t| t == "author" || t == "byline" || t == "writer");
        if looks_like_author
            && ctx.is_element(id)
            && let Some(text) = clean(&ctx.text_of(id))
        {
            // A byline is a name, not a paragraph.
            if text.chars().count() <= 60 {
                found = Some(
                    text.trim_start_matches("By ")
                        .trim_start_matches("by ")
                        .trim_start_matches("作者：")
                        .trim_start_matches("作者:")
                        .trim()
                        .to_string(),
                );
                return false;
            }
        }
        true
    });
    found
}

fn json_str(value: &serde_json::Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = value.get(key).and_then(|v| v.as_str())
            && let Some(s) = clean(s)
        {
            return Some(s);
        }
    }
    None
}

fn fill_from_json_ld(value: &serde_json::Value, meta: &mut Metadata) {
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                fill_from_json_ld(item, meta);
            }
        }
        serde_json::Value::Object(_) => {
            if let Some(graph) = value.get("@graph") {
                fill_from_json_ld(graph, meta);
            }
            let kind = json_str(value, &["@type"]).unwrap_or_default();
            let is_article = matches!(
                kind.as_str(),
                "Article"
                    | "NewsArticle"
                    | "BlogPosting"
                    | "TechArticle"
                    | "ScholarlyArticle"
                    | "Report"
                    | "WebPage"
            );
            if !is_article && meta.title.is_some() {
                return;
            }
            if meta.title.is_none() {
                meta.title = json_str(value, &["headline", "name"]);
            }
            if meta.excerpt.is_none() {
                meta.excerpt = json_str(value, &["description", "abstract"]);
            }
            if meta.published_at.is_none() {
                meta.published_at = json_str(value, &["datePublished", "dateCreated"]);
            }
            if meta.byline.is_none() {
                meta.byline = match value.get("author") {
                    Some(serde_json::Value::String(s)) => clean(s),
                    Some(serde_json::Value::Object(_)) => json_str(&value["author"], &["name"]),
                    Some(serde_json::Value::Array(authors)) => {
                        let names: Vec<String> = authors
                            .iter()
                            .filter_map(|a| match a {
                                serde_json::Value::String(s) => clean(s),
                                _ => json_str(a, &["name"]),
                            })
                            .collect();
                        if names.is_empty() {
                            None
                        } else {
                            Some(names.join(", "))
                        }
                    }
                    _ => None,
                };
            }
            if meta.site_name.is_none()
                && let Some(publisher) = value.get("publisher")
            {
                meta.site_name = json_str(publisher, &["name"]);
            }
            if meta.tags.is_empty()
                && let Some(keywords) = json_str(value, &["keywords"])
            {
                meta.tags = keywords
                    .split([',', '，'])
                    .filter_map(clean)
                    .take(10)
                    .collect();
            }
        }
        _ => {}
    }
}
