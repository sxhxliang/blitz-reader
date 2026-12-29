//! blitz-reader CLI: URL / HTML file / stdin -> Markdown article.
//!
//! ```text
//! blitz-reader https://example.com/post -o post.md
//! blitz-reader page.html --base https://example.com/ > page.md
//! curl -s https://example.com/post | blitz-reader - --base https://example.com/post
//! ```

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use blitz_reader::{LocalizeOptions, Options, extract_html};

const USAGE: &str = "\
blitz-reader — 网页正文提取为 Markdown（基于 Blitz 引擎）

用法:
  blitz-reader <URL|文件.html|-> [选项]

选项:
  -o, --output <文件>      写到文件（默认输出到 stdout）
      --base <URL>         相对链接/图片的基准 URL（文件/stdin 输入时有用）
      --no-frontmatter     不输出 YAML front matter（默认输出）
      --no-title           不在正文前加一级标题
      --timeout <秒>       页面下载超时（默认 30）
      --css-timeout <秒>   等待外部样式表的最长时间（默认 6）
      --viewport <宽x高>   样式/布局视口（默认 1280x900）
      --user-agent <UA>    自定义 User-Agent
      --system-fonts       用真实系统字体做文本排版（默认关，慢 10 倍以上）
      --js                 执行页面 JavaScript：正文太少时自动用 JS 重提
                           （CSR 页面需要；需 js feature 构建）
      --js-always          总是先执行页面 JavaScript 再提取
      --js-timeout <秒>    JS 执行时间预算（默认 10）
      --localize-images    下载图片到本地并改写为相对路径
                           （默认目录: 输出文件同名 .assets 文件夹）
      --images-dir <目录>  图片下载目录（隐含 --localize-images）
      --json               输出 JSON（元数据 + markdown 字段）
  -h, --help               显示帮助
";

struct Args {
    input: String,
    output: Option<String>,
    json: bool,
    localize: bool,
    images_dir: Option<String>,
    options: Options,
}

fn parse_args() -> Result<Args, String> {
    let mut input: Option<String> = None;
    let mut output = None;
    let mut json = false;
    let mut localize = false;
    let mut images_dir = None;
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
            "--localize-images" => localize = true,
            "--system-fonts" => options.system_fonts = true,
            "--js" => options.javascript = blitz_reader::JsMode::Auto,
            "--js-always" => options.javascript = blitz_reader::JsMode::Always,
            "--js-timeout" => {
                let secs: u64 = next("--js-timeout")?
                    .parse()
                    .map_err(|_| "js-timeout 须为秒数")?;
                options.js_timeout = Duration::from_secs(secs);
            }
            "--images-dir" => {
                images_dir = Some(next("--images-dir")?);
                localize = true;
            }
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
        localize,
        images_dir,
        options,
    })
}

fn is_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

#[tokio::main(flavor = "multi_thread")]
async fn run() -> Result<(), String> {
    let args = parse_args()?;
    let mut article = if is_url(&args.input) {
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

    if args.localize {
        let (dir, prefix) = images_location(&args);
        let report = blitz_reader::localize_images(
            &mut article,
            &dir,
            &prefix,
            &args.options,
            &LocalizeOptions::default(),
        )
        .await
        .map_err(|e| e.to_string())?;
        let reused = report.downloaded.iter().filter(|i| i.reused).count();
        eprintln!(
            "图片本地化: {} 张（{:.1} MB{}）-> {}{}",
            report.downloaded.len(),
            report.total_bytes as f64 / 1_048_576.0,
            if reused > 0 {
                format!("，复用已有 {reused} 张")
            } else {
                String::new()
            },
            dir.display(),
            if report.failed.is_empty() {
                String::new()
            } else {
                format!("；{} 张失败，保留远程链接", report.failed.len())
            },
        );
        for (url, error) in &report.failed {
            eprintln!("  失败: {url}（{error}）");
        }
    }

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

/// Where images go, and the reference prefix that reaches them from the
/// Markdown file. Default: `post.md` -> sibling `post.assets/` referenced as
/// `post.assets/...`; stdout output -> `./assets`.
fn images_location(args: &Args) -> (PathBuf, String) {
    let output_dir = args
        .output
        .as_deref()
        .and_then(|path| Path::new(path).parent())
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| parent.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = match &args.images_dir {
        Some(dir) => PathBuf::from(dir),
        None => match &args.output {
            Some(path) => {
                let stem = Path::new(path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "article".to_string());
                output_dir.join(format!("{stem}.assets"))
            }
            None => PathBuf::from("assets"),
        },
    };
    let prefix = relative_prefix(&output_dir, &dir);
    (dir, prefix)
}

/// Lexical relative path from `from_dir` to `to_dir`, with a trailing slash,
/// for use as a Markdown link prefix. Both sides are made absolute first so
/// `../` segments come out right when the images live elsewhere.
fn relative_prefix(from_dir: &Path, to_dir: &Path) -> String {
    let absolute = |path: &Path| -> PathBuf {
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(path)
        };
        let mut normalised = PathBuf::new();
        for component in joined.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    normalised.pop();
                }
                other => normalised.push(other.as_os_str()),
            }
        }
        normalised
    };
    let from = absolute(from_dir);
    let to = absolute(to_dir);
    let from_parts: Vec<_> = from.components().collect();
    let to_parts: Vec<_> = to.components().collect();
    let common = from_parts
        .iter()
        .zip(to_parts.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut relative = PathBuf::new();
    for _ in common..from_parts.len() {
        relative.push("..");
    }
    for part in &to_parts[common..] {
        relative.push(part.as_os_str());
    }
    if relative.as_os_str().is_empty() {
        String::new()
    } else {
        format!("{}/", relative.display())
    }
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
