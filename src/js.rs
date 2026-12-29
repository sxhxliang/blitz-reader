//! Page JavaScript execution (`js` feature): Boa via `blitz-vibey-script`.
//!
//! Scripts run on a virtual clock (timers jump straight to their deadline),
//! bounded by a loop-iteration limit and a wall-clock budget, so a hostile
//! or broken page degrades to the no-JS extraction instead of hanging.
//! External scripts are prefetched in parallel; dynamic `fetch()` / module
//! imports go through a synchronous fetcher backed by the shared HTTP
//! client. CORS is not enforced — this is an extraction tool, not a
//! browser security boundary — but only http/https is fetched, with size
//! and time caps, and `file:` is never read.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use blitz_dom::Document;
use blitz_vibey_script::{FetchError, ScriptDocument, ScriptFetcher};
use url::Url;

use crate::{
    Article, Error, Options, document_config, finish, log_timing, resolve_catching_panics,
};

const MAX_SCRIPT_BYTES: usize = 5 * 1024 * 1024;
const MAX_SCRIPTS: usize = 64;
const MAX_TOTAL_SCRIPT_BYTES: usize = 20 * 1024 * 1024;
/// Synchronous runaway-loop bound. 10M iterations is far beyond any
/// article page's legitimate startup work and cuts `while (true) {}`
/// in well under a second.
const LOOP_LIMIT: u64 = 10_000_000;
/// How much page (virtual) time timers may advance: enough for
/// setTimeout-based rendering, not for polling loops.
const VIRTUAL_BUDGET: Duration = Duration::from_secs(10);

/// Shims for APIs real bundles touch at startup but blitz-vibey-script
/// does not provide yet (measured: angular.dev dies on `performance`,
/// many sites on `localStorage`). In-memory/no-op semantics are enough
/// for extraction; they are installed only if missing.
const PRELUDE: &str = r#"(function(){function S(){var m={};return{getItem:function(k){return k in m?m[k]:null},setItem:function(k,v){m[k]=String(v)},removeItem:function(k){delete m[k]},clear:function(){m={}},key:function(i){return Object.keys(m)[i]||null},get length(){return Object.keys(m).length}}}var g=globalThis;if(!g.localStorage)g.localStorage=S();if(!g.sessionStorage)g.sessionStorage=S();if(!g.performance){var t=Date.now();g.performance={now:function(){return Date.now()-t},timeOrigin:t}}if(!g.matchMedia)g.matchMedia=function(q){return{matches:false,media:q,addEventListener:function(){},removeEventListener:function(){},addListener:function(){},removeListener:function(){},dispatchEvent:function(){return false}}};["IntersectionObserver","MutationObserver","ResizeObserver"].forEach(function(n){if(!g[n])g[n]=function(){return{observe:function(){},unobserve:function(){},disconnect:function(){},takeRecords:function(){return[]}}}});if(!g.requestAnimationFrame){g.requestAnimationFrame=function(cb){return setTimeout(function(){cb(performance.now())},16)};g.cancelAnimationFrame=function(id){clearTimeout(id)}}if(!g.scrollTo)g.scrollTo=function(){};if(!g.Worker)g.Worker=function(){return{postMessage:function(){},terminate:function(){},addEventListener:function(){},removeEventListener:function(){}}}})();"#;

/// Synchronous fetcher for external scripts, module imports and page
/// `fetch()`: prefetched sources first, then live HTTP through the
/// shared client (needs a multi-thread Tokio runtime to block on).
struct HttpFetcher {
    prefetched: HashMap<String, String>,
    #[cfg(feature = "fetch")]
    client: Option<reqwest::Client>,
    user_agent: String,
    timeout: Duration,
}

impl ScriptFetcher for HttpFetcher {
    fn fetch(&self, url: &Url) -> Result<String, FetchError> {
        if let Some(code) = self.prefetched.get(url.as_str()) {
            return Ok(code.clone());
        }
        if url.scheme() == "data" {
            return blitz_vibey_script::DefaultScriptFetcher.fetch(url);
        }
        if !matches!(url.scheme(), "http" | "https") {
            return Err(FetchError::Forbidden(url.clone()));
        }
        #[cfg(feature = "fetch")]
        if let Some(client) = &self.client {
            return fetch_blocking(client, url, &self.user_agent, self.timeout);
        }
        Err(FetchError::InvalidData(format!(
            "no network fetcher available for {url}"
        )))
    }
}

