//! Extract the main article content of a web page and convert it to Markdown.
//!
//! The page is parsed, styled and laid out by [Blitz](https://github.com/DioxusLabs/blitz)
//! (`blitz-dom` + `blitz-html`, no renderer and no window), so extraction can
//! use signals a plain HTML parser does not have:
//!
//! * computed `display` / `visibility` / `opacity` — hidden subtrees are
//!   dropped even when the hiding rule lives in an external stylesheet;
//! * laid-out geometry — a 180px column scores as a sidebar whatever its
//!   class name is, a 700px column scores as an article.
//!
//! On top of that sits a Readability-style scoring pass (text blocks vote for
//! their ancestors, link density and boilerplate class names penalise) and a
//! DOM-to-Markdown converter covering headings, nested/task lists,
//! blockquotes, fenced code with language, GFM tables with
//! colspan/rowspan/alignment, figures, lazy-loaded and responsive images,
//! linked images, video/audio/iframe embeds and KaTeX/MathJax math.
//!
//! # Example
//!
//! ```no_run
//! let article = blitz_reader::extract_html(
//!     "<html><body><nav>menu</nav><article><h1>Hi</h1><p>...</p></article></body></html>",
//!     &blitz_reader::Options::default(),
//! )?;
//! println!("{}", article.markdown);
//! # Ok::<(), blitz_reader::Error>(())
//! ```
//!
//! With the default `fetch` feature, [`extract_url`] downloads the page (and
//! its stylesheets, so external CSS participates in visibility decisions)
//! before extracting, and [`localize_images`] downloads the article's images
//! and rewrites the Markdown to local paths. With the optional `js`
//! feature, page JavaScript can also be executed before extraction
//! ([`JsMode`]): client-side-rendered articles then extract like
//! server-rendered ones. It is off by default — it runs untrusted code.

mod dom;
mod markdown;
mod metadata;
mod score;
mod sites;

#[cfg(feature = "fetch")]
pub(crate) mod fetch;
#[cfg(feature = "fetch")]
pub use fetch::{decode_html, extract_url};
#[cfg(feature = "fetch")]
mod images;
#[cfg(feature = "js")]
mod js;
#[cfg(feature = "fetch")]
pub use images::{LocalizeOptions, LocalizeReport, LocalizedImage, localize_images};

use std::fmt;
use std::time::Duration;

use blitz_dom::{DocumentConfig, StyleThreading};
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};
use url::Url;

use dom::Ctx;

