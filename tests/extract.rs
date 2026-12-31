use blitz_reader::{Options, extract_html};

fn opts() -> Options {
    Options {
        base_url: Some("https://example.com/blog/post.html".to_string()),
        ..Default::default()
    }
}

const LONG_P: &str = "这是一段足够长的正文，用来让评分算法确认这里才是文章主体，包含逗号、顿号和句号。\
第二句话继续补充细节，说明背景、方法和结论，让段落长度超过阈值。";

#[test]
fn extracts_article_and_drops_chrome() {
    let html = format!(
        r#"<!DOCTYPE html><html lang="zh-CN"><head>
        <title>测试标题 - 示例站</title>
        <meta property="og:title" content="测试标题">
        <meta name="author" content="张三">
        <meta property="article:published_time" content="2026-12-01T10:00:00+08:00">
        <meta name="keywords" content="Rust, Markdown，阅读器">
        <link rel="canonical" href="/blog/post.html">
        <style>.secret {{ display: none; }}</style>
        </head><body>
        <header class="site-header"><nav><a href="/">首页</a><a href="/about">关于</a></nav></header>
        <div class="layout">
          <aside class="sidebar"><ul><li><a href="/a">推荐文章一</a></li><li><a href="/b">推荐文章二</a></li></ul></aside>
          <article class="post-content">
            <h1>测试标题</h1>
            <p>{LONG_P}</p>
            <h2>小节</h2>
            <p>第二段包含 <strong>加粗</strong>、<em>斜体</em>、<code>code</code> 和
               <a href="/docs/guide" title="指南">相对链接</a>，还有 <a href="https://rust-lang.org">外部链接</a>。</p>
            <p class="secret">这段被 CSS 隐藏，不应出现。</p>
            <div class="share-bar"><a href="https://twitter.com/share">分享到 Twitter</a></div>
            <figure>
              <img data-src="/images/hero.png" src="data:image/gif;base64,R0lGODlhAQABAAAAACw=" alt="配图说明">
              <figcaption>图 1：配图说明</figcaption>
            </figure>
            <p>{LONG_P}</p>
          </article>
        </div>
        <footer>版权所有 <a href="/privacy">隐私政策</a></footer>
        </body></html>"#
    );
    let article = extract_html(&html, &opts()).unwrap();
    assert_eq!(article.title.as_deref(), Some("测试标题"));
    assert_eq!(article.byline.as_deref(), Some("张三"));
    assert_eq!(article.lang.as_deref(), Some("zh-CN"));
    assert_eq!(article.tags, vec!["Rust", "Markdown", "阅读器"]);
    let md = &article.markdown;
    assert!(md.contains("# 测试标题"), "{md}");
    assert!(md.contains("## 小节"), "{md}");
    assert!(md.contains("**加粗**"), "{md}");
    assert!(
        md.contains("[相对链接](https://example.com/docs/guide \"指南\")"),
        "{md}"
    );
    assert!(
        md.contains("![配图说明](https://example.com/images/hero.png)"),
        "{md}"
    );
    assert!(md.contains("*图 1：配图说明*"), "{md}");
    assert!(!md.contains("被 CSS 隐藏"), "{md}");
    assert!(!md.contains("推荐文章"), "{md}");
    assert!(!md.contains("分享到"), "{md}");
    assert!(!md.contains("隐私政策"), "{md}");
    assert_eq!(article.images, vec!["https://example.com/images/hero.png"]);
}

#[test]
fn front_matter_and_title_heading() {
    let html = format!(
        "<html><head><title>一篇测试文章 | 站点</title><meta name='author' content='李四'></head>\
         <body><article><p>{LONG_P}</p><p>{LONG_P}</p></article></body></html>"
    );
    let mut options = opts();
    options.front_matter = true;
    let article = extract_html(&html, &options).unwrap();
    assert!(
        article.markdown.starts_with("---\n"),
        "{}",
        article.markdown
    );
    assert!(
        article.markdown.contains("title: \"一篇测试文章\""),
        "{}",
        article.markdown
    );
    assert!(
        article.markdown.contains("author: \"李四\""),
        "{}",
        article.markdown
    );
    assert!(
        article.markdown.contains("\n# 一篇测试文章\n"),
        "{}",
        article.markdown
    );
}

