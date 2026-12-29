#![cfg(feature = "js")]

use blitz_reader::{JsMode, Options, extract_html};

fn csr_page() -> &'static str {
    r#"<html><head><title>CSR 文章</title></head><body>
    <div id="root">加载中</div>
    <script>
      localStorage.setItem("k", "v");
      var start = performance.now();
      setTimeout(function () {
        document.getElementById("root").innerHTML =
          "<article><h1>脚本渲染的标题</h1>" +
          "<p>这是由 JavaScript 在客户端渲染出来的正文段落，内容足够长，" +
          "用来验证提取器在执行脚本之后能拿到真实文章而不是加载占位符。" +
          "继续补充一些细节，让这一段更像真实文章的主体部分。</p>" +
          "<p>第二段同样由脚本生成，包含一个<a href=\"/more\">链接</a>。</p></article>";
      }, 300);
    </script>
    </body></html>"#
}

#[test]
fn auto_mode_renders_csr_page() {
    let options = Options {
        javascript: JsMode::Auto,
        base_url: Some("https://example.com/post".into()),
        ..Default::default()
    };
    let article = extract_html(csr_page(), &options).expect("extract");
    assert!(
        article.markdown.contains("脚本渲染的标题"),
        "{}",
        article.markdown
    );
    assert!(article.markdown.contains("客户端渲染出来的正文"));
    assert!(
        article
            .links
            .iter()
            .any(|l| l == "https://example.com/more")
    );
}

#[test]
fn never_mode_keeps_placeholder() {
    let options = Options::default();
    let article = extract_html(csr_page(), &options).expect("extract");
    assert!(!article.markdown.contains("脚本渲染的标题"));
}

#[test]
fn infinite_loop_is_cut() {
    let html = r#"<html><body><div id="root">循环前</div>
    <script>while (true) {}</script></body></html>"#;
    let options = Options {
        javascript: JsMode::Always,
        ..Default::default()
    };
    let started = std::time::Instant::now();
    let _ = extract_html(html, &options);
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}