/// Whether page JavaScript runs before extraction (`js` feature).
/// Without the feature, `Auto`/`Always` behave as `Never`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JsMode {
    /// Never execute scripts (default). SSR pages extract fully;
    /// CSR shells extract as placeholders.
    #[default]
    Never,
    /// Extract without JS first; if the body is almost empty
    /// (< 200 chars), re-extract with JS and keep the longer result.
    /// SSR pages pay nothing, CSR pages get rendered.
    Auto,
    /// Always execute scripts first. Slower, and on SSR pages scripts
    /// can also *remove* content (measured on react.dev), so `Auto`
    /// is usually the better choice.
    Always,
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Base URL for resolving relative links/images. For [`extract_url`] this
    /// defaults to the final URL after redirects; a `<base href>` in the page
    /// overrides it either way.
    pub base_url: Option<String>,
    /// Viewport used for style resolution and layout. Media queries and
    /// geometry-based scoring see this size; 1280x900 is a desktop article.
    pub viewport: (u32, u32),
    /// Prepend YAML front matter (title/author/date/source/tags/...).
    pub front_matter: bool,
    /// Prepend `# title` when the article body does not already start with it.
    pub include_title_heading: bool,
    /// Network timeout for the page itself (`fetch` feature).
    pub timeout: Duration,
    /// How long to wait for external stylesheets before extracting with
    /// whatever has arrived (`fetch` feature).
    pub stylesheet_timeout: Duration,
    /// Maximum page size in bytes (`fetch` feature).
    pub max_bytes: usize,
    pub user_agent: String,
    pub accept_language: String,
    /// Load real system fonts for text shaping during layout. Extraction
    /// only needs box widths and computed visibility, and shaping every
    /// text run with real font fallback is by far the most expensive part
    /// of resolution (measured 10-35x slower), so this defaults to off:
    /// layout then uses no glyph metrics, which did not change extraction
    /// output on any tested page. Turn it on if a page's geometry scoring
    /// looks wrong (shrink-to-fit boxes sized by text are the risk).
    pub system_fonts: bool,
    /// Execute page JavaScript before extraction (`js` feature).
    pub javascript: JsMode,
    /// Wall-clock budget for script execution + timer pumping (`js`
    /// feature). Synchronous runaway loops are cut earlier by a loop
    /// iteration limit; this bounds the whole JS phase.
    pub js_timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            base_url: None,
            viewport: (1280, 900),
            front_matter: false,
            include_title_heading: true,
            timeout: Duration::from_secs(30),
            stylesheet_timeout: Duration::from_secs(6),
            max_bytes: 10 * 1024 * 1024,
            user_agent: "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0"
                .to_string(),
            accept_language: "zh-CN,zh;q=0.9,en;q=0.8".to_string(),
            system_fonts: false,
            javascript: JsMode::Never,
            js_timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Article {
    pub title: Option<String>,
    pub byline: Option<String>,
    pub excerpt: Option<String>,
    pub site_name: Option<String>,
    pub lang: Option<String>,
    pub published_at: Option<String>,
    /// The URL the page was fetched from (after redirects), if known.
    pub source_url: Option<String>,
    pub canonical_url: Option<String>,
    pub tags: Vec<String>,
    pub cover_image: Option<String>,
    /// The converted Markdown document.
    pub markdown: String,
    /// Character count of the extracted body text (front matter excluded).
    pub text_length: usize,
    /// Image URLs referenced by the Markdown, in document order.
    pub images: Vec<String>,
    /// Link targets referenced by the Markdown, in document order.
    pub links: Vec<String>,
}

#[derive(Debug)]
pub enum Error {
    InvalidUrl(String),
    /// HTTP error status, with the final URL.
    Http {
        status: u16,
        url: String,
    },
    /// The response was not an HTML document.
    NotHtml {
        content_type: String,
        url: String,
    },
    TooLarge {
        limit: usize,
        url: String,
    },
    Network(String),
    NoContent,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidUrl(u) => write!(f, "invalid URL: {u}"),
            Error::Http { status, url } => write!(f, "HTTP {status} for {url}"),
            Error::NotHtml { content_type, url } => {
                write!(f, "not an HTML document ({content_type}): {url}")
            }
            Error::TooLarge { limit, url } => {
                write!(f, "page larger than {limit} bytes: {url}")
            }
            Error::Network(e) => write!(f, "network error: {e}"),
            Error::NoContent => write!(f, "no extractable content in page"),
        }
    }
}

impl std::error::Error for Error {}

/// Extract from an HTML string. External stylesheets are not fetched in this
/// mode (inline `<style>` still applies); use [`extract_url`] for live pages.
pub fn extract_html(html: &str, options: &Options) -> Result<Article, Error> {
    if let Some(article) = sites::try_extract(html, options.base_url.as_deref(), options) {
        return Ok(article);
    }
    #[cfg(feature = "js")]
    if options.javascript == JsMode::Always {
        return js::extract_html_js(html, options, None);
    }
    // CSR shell fast path: scripts present and almost no visible text,
    // the no-JS pass can only produce a placeholder, skip it.
    #[cfg(feature = "js")]
    if options.javascript == JsMode::Auto && looks_like_csr_shell(html) {
        return js::extract_html_js(html, options, None);
    }
    let article = extract_html_no_js(html, options);
    #[cfg(feature = "js")]
    if options.javascript == JsMode::Auto
        && article.as_ref().map_or(true, |a| a.text_length < 200)
        && let Ok(js_article) = js::extract_html_js(html, options, None)
        && article
            .as_ref()
            .map_or(true, |a| js_article.text_length > a.text_length)
    {
        return Ok(js_article);
    }
    article
}