#[test]
fn table_with_span_alignment_and_cell_markup() {
    let html = format!(
        r#"<html><body><article><h1>表格</h1><p>{LONG_P}</p>
        <table>
          <caption>性能对比</caption>
          <thead><tr><th align="left">方案</th><th align="center">耗时</th><th align="right">内存</th></tr></thead>
          <tbody>
            <tr><td><strong>Blitz</strong></td><td>12ms</td><td>30MB</td></tr>
            <tr><td colspan="2">合并单元格 | 含竖线</td><td>—</td></tr>
            <tr><td rowspan="2">跨行</td><td>a</td><td>1</td></tr>
            <tr><td>b</td><td>2</td></tr>
          </tbody>
        </table>
        <p>{LONG_P}</p></article></body></html>"#
    );
    let md = extract_html(&html, &opts()).unwrap().markdown;
    assert!(md.contains("**性能对比**"), "{md}");
    assert!(md.contains("| 方案 | 耗时 | 内存 |"), "{md}");
    assert!(md.contains("| :--- | :---: | ---: |"), "{md}");
    assert!(md.contains("| **Blitz** | 12ms | 30MB |"), "{md}");
    assert!(md.contains("合并单元格 \\| 含竖线"), "{md}");
    assert!(md.contains("| 跨行 | b | 2 |"), "{md}");
}

#[test]
fn lists_code_blockquote_and_math() {
    let html = format!(
        r#"<html><body><article><h1>结构</h1><p>{LONG_P}</p>
        <ul>
          <li>第一项
            <ul><li>嵌套项</li></ul>
          </li>
          <li><input type="checkbox" checked> 已完成</li>
          <li><input type="checkbox"> 未完成</li>
        </ul>
        <ol start="3"><li>第三</li><li>第四</li></ol>
        <blockquote><p>引用一段话。</p></blockquote>
        <pre><code class="language-rust">fn main() {{
    println!("hi");
}}</code></pre>
        <p>行内公式 <span class="katex"><span class="katex-mathml"><math><semantics>
          <annotation encoding="application/x-tex">E = mc^2</annotation>
        </semantics></math></span></span> 结束。</p>
        <hr>
        <p>{LONG_P}</p></article></body></html>"#
    );
    let md = extract_html(&html, &opts()).unwrap().markdown;
    assert!(md.contains("- 第一项\n  - 嵌套项"), "{md}");
    assert!(md.contains("- [x] 已完成"), "{md}");
    assert!(md.contains("- [ ] 未完成"), "{md}");
    assert!(md.contains("3. 第三"), "{md}");
    assert!(md.contains("> 引用一段话。"), "{md}");
    assert!(md.contains("```rust\nfn main()"), "{md}");
    assert!(md.contains("$E = mc^2$"), "{md}");
    assert!(md.contains("\n---\n"), "{md}");
}

#[test]
fn responsive_and_linked_images() {
    let html = format!(
        r#"<html><body><article><h1>图片</h1><p>{LONG_P}</p>
        <p><img src="small.jpg" srcset="small.jpg 320w, large.jpg 1280w" alt="响应式"></p>
        <p><a href="/full.png"><img src="/thumb.png" alt="缩略图"></a></p>
        <p><img src="/pixel.gif" width="1" height="1" alt=""></p>
        <picture><source srcset="/wide.webp 1600w"><img src="/fallback.jpg" alt="picture"></picture>
        <p>{LONG_P}</p></article></body></html>"#
    );
    let article = extract_html(&html, &opts()).unwrap();
    let md = &article.markdown;
    assert!(
        md.contains("![响应式](https://example.com/blog/large.jpg)"),
        "{md}"
    );
    assert!(
        md.contains("[![缩略图](https://example.com/thumb.png)](https://example.com/full.png)"),
        "{md}"
    );
    assert!(!md.contains("pixel.gif"), "{md}");
    assert!(
        md.contains("![picture](https://example.com/wide.webp)"),
        "{md}"
    );
    assert_eq!(article.images.len(), 3);
}

#[test]
fn div_based_article_without_semantic_tags() {
    // No <article>/<main>: scoring alone must find the content column and
    // reject the link-heavy sidebar and comment section.
    let paragraphs = (0..5)
        .map(|i| format!("<p>第{i}段。{LONG_P}</p>"))
        .collect::<String>();
    let html = format!(
        r#"<html><head><title>无语义标签</title></head><body>
        <div class="topbar"><a href="/">首页</a> <a href="/news">新闻</a> <a href="/sports">体育</a></div>
        <div class="wrap">
          <div class="left-col" style="width:180px">
            <div class="hot-list"><a href="/1">热点一标题很长很长</a><a href="/2">热点二标题很长很长</a>
            <a href="/3">热点三标题很长很长</a><a href="/4">热点四标题很长很长</a></div>
          </div>
          <div class="article-body" style="width:720px">
            <h1>无语义标签</h1>{paragraphs}
          </div>
        </div>
        <div class="comments"><p>评论区第一条，写得不错，支持一下，继续加油啊朋友们。</p>
        <p>评论区第二条，同意楼上的看法，这个观点很有道理，值得讨论。</p></div>
        </body></html>"#
    );
    let md = extract_html(&html, &opts()).unwrap().markdown;
    assert!(md.contains("第0段"), "{md}");
    assert!(md.contains("第4段"), "{md}");
    assert!(!md.contains("热点一"), "{md}");
    assert!(!md.contains("评论区"), "{md}");
}

