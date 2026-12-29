//! Repeated local extraction benchmark (no network): separates one-time
//! engine/font initialisation from steady-state per-page cost.
//!
//! ```sh
//! cargo run --release --example bench -- page.html [iterations]
//! BLITZ_READER_TIMING=1 cargo run --release --example bench -- page.html 5
//! ```

use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: bench <page.html> [iterations]");
    let iterations: usize = args.next().and_then(|n| n.parse().ok()).unwrap_or(10);
    let bytes = std::fs::read(&path).expect("read html");
    let html = blitz_reader::decode_html(&bytes, "");
    let options = blitz_reader::Options {
        base_url: Some("https://example.com/".to_string()),
        front_matter: true,
        ..Default::default()
    };

    let mut times = Vec::new();
    let mut text_length = 0;
    for _ in 0..iterations {
        let started = Instant::now();
        let article = blitz_reader::extract_html(&html, &options).expect("extract");
        times.push(started.elapsed());
        text_length = article.text_length;
    }
    let first = times[0];
    times.sort();
    let median = times[times.len() / 2];
    println!(
        "{path}: HTML {} KB, 正文 {text_length} 字, 首跑 {:.1}ms, 中位 {:.1}ms, 最快 {:.1}ms ({iterations} 次)",
        bytes.len() / 1024,
        first.as_secs_f64() * 1000.0,
        median.as_secs_f64() * 1000.0,
        times.first().unwrap().as_secs_f64() * 1000.0,
    );
}
