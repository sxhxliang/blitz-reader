//! Crawl benchmark: extract every URL in a file (the Lightpanda
//! crawler benchmark shape; `--jobs 1` is the sequential pool=1 form).
//!
//! ```sh
//! cargo run --release --example crawl_bench -- urls.txt [--js] [--jobs N]
//! ```

use std::time::{Duration, Instant};

#[derive(Default)]
struct Stats {
    ok: usize,
    failed: usize,
    chars: usize,
    links: usize,
    placeholder: usize,
    per_page: Vec<Duration>,
}

fn crawl(urls: Vec<String>, options: blitz_reader::Options) -> Stats {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async move {
        let mut stats = Stats::default();
        for url in &urls {
            let page_started = Instant::now();
            match blitz_reader::extract_url(url, &options).await {
                Ok(article) => {
                    stats.ok += 1;
                    stats.chars += article.text_length;
                    stats.links += article.links.len();
                    if article.markdown.contains("Amiibo Character") {
                        stats.placeholder += 1;
                    }
                }
                Err(e) => {
                    stats.failed += 1;
                    eprintln!("FAIL {url}: {e}");
                }
            }
            stats.per_page.push(page_started.elapsed());
        }
        stats
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args
        .first()
        .expect("usage: crawl_bench <urls.txt> [--js] [--jobs N]");
    let urls: Vec<String> = std::fs::read_to_string(path)
        .expect("read urls")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    let mut options = blitz_reader::Options::default();
    let mut jobs = 1usize;
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--js" => options.javascript = blitz_reader::JsMode::Auto,
            "--jobs" => {
                jobs = iter
                    .next()
                    .and_then(|v| v.parse().ok())
                    .expect("--jobs needs a number")
            }
            other => panic!("unknown argument: {other}"),
        }
    }

    let started = Instant::now();
    let chunks: Vec<Vec<String>> = (0..jobs)
        .map(|i| {
            urls.iter()
                .skip(i)
                .step_by(jobs)
                .cloned()
                .collect::<Vec<_>>()
        })
        .collect();
    let mut stats = Stats::default();
    std::thread::scope(|scope| {
        let handles: Vec<_> = chunks
            .into_iter()
            .map(|chunk| {
                let options = options.clone();
                scope.spawn(move || crawl(chunk, options))
            })
            .collect();
        for handle in handles {
            let part = handle.join().expect("crawl thread");
            stats.ok += part.ok;
            stats.failed += part.failed;
            stats.chars += part.chars;
            stats.links += part.links;
            stats.placeholder += part.placeholder;
            stats.per_page.extend(part.per_page);
        }
    });
    let total = started.elapsed();
    stats.per_page.sort();
    println!(
        "pages {} ok {} failed {} jobs {} total {:.2}s avg {:.1}ms median {:.1}ms p95 {:.1}ms chars {} links {} placeholder {}",
        urls.len(),
        stats.ok,
        stats.failed,
        jobs,
        total.as_secs_f64(),
        total.as_secs_f64() * 1000.0 / urls.len() as f64,
        stats.per_page[stats.per_page.len() / 2].as_secs_f64() * 1000.0,
        stats.per_page[stats.per_page.len() * 95 / 100].as_secs_f64() * 1000.0,
        stats.chars,
        stats.links,
        stats.placeholder,
    );
}
