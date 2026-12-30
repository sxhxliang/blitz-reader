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

#[test]
fn lazy_bindings_load_on_access() {
    // CSSOM, geometry, URLSearchParams and fetch are lazy chunks in the
    // vendored blitz-vibey-script fork; first access must install them.
    let html = r#"<html><head><title>lazy</title><style>p{color:red}</style></head>
    <body><div id="root">占位</div><script>
      var out = [];
      out.push(new URLSearchParams("a=1").get("a"));
      out.push(typeof fetch);
      out.push(typeof Headers);
      out.push(new DOMMatrix("translate(3px, 4px)").e);
      out.push(new DOMRect(0, 0, 10, 20).width);
      out.push(typeof MessageChannel);
      out.push(document.styleSheets.length);
      out.push(typeof CSSStyleSheet);
      out.push(document.body.getBoundingClientRect().width >= 0);
      console.log("lazy console");
      out.push(new URL("https://example.com/a?b=1").hostname);
      out.push(new TextEncoder().encode("ab").length);
      out.push(atob(btoa("xy")));
      out.push(structuredClone({n: 7}).n);
      document.getElementById("root").innerHTML =
        "<article><h1>懒绑定结果</h1><p>" + out.join(" ") +
        " 这是一段足够长的正文，用来确认懒加载的绑定在首次访问时正确安装，" +
        "并且提取器能拿到脚本渲染后的内容。继续补充细节让它更像文章。</p></article>";
    </script></body></html>"#;
    let options = Options {
        javascript: JsMode::Always,
        base_url: Some("https://example.com/".into()),
        ..Default::default()
    };
    let article = extract_html(html, &options).expect("extract");
    assert!(
        article
            .markdown
            .contains("1 function function 3 10 function 1 function true"),
        "{}",
        article.markdown
    );
}

#[test]
fn lazy_shims_and_native_fetch() {
    // Shims (localStorage/performance/...), history, document.fonts,
    // classList/dataset, CSS.escape and el.style are lazy/native in the
    // vendored runtime; fetch/Headers/Response are native. First access
    // must install each with the same surface as before.
    let html = r#"<html><head><title>lazy2</title></head>
    <body><div id="root" class="a">占位</div><script>
      var out = [];
      localStorage.setItem("k", "v");
      out.push(localStorage.getItem("k"));
      out.push(typeof performance.now());
      out.push(matchMedia("(min-width: 1px)").matches);
      out.push(typeof IntersectionObserver);
      out.push(typeof Worker);
      out.push(typeof queueMicrotask);
      history.pushState({}, "", "/next");
      out.push(location.pathname);
      out.push(document.fonts.status);
      out.push(document.fonts.check("12px serif"));
      var root = document.getElementById("root");
      root.classList.add("b");
      out.push(root.className);
      root.dataset.fooBar = "x";
      out.push(root.getAttribute("data-foo-bar"));
      out.push(CSS.escape("a.b"));
      root.style.color = "red";
      out.push(root.style.color);
      out.push("color" in root.style);
      out.push(getComputedStyle(root).color);
      var h = new Headers([["X-A", "1"], ["x-a", "2"], ["B", "3"]]);
      out.push(h.get("x-a"));
      out.push([...h.keys()].join(","));
      out.push(h instanceof Headers);
      var r = new Response('{"n": 42}', { status: 201, headers: h });
      out.push(r.status, r.ok, r.headers.get("b"), r instanceof Response);
      var clone = r.clone();
      (async function () {
        var data = await r.json();
        out.push(data.n, r.bodyUsed);
        out.push(await clone.text());
        var fetched = await fetch("data:application/json,%7B%22m%22%3A7%7D");
        out.push(fetched.status, (await fetched.json()).m);
        root.innerHTML =
          "<article><h1>懒绑定二</h1><p>" + out.join(" ") +
          " 这是一段足够长的正文，用来确认懒加载与原生 fetch 在首次访问时正确安装，" +
          "并且提取器能拿到脚本渲染后的内容。继续补充细节让它更像文章。</p></article>";
      })();
    </script></body></html>"#;
    let options = Options {
        javascript: JsMode::Always,
        base_url: Some("https://example.com/post".into()),
        ..Default::default()
    };
    let article = extract_html(html, &options).expect("extract");
    assert!(
        article.markdown.contains(
            "v number false function function function /next loaded true a b x a\\\\.b \
             red true rgb(255, 0, 0) 1, 2 b,x-a true 201 true 3 true 42 true \
             {\"n\": 42} 200 7"
        ),
        "{}",
        article.markdown
    );
}

#[test]
fn event_listeners_still_fire() {
    // Event objects are only constructed when a listener runs (the
    // no-listener path must not load the interfaces chunk); listeners
    // for DOMContentLoaded/load and onload must still fire, and
    // stopPropagation must still stop the bubble to window listeners.
    let html = r#"<html><head><title>events</title></head>
    <body><div id="root">占位</div><script>
      var out = [];
      window.addEventListener("DOMContentLoaded", function () {
        out.push("window-dcl");
      });
      document.addEventListener("DOMContentLoaded", function (e) {
        out.push("dcl:" + e.type + ":" + (e.target === document));
        e.stopPropagation();
      });
      window.addEventListener("load", function () { out.push("load"); });
      window.onload = function () { out.push("onload"); };
      setTimeout(function () {
        document.getElementById("root").innerHTML =
          "<article><h1>事件结果</h1><p>" + out.join(" ") +
          " 这是一段足够长的正文，用来确认事件监听在懒构造事件对象后仍然触发，" +
          "并且提取器能拿到脚本渲染后的内容。继续补充细节让它更像文章。</p></article>";
      }, 10);
    </script></body></html>"#;
    let options = Options {
        javascript: JsMode::Always,
        base_url: Some("https://example.com/".into()),
        ..Default::default()
    };
    let article = extract_html(html, &options).expect("extract");
    assert!(
        article
            .markdown
            .contains("dcl:DOMContentLoaded:true load onload"),
        "{}",
        article.markdown
    );
    assert!(
        !article.markdown.contains("window-dcl"),
        "{}",
        article.markdown
    );
}
