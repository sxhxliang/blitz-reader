//! blitz-reader CLI: URL / HTML file / stdin -> Markdown article.
//!
//! ```text
//! blitz-reader https://example.com/post -o post.md
//! blitz-reader page.html --base https://example.com/ > page.md
//! curl -s https://example.com/post | blitz-reader - --base https://example.com/post
//! ```

use std::io::Read;
use std::process::ExitCode;
use std::time::Duration;

use blitz_reader::{Options, extract_html};

const USAGE: &str = "\
blitz-reader — 网页正文提取为 Markdown（基于 Blitz 引擎）

用法:
  blitz-reader <URL|文件.html|-> [选项]

选项:
  -o, --output <文件>      写到文件（默认输出到 stdout）
      --base <URL>         相对链接/图片的基准 URL（文件/stdin 输入时有用）
      --no-frontmatter     不输出 YAML front matter（默认输出）
      --no-title           不在正文前加一级标题
      --timeout <秒>       页面下载超时（默认 20）
      --css-timeout <秒>   等待外部样式表的最长时间（默认 6）
      --viewport <宽x高>   样式/布局视口（默认 1280x900）
      --user-agent <UA>    自定义 User-Agent
      --json               输出 JSON（元数据 + markdown 字段）
  -h, --help               显示帮助
";

struct Args {
    input: String,
    output: Option<String>,
    json: bool,
    options: Options,
}

fn parse_args() -> Result<Args, String> {
    let mut input: Option<String> = None;
    let mut output = None;
    let mut json = false;
    let mut options = Options {
        front_matter: true,
        ..Default::default()
    };
    let mut argv = std::env::args().skip(1);
    while let Some(arg) = argv.next() {
        let mut next = |name: &str| argv.next().ok_or_else(|| format!("{name} 需要一个参数"));
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "-o" | "--output" => output = Some(next("--output")?),
            "--base" => options.base_url = Some(next("--base")?),
            "--no-frontmatter" => options.front_matter = false,
            "--no-title" => options.include_title_heading = false,
            "--json" => json = true,
            "--timeout" => {
                let secs: u64 = next("--timeout")?.parse().map_err(|_| "timeout 须为秒数")?;
                options.timeout = Duration::from_secs(secs);
            }
            "--css-timeout" => {
                let secs: u64 = next("--css-timeout")?
                    .parse()
                    .map_err(|_| "css-timeout 须为秒数")?;
                options.stylesheet_timeout = Duration::from_secs(secs);
            }
            "--viewport" => {
                let value = next("--viewport")?;
                let (w, h) = value
                    .split_once(['x', 'X'])
                    .ok_or("viewport 格式应为 宽x高，如 1280x900")?;
                options.viewport = (
                    w.parse().map_err(|_| "viewport 宽度无效")?,
                    h.parse().map_err(|_| "viewport 高度无效")?,
                );
            }
            "--user-agent" => options.user_agent = next("--user-agent")?,
            _ if arg.starts_with('-') && arg != "-" => {
                return Err(format!("未知选项: {arg}\n\n{USAGE}"));
            }
            _ => {
                if input.is_some() {
                    return Err("只能给一个输入".to_string());
                }
                input = Some(arg);
            }
        }
    }
    let input = input.ok_or_else(|| USAGE.to_string())?;
    Ok(Args {
        input,
        output,
        json,
        options,
    })
}

fn is_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

#[tokio::main(flavor = "multi_thread")]
async fn run() -> Result<(), String> {
    let args = parse_args()?;
    let article = if is_url(&args.input) {
        blitz_reader::extract_url(&args.input, &args.options)
            .await
            .map_err(|e| e.to_string())?
    } else {
        let bytes = if args.input == "-" {
            let mut buf = Vec::new();
            std::io::stdin()
                .read_to_end(&mut buf)
                .map_err(|e| e.to_string())?;
            buf
        } else {
            std::fs::read(&args.input).map_err(|e| format!("读取 {} 失败: {e}", args.input))?
        };
        let html = decode(&bytes);
        extract_html(&html, &args.options).map_err(|e| e.to_string())?
    };

    let rendered = if args.json {
        let value = serde_json::json!({
            "title": article.title,
            "byline": article.byline,
            "excerpt": article.excerpt,
            "site_name": article.site_name,
            "lang": article.lang,
            "published_at": article.published_at,
            "source_url": article.source_url,
            "canonical_url": article.canonical_url,
            "tags": article.tags,
            "cover_image": article.cover_image,
            "text_length": article.text_length,
            "images": article.images,
            "links": article.links,
            "markdown": article.markdown,
        });
        serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?
    } else {
        article.markdown.clone()
    };

    match &args.output {
        Some(path) => {
            std::fs::write(path, &rendered).map_err(|e| format!("写 {path} 失败: {e}"))?;
            eprintln!(
                "{} -> {path}（正文 {} 字，图片 {}，链接 {}）",
                article.title.as_deref().unwrap_or("(无标题)"),
                article.text_length,
                article.images.len(),
                article.links.len(),
            );
        }
        None => print!("{rendered}"),
    }
    Ok(())
}

/// Same BOM/meta-charset sniffing as the fetch path, for local files.
fn decode(bytes: &[u8]) -> String {
    blitz_reader::decode_html(bytes, "")
}

fn main() -> ExitCode {
    // Blitz/Taffy layout assertions on hostile CSS are caught and degraded
    // inside the library; don't print their panic messages to the user.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(|s| s.as_str()))
            .unwrap_or_default();
        if !message.contains("rect.left") {
            default_hook(info);
        }
    }));
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("错误: {e}");
            ExitCode::FAILURE
        }
    }
}