#[cfg(feature = "fetch")]
fn fetch_blocking(
    client: &reqwest::Client,
    url: &Url,
    user_agent: &str,
    timeout: Duration,
) -> Result<String, FetchError> {
    let handle = tokio::runtime::Handle::try_current()
        .map_err(|_| FetchError::InvalidData("fetch() outside a Tokio runtime".into()))?;
    if handle.runtime_flavor() != tokio::runtime::RuntimeFlavor::MultiThread {
        return Err(FetchError::InvalidData(
            "fetch() needs a multi-thread Tokio runtime".into(),
        ));
    }
    let client = client.clone();
    let url = url.clone();
    let user_agent = user_agent.to_string();
    tokio::task::block_in_place(move || {
        handle.block_on(async move {
            let response = client
                .get(url.clone())
                .timeout(timeout)
                .header(reqwest::header::USER_AGENT, &user_agent)
                .send()
                .await
                .map_err(|e| FetchError::InvalidData(e.to_string()))?;
            if !response.status().is_success() {
                return Err(FetchError::InvalidData(format!(
                    "HTTP {} for {url}",
                    response.status().as_u16()
                )));
            }
            let bytes = response
                .bytes()
                .await
                .map_err(|e| FetchError::InvalidData(e.to_string()))?;
            if bytes.len() > MAX_SCRIPT_BYTES {
                return Err(FetchError::InvalidData(format!(
                    "resource larger than {MAX_SCRIPT_BYTES} bytes: {url}"
                )));
            }
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        })
    })
}

/// Execute scripts and pump timers on the virtual clock.
fn run_scripts(doc: &mut ScriptDocument, options: &Options) {
    let started = Instant::now();
    doc.runtime_limits_mut()
        .set_loop_iteration_limit(LOOP_LIMIT);
    let phase = Instant::now();
    doc.eval(PRELUDE);
    log_timing("js prelude", phase.elapsed());
    let phase = Instant::now();
    doc.execute_scripts();
    log_timing("js execute", phase.elapsed());
    let deadline_cap = doc.clock_now() + VIRTUAL_BUDGET;
    let mut pumps = 0;
    loop {
        doc.poll(None);
        pumps += 1;
        match doc.next_deadline() {
            Some(deadline) if deadline <= deadline_cap && pumps < 500 => {
                doc.advance_clock_to(deadline);
            }
            _ => break,
        }
        if started.elapsed() > options.js_timeout {
            break;
        }
    }
    doc.poll(None);
    let errors = doc.take_js_errors();
    log_timing("js", started.elapsed());
    if std::env::var_os("BLITZ_READER_TIMING").is_some() {
        for error in errors.iter().take(5) {
            let short: String = error.chars().take(160).collect();
            eprintln!("[js] error: {short}");
        }
        if errors.len() > 5 {
            eprintln!("[js] ... and {} more errors", errors.len() - 5);
        }
    }
}

/// Extract from an HTML string, executing inline scripts. External
/// scripts are not fetched in this mode (no network); use
/// [`crate::extract_url`] with [`crate::JsMode::Auto`] for live pages.
pub fn extract_html_js(
    html: &str,
    options: &Options,
    prefetched: Option<HashMap<String, String>>,
) -> Result<Article, Error> {
    let base = options.base_url.as_deref().and_then(|u| Url::parse(u).ok());
    let config = document_config(options, base.as_ref(), None);
    let mut doc = ScriptDocument::from_markup(html, config)
        .without_timer_thread()
        .with_virtual_time()
        .with_fetcher(HttpFetcher {
            prefetched: prefetched.unwrap_or_default(),
            #[cfg(feature = "fetch")]
            client: None,
            user_agent: options.user_agent.clone(),
            timeout: options.timeout,
        });
    run_scripts(&mut doc, options);
    {
        let mut inner = doc.inner_mut();
        resolve_catching_panics(&mut inner);
    }
    let guard = doc.inner();
    finish(&guard, base, options, options.base_url.clone())
}