#[test]
fn json_ld_metadata() {
    let html = format!(
        r#"<html><head><title>站点名</title>
        <script type="application/ld+json">
        {{"@context":"https://schema.org","@type":"BlogPosting","headline":"JSON-LD 标题",
          "author":{{"@type":"Person","name":"王五"}},"datePublished":"2026-11-11",
          "publisher":{{"@type":"Organization","name":"示例出版社"}}}}
        </script></head>
        <body><article><p>{LONG_P}</p><p>{LONG_P}</p></article></body></html>"#
    );
    let article = extract_html(&html, &opts()).unwrap();
    assert_eq!(article.title.as_deref(), Some("JSON-LD 标题"));
    assert_eq!(article.byline.as_deref(), Some("王五"));
    assert_eq!(article.published_at.as_deref(), Some("2026-11-11"));
    assert_eq!(article.site_name.as_deref(), Some("示例出版社"));
}

#[test]
fn escapes_markdown_and_tidies_cjk_spacing() {
    let html = format!(
        "<html><body><article><h1>转义</h1>\
         <p>{LONG_P}</p>\
         <p>价格是 5 * 3 = 15，变量 a_b 和 [方括号] 需要转义。\
            中文 之间 的 空格 应该 被去掉，标点 ，前面也不能有空格。</p>\
         <p>{LONG_P}</p></article></body></html>"
    );
    let md = extract_html(&html, &opts()).unwrap().markdown;
    assert!(md.contains("5 \\* 3"), "{md}");
    assert!(md.contains("a\\_b"), "{md}");
    assert!(md.contains("\\[方括号\\]"), "{md}");
    assert!(
        md.contains("中文之间的空格应该被去掉，标点，前面也不能有空格"),
        "{md}"
    );
}

#[cfg(feature = "fetch")]
#[test]
fn gbk_decoding() {
    // "中文标题" in GBK, with a meta charset declaration.
    let mut bytes = b"<html><head><meta charset=gbk><title>".to_vec();
    bytes.extend_from_slice(&[0xd6, 0xd0, 0xce, 0xc4, 0xb1, 0xea, 0xcc, 0xe2]);
    bytes.extend_from_slice(b"</title></head><body></body></html>");
    let text = blitz_reader::decode_html(&bytes, "text/html");
    assert!(text.contains("中文标题"), "{text}");
    // Header charset wins over meta.
    let text = blitz_reader::decode_html(&bytes, "text/html; charset=gb18030");
    assert!(text.contains("中文标题"), "{text}");
}

#[test]
fn hidden_until_js_body_is_recovered() {
    // WeChat-style: article body shipped visibility:hidden/opacity:0 and
    // revealed by JS we do not run. First pass finds ~nothing, retry
    // reveals it. display:none chrome must stay pruned.
    let paragraph = "这是一段足够长的正文内容，用来让评分器确认这里是文章主体而不是导航或者页脚之类的样板文字。";
    let html = format!(
        r#"<!DOCTYPE html><html><head><title>隐藏正文测试</title></head><body>
        <div id="js_content" class="rich_media_content" style="visibility: hidden; opacity: 0;">
        <p>{paragraph}</p><p>{paragraph}</p><p>{paragraph}</p>
        </div>
        <div style="display:none"><p>模板里的隐藏文字不应该出现，长度也足够长足够长足够长足够长。</p></div>
        </body></html>"#
    );
    let article = extract_html(&html, &opts()).unwrap();
    assert!(
        article.markdown.contains("足够长的正文内容"),
        "{}",
        article.markdown
    );
    assert!(
        !article.markdown.contains("模板里的隐藏文字"),
        "{}",
        article.markdown
    );
}

#[test]
fn xiaohongshu_note_from_initial_state() {
    let html = r#"<html><head><title>标题 - rednote</title></head><body>
    <div id="app"></div>
    <script>window.__INITIAL_STATE__={"note":{"noteDetailMap":{"abc":{"note":{
      "title":"装 Genius 一个 Markdown 编辑器就行",
      "desc":"用了都说好\n\n两边对齐\n多列编辑",
      "time":1793445665000,
      "user":{"nickname":"Genius"},
      "tagList":[{"name":"Markdown"}],
      "imageList":[{"urlDefault":"https://sns-webpic.example.com/a.jpg"}],
      "extra":undefined
    }}}}}}</script></body></html>"#;
    let options = Options {
        front_matter: true,
        ..Options::default()
    };
    let article = extract_html(html, &options).unwrap();
    assert_eq!(article.title.as_deref(), Some("装 Genius 一个 Markdown 编辑器就行"));
    assert_eq!(article.byline.as_deref(), Some("Genius"));
    assert_eq!(article.site_name.as_deref(), Some("小红书"));
    assert!(article.markdown.contains("两边对齐"));
    assert!(article.markdown.contains("![](https://sns-webpic.example.com/a.jpg)"));
    assert_eq!(article.images.len(), 1);
    assert!(article.published_at.as_deref().unwrap().ends_with('Z'));
}