pub(crate) fn extract_html_no_js(html: &str, options: &Options) -> Result<Article, Error> {
    let base = options.base_url.as_deref().and_then(|u| Url::parse(u).ok());
    let config = document_config(options, base.as_ref(), None);
    let started = std::time::Instant::now();
    let mut doc = HtmlDocument::from_html(html, config).into_inner();
    log_timing("parse", started.elapsed());
    let started = std::time::Instant::now();
    resolve_catching_panics(&mut doc);
    log_timing("resolve", started.elapsed());
    finish(&doc, base, options, options.base_url.clone())
}

/// Phase timings to stderr when `BLITZ_READER_TIMING=1` is set.
pub(crate) fn log_timing(phase: &str, elapsed: Duration) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var_os("BLITZ_READER_TIMING").is_some()) {
        eprintln!("[timing] {phase}: {:.1}ms", elapsed.as_secs_f64() * 1000.0);
    }
}

/// Style/layout resolution can panic inside Blitz/Taffy on some real-world
/// CSS (observed on github.com). Extraction only reads the DOM afterwards,
/// so a layout panic degrades geometry scoring instead of failing the page.
pub(crate) fn resolve_catching_panics(doc: &mut blitz_dom::BaseDocument) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        doc.resolve_at_frame_time();
    }))
    .is_ok()
}

/// One process-wide `FontContext`, cloned per document (the Blitz browser
/// does the same). Creating one scans the system font collection — with
/// ~1,900 fonts installed that dominated per-page cost — and Parley's docs
/// say it is designed as a single global resource.
fn shared_font_context(system_fonts: bool) -> blitz_dom::FontContext {
    static WITH_SYSTEM: std::sync::OnceLock<blitz_dom::FontContext> = std::sync::OnceLock::new();
    static WITHOUT_SYSTEM: std::sync::OnceLock<blitz_dom::FontContext> = std::sync::OnceLock::new();
    let cell = if system_fonts {
        &WITH_SYSTEM
    } else {
        &WITHOUT_SYSTEM
    };
    cell.get_or_init(|| {
        let mut font_ctx = blitz_dom::FontContext {
            collection: parley::fontique::Collection::new(parley::fontique::CollectionOptions {
                shared: true,
                system_fonts,
            }),
            source_cache: parley::fontique::SourceCache::new_shared(),
        };
        font_ctx.collection.register_fonts(
            parley::fontique::Blob::new(std::sync::Arc::new(blitz_dom::BULLET_FONT) as _),
            None,
        );
        font_ctx
    })
    .clone()
}

pub(crate) fn document_config(
    options: &Options,
    base: Option<&Url>,
    net_provider: Option<std::sync::Arc<dyn blitz_traits::net::NetProvider>>,
) -> DocumentConfig {
    DocumentConfig {
        viewport: Some(Viewport::new(
            options.viewport.0,
            options.viewport.1,
            1.0,
            ColorScheme::Light,
        )),
        base_url: base.map(|u| u.to_string()),
        net_provider,
        html_parser_provider: Some(std::sync::Arc::new(blitz_html::HtmlProvider)),
        style_threading: StyleThreading::Parallel,
        font_ctx: Some(shared_font_context(options.system_fonts)),
        ..Default::default()
    }
}

pub(crate) fn finish(
    doc: &blitz_dom::BaseDocument,
    base: Option<Url>,
    options: &Options,
    source_url: Option<String>,
) -> Result<Article, Error> {
    // A <base href> in the page wins over the fetch URL.
    let mut base = base;
    {
        let probe = Ctx::new(doc, base.clone());
        if let Some(base_el) = probe.find_first(probe.doc.root_node().id, "base")
            && let Some(href) = probe.attr(base_el, "href")
        {
            let resolved = match &base {
                Some(b) => b.join(&href).ok(),
                None => Url::parse(&href).ok(),
            };
            if resolved.is_some() {
                base = resolved;
            }
        }
        finish_with_ctx(Ctx::new(doc, base), options, source_url)
    }
}