/// Extract a downloaded page with JS: prefetch external scripts in
/// parallel, execute, wait for stylesheets, then extract from the
/// rendered DOM.
#[cfg(feature = "fetch")]
pub async fn extract_downloaded_js(
    html: &str,
    base: &Url,
    final_url: &Url,
    options: &Options,
    client: &reqwest::Client,
) -> Result<Article, Error> {
    // Parse once: ScriptDocument creation builds a Boa runtime (~38ms
    // in the sandbox), so enumerating external scripts on a throwaway
    // probe document doubled the JS phase cost. Create the real
    // document, enumerate, prefetch, then swap in the fetcher.
    let provider = crate::fetch::stylesheet_provider(client.clone(), options);
    let config = document_config(options, Some(base), Some(provider));
    let parse_started = Instant::now();
    let doc = ScriptDocument::from_markup(html, config)
        .without_timer_thread()
        .with_virtual_time();
    log_timing("js parse+runtime", parse_started.elapsed());
    let script_urls = doc.external_script_urls();

    let mut prefetched: HashMap<String, String> = HashMap::new();
    let mut total_bytes = 0usize;
    let mut join_set = tokio::task::JoinSet::new();
    for url in script_urls.into_iter().take(MAX_SCRIPTS) {
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        if let Some(code) = script_cache_get(url.as_str()) {
            total_bytes += code.len();
            if total_bytes <= MAX_TOTAL_SCRIPT_BYTES {
                prefetched.insert(url.to_string(), code);
            }
            continue;
        }
        let client = client.clone();
        let user_agent = options.user_agent.clone();
        let timeout = options.timeout;
        join_set.spawn(async move {
            let response = client
                .get(url.clone())
                .timeout(timeout)
                .header(reqwest::header::USER_AGENT, &user_agent)
                .send()
                .await
                .ok()?;
            if !response.status().is_success() {
                return None;
            }
            let bytes = response.bytes().await.ok()?;
            if bytes.len() > MAX_SCRIPT_BYTES {
                return None;
            }
            Some((
                url.to_string(),
                String::from_utf8_lossy(&bytes).into_owned(),
            ))
        });
    }
    while let Some(joined) = join_set.join_next().await {
        if let Ok(Some((url, code))) = joined {
            script_cache_put(&url, &code);
            total_bytes += code.len();
            if total_bytes <= MAX_TOTAL_SCRIPT_BYTES {
                prefetched.insert(url, code);
            }
        }
    }
    log_timing(
        &format!("js prefetch {} scripts", prefetched.len()),
        Duration::ZERO,
    );

    let mut doc = doc.with_fetcher(HttpFetcher {
        prefetched,
        client: Some(client.clone()),
        user_agent: options.user_agent.clone(),
        timeout: options.timeout,
    });
    run_scripts(&mut doc, options);

    // Resolve, waiting for render-blocking stylesheets like the no-JS path.
    let deadline = Instant::now() + options.stylesheet_timeout + Duration::from_secs(2);
    loop {
        let (resolved, pending) = {
            let mut inner = doc.inner_mut();
            let resolved = resolve_catching_panics(&mut inner);
            (resolved, inner.has_pending_critical_resources())
        };
        if !resolved || !pending || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    let guard = doc.inner();
    finish(
        &guard,
        Some(base.clone()),
        options,
        Some(final_url.to_string()),
    )
}

/// Process-level external-script cache (60s TTL, bounded): repeated
/// imports from the same site reuse framework bundles instead of
/// refetching them per page.
fn script_cache() -> &'static std::sync::Mutex<HashMap<String, (Instant, String)>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<String, (Instant, String)>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn script_cache_get(url: &str) -> Option<String> {
    let cache = script_cache().lock().ok()?;
    let (at, code) = cache.get(url)?;
    (at.elapsed() < Duration::from_secs(60)).then(|| code.clone())
}

fn script_cache_put(url: &str, code: &str) {
    if let Ok(mut cache) = script_cache().lock() {
        if cache.len() >= 128 {
            cache.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(60));
            if cache.len() >= 128 {
                cache.clear();
            }
        }
        cache.insert(url.to_string(), (Instant::now(), code.to_string()));
    }
}
