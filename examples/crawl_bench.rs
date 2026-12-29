//! Sequential crawl benchmark: extract every URL in a file, one at a
//! time, in-process (the Lightpanda crawler benchmark shape, pool=1).
//!
//! ```sh
//! cargo run --release --example crawl_bench -- urls.txt
//! ```

use std::time::Instant;

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: crawl_bench <urls.txt>");
    let urls: Vec<String> = std::fs::read_to_string(&path)
        .expect("read urls")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    let mut options = blitz_reader::Options::default();
    if std::env::args().nth(2).as_deref() == Some("--js") {
        options.javascript = blitz_reader::JsMode::Auto;
    }

    let started = Instant::now();
    let (mut ok, mut failed, mut total_chars, mut total_links, mut placeholder) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut per_page = Vec::with_capacity(urls.len());
    for url in &urls {
        let page_started = Instant::now();
        match blitz_reader::extract_url(url, &options).await {
            Ok(article) => {
                ok += 1;
                total_chars += article.text_length;
                total_links += article.links.len();
                if article.markdown.contains("Amiibo Character") {
                    placeholder += 1;
                }
            }
            Err(e) => {
                failed += 1;
                eprintln!("FAIL {url}: {e}");
            }
        }
        per_page.push(page_started.elapsed());
    }
    let total = started.elapsed();
    per_page.sort();
    println!(
        "pages {} ok {} failed {} total {:.2}s avg {:.1}ms median {:.1}ms p95 {:.1}ms chars {} links {} placeholder {}",
        urls.len(),
        ok,
        failed,
        total.as_secs_f64(),
        total.as_secs_f64() * 1000.0 / urls.len() as f64,
        per_page[per_page.len() / 2].as_secs_f64() * 1000.0,
        per_page[per_page.len() * 95 / 100].as_secs_f64() * 1000.0,
        total_chars,
        total_links,
        placeholder,
    );
}