fn finish_with_ctx(
    ctx: Ctx<'_>,
    options: &Options,
    source_url: Option<String>,
) -> Result<Article, Error> {
    let body = ctx.body().ok_or(Error::NoContent)?;
    let started = std::time::Instant::now();
    let meta = metadata::extract(&ctx, body);
    log_timing("metadata", started.elapsed());
    let started = std::time::Instant::now();
    let roots = score::select_content_roots(&ctx, body);
    log_timing("score", started.elapsed());

    let started = std::time::Instant::now();
    let mut converter = markdown::Converter::new(&ctx);
    let mut body_md = converter.convert_roots(&roots);
    log_timing("convert", started.elapsed());
    let mut text_length = body_md.chars().filter(|c| !c.is_whitespace()).count();

    // Hidden-until-JS fallback: if almost nothing was visible, retry
    // treating visibility/opacity-hidden subtrees as content (WeChat
    // articles ship the body that way). display:none still prunes.
    if text_length < 200 {
        ctx.set_reveal_hidden(true);
        let roots = score::select_content_roots(&ctx, body);
        let mut retry = markdown::Converter::new(&ctx);
        let retry_md = retry.convert_roots(&roots);
        let retry_length = retry_md.chars().filter(|c| !c.is_whitespace()).count();
        if retry_length > text_length {
            body_md = retry_md;
            converter = retry;
            text_length = retry_length;
        }
    }
    if body_md.trim().is_empty() {
        return Err(Error::NoContent);
    }

    // Title heading, unless the body already opens with it.
    if options.include_title_heading
        && let Some(title) = &meta.title
    {
        let first_heading = body_md
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or_default();
        let normalise = |s: &str| {
            s.trim_start_matches('#')
                .chars()
                .filter(|c| !matches!(c, '`' | '*' | '_'))
                .collect::<String>()
                .trim()
                .to_lowercase()
        };
        let already =
            first_heading.starts_with('#') && normalise(first_heading) == normalise(title);
        if !already {
            body_md = format!("# {title}\n\n{body_md}");
        }
    }

    let markdown = if options.front_matter {
        format!("{}{}", front_matter(&meta, source_url.as_deref()), body_md)
    } else {
        body_md
    };

    Ok(Article {
        title: meta.title,
        byline: meta.byline,
        excerpt: meta.excerpt,
        site_name: meta.site_name,
        lang: meta.lang,
        published_at: meta.published_at,
        source_url,
        canonical_url: meta.canonical_url,
        tags: meta.tags,
        cover_image: meta.cover_image,
        markdown,
        text_length,
        images: converter.images,
        links: converter.links,
    })
}

fn yaml_string(s: &str) -> String {
    // JSON string syntax is valid YAML double-quoted scalar syntax for the
    // values we emit (no raw control characters survive serde_json escaping).
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

pub(crate) fn front_matter(meta: &metadata::Metadata, source_url: Option<&str>) -> String {
    let mut out = String::from("---\n");
    let mut field = |key: &str, value: &Option<String>| {
        if let Some(value) = value
            && !value.trim().is_empty()
        {
            out.push_str(&format!("{key}: {}\n", yaml_string(value.trim())));
        }
    };
    field("title", &meta.title);
    field("author", &meta.byline);
    field("date", &meta.published_at);
    field("source", &source_url.map(|s| s.to_string()));
    field("canonical", &meta.canonical_url);
    field("site", &meta.site_name);
    field("lang", &meta.lang);
    field("description", &meta.excerpt);
    field("cover", &meta.cover_image);
    if !meta.tags.is_empty() {
        out.push_str("tags:\n");
        for tag in &meta.tags {
            out.push_str(&format!("  - {}\n", yaml_string(tag)));
        }
    }
    out.push_str("---\n\n");
    out
}

/// Cheap CSR-shell heuristic: has scripts and under ~200 chars of
/// text outside script/style. Lets Auto mode skip the no-JS pass.
#[cfg(feature = "js")]
pub(crate) fn looks_like_csr_shell(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    if !lower.contains("<script") {
        return false;
    }
    let mut text = 0usize;
    let mut rest = lower.as_str();
    loop {
        let Some(open) = rest.find('<') else {
            text += rest.trim().chars().count();
            break;
        };
        text += rest[..open].trim().chars().count();
        if text >= 200 {
            return false;
        }
        let Some(close) = rest[open..].find('>') else {
            break;
        };
        let tag = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];
        for skip in ["script", "style"] {
            if tag.starts_with(skip)
                && let Some(end) = rest.find(&format!("</{skip}"))
            {
                rest = &rest[end..];
            }
        }
    }
    text < 200
}
