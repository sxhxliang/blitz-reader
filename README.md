# blitz-reader

网页正文自动读取 → Markdown 文档。基于 [Blitz](https://github.com/DioxusLabs/blitz)
（`blitz-dom` + `blitz-html`，不带渲染器和窗口）做 HTML 解析、CSS 样式计算和布局，
在此之上做 Readability 式正文评分和 DOM → Markdown 转换。

## 为什么用 Blitz，而不是普通 HTML 解析器

普通解析器（html5ever / scraper）只能看到标签和 class 名。Blitz 把页面真正
「渲染」了一遍（样式计算 + 布局，不出图），于是提取时多了两个信号：

- **计算后的可见性**：`display:none` 的子树直接丢弃，哪怕隐藏规则写在外部样式表里；
  `visibility:hidden` / `opacity:0` 同样丢弃，但首遍正文不足 200 字时会把这类
  「等 JS 显示」的子树当正文重试（微信文章即如此，`display:none` 模板仍剪掉）；
  正文根本不进 DOM 的页面走站点专用提取器（小红书/RedNote 笔记从
  `__INITIAL_STATE__` 取标题/正文/图片，须用 App 分享链接、带
  `xsec_token`，token 不写入输出）；
- **布局几何**：180px 宽的栏就是侧边栏、700px 宽的栏就是正文栏，
  不管它的 class 叫什么。

代价是依赖体积：Blitz 带 Stylo（Servo 样式引擎）、Taffy（布局）、Parley（文本），
`Cargo.lock` 共 338 个包（含本包），release 二进制 30MB（strip 后 24MB，沙盒实测）。
只做正文提取的话这是笔不小的体积账，接入桌面/移动应用前请先掂量
（见文末「已知限制」）。

## 用法

### CLI

```bash
cargo build --release

# URL -> Markdown 文件（带 YAML front matter）
./target/release/blitz-reader https://www.ruanyifeng.com/blog/2025/01/weekly-issue-333.html -o weekly.md

# 图片本地化：下载到 weekly.assets/ 并改写为相对路径（--images-dir 可指定目录）
./target/release/blitz-reader https://www.ruanyifeng.com/blog/2025/01/weekly-issue-333.html --localize-images -o weekly.md

# 本地 HTML / stdin
./target/release/blitz-reader page.html --base https://example.com/ > page.md
curl -s https://example.com/post | ./target/release/blitz-reader - --base https://example.com/post

# 客户端渲染页面：正文太少时自动执行 JS 重提（需 --features js 构建）
cargo build --release --features js
./target/release/blitz-reader https://example.com/spa --js

# JSON（元数据 + markdown）
./target/release/blitz-reader https://example.com/post --json
```

选项：`--no-frontmatter`、`--no-title`、`--timeout`、`--css-timeout`、
`--viewport 1280x900`、`--user-agent`、`--localize-images`、`--images-dir`、
`--system-fonts`、`--js`、`--js-always`、`--js-timeout`。
`blitz-reader --help` 看全部。
性能：本地提取中位 9–121ms（默认不做系统字体文本排版，见
`docs/performance.md`），线上耗时主要在下载和等外部样式表。

### 库

```rust
// 已有 HTML（不抓外部样式表，内联 <style> 仍然生效）
let article = blitz_reader::extract_html(html, &blitz_reader::Options {
    base_url: Some("https://example.com/post".into()),
    front_matter: true,
    ..Default::default()
})?;
println!("{}", article.markdown);

// 直接抓 URL（下载页面 + 外部样式表，GBK 等编码自动识别）
let mut article = blitz_reader::extract_url("https://example.com/post", &Default::default()).await?;

// 图片本地化：下载到 post.assets/，Markdown 改写为相对路径
let report = blitz_reader::localize_images(
    &mut article,
    std::path::Path::new("post.assets"),
    "post.assets/",
    &Default::default(),
    &Default::default(),
).await?;
```

`Article` 含标题、作者、摘要、站点、语言、发布时间、canonical、标签、封面图，
以及正文 Markdown、图片 URL 列表和链接列表。关掉默认 `fetch` feature
（`default-features = false`）只保留 HTML → Markdown，适合已有自己网络层的应用嵌入。

## 提取与转换能力

- **正文定位**：语义标签（`article`/`main`）快速路径 + 文本块投票评分
  （段落长度、标点、代码/表格/图片加分，链接密度与 boilerplate class 名扣分，
  布局宽度修正），胜出容器再做兄弟节点扩展（标题、配图不落单）。
- **元数据**：OpenGraph / Twitter Card / meta / JSON-LD / `<time>` / `rel=author`，
  标题自动去掉站点后缀（`… - Wikipedia`、`… | MDN`）。
- **Markdown 转换**：标题、段落、嵌套/任务列表、引用、带语言的围栏代码块、
  GFM 表格（colspan/rowspan 展开、对齐、单元格内链接/列表/`<br>`）、
  figure/figcaption、定义列表、details/summary、分割线。
- **图片**：`srcset` 取最大候选、`<picture>`、懒加载属性
  （`data-src`/`data-original`/`data-lazy-src`）、链接包裹图片、视频封面；
  1×1 跟踪像素和占位图丢弃。
- **链接**：相对地址按最终 URL（及页面 `<base href>`）解析，`javascript:`
  等伪链接剥掉只留文字，页内锚点保留 `#fragment`（脚注引用可用）。
- **公式**：KaTeX / MathJax 的 TeX 注解还原为 `$…$` / `$$…$$`。
- **中文排版**：去掉 HTML 换行在汉字间引入的空格和标点前空格。
- **图片本地化**：`--localize-images` 把正文图片和封面下载到
  `<文档名>.assets/` 并改写为相对路径（`--images-dir` 可指定目录，
  引用路径自动算相对位置）。8 路并发、带原文 Referer 过防盗链、
  按文件魔数校验格式（.jpg 地址实际是 WebP 也能纠正、防盗链 HTML 页判失败）、
  文件名带 URL 哈希（重跑复用已有文件）；单张失败保留远程链接并报告，
  不拖垮整篇。
- **抓取**：HTTP 重定向 + `<meta refresh>` 跳转、超时、10MB 上限、
  BOM / Content-Type / `<meta charset>` 编码嗅探（GBK 页面不乱码）。
  请求带完整的浏览器导航头（`Sec-Fetch-*`、`Upgrade-Insecure-Requests`），
  撞上已知 WAF 挑战页（掘金 "Please wait"、微信「环境异常」、Cloudflare
  "Just a moment" 等）或空内容时隔 2 秒、4 秒自动重试，挑战种下的
  cookie 经共享 jar 带上——这类拦截多为按 IP 间歇触发。
  子资源只抓样式表（带超时和 3MB 上限），图片/字体/iframe 不下载——
  提取只需要它们的 URL 和属性。

## 中文平台实测（2026-12-30，沙盒数据中心 IP）

同批真实文章链接、同一出口 IP，与 Blood Browser、Lightpanda 对照：

| 平台 | blitz-reader | Blood Browser | Lightpanda |
|---|---|---|---|
| 微信公众号 | ✅ 11,836 字、10 图（无 JS） | ❌「环境异常」验证页 | ❌ 0 字 |
| 小红书笔记 | ✅ 全文 + 3 图（App 分享链接） | ⚠️ 只有标题，超时 | ❌ 0 字 |
| 掘金 | ✅ 全文（导航头 + 挑战重试后连续 3 次成功） | ✅ 全文，90s 超时才返回 | ✅ 全文，5.5s |
| 知乎专栏 | ❌ 403 | ❌ 落地页文案 | ❌ 落地页文案 |
| CSDN | ❌ 521 | ❌ 0 字 | ❌ 0 字 |

知乎、CSDN 是 IP 级反爬（数据中心 IP 被硬拦，换引擎、开 JS 都救不了），
在普通宽带 IP 上预计可用；TLS 指纹模拟（JA3/JA4）未做，本机仍频繁撞
掘金挑战时再考虑。

## 已知限制

- **JavaScript 默认不执行**，`js` feature 构建后可用 `--js` 开启
  （`JsMode::Auto`：正文太少时才跑脚本重提，SSR 页零成本；`--js-always`
  总是先跑）。引擎是 Boa（`blitz-vibey-script` 的本地 fork 在 `vendor/`，
  做了懒绑定：CSSOM/geometry/URLSearchParams/history/shim 首次访问才
  解析，fetch/Headers/Response 为原生实现、同样懒安装；
  blitz 三件套仍由 `[patch.crates-io]` 钉住同一 git rev），二进制 strip 后
  24MB→38MB。已补 localStorage/performance/matchMedia/Observer 等
  启动期 shim，外部脚本并行预取、页面 `fetch()`/module import 走共享
  HTTP 客户端，死循环由迭代上限切断。实测 amiibo 940 页本地顺序
  5.3–5.6s（5.7–6.0ms/页，链接 11,235 条；同条件交错复测
  Blood Browser markdown -j1 为 7.0ms/页）——顺序档已低于 Blood。XHR 未实现，
  评估与数字见 `docs/js-evaluation.md`。
- **Blitz 仍是 beta**（本项目锁定 `=0.3.0-beta.8`）。个别站点的 CSS 会让
  Taffy 布局 panic（实测 github.com）；已用 `catch_unwind` 兜底并降级为
  无外部样式表重试，提取不中断，但几何评分会失效。
- 论坛/评论页会把回复一并提取（V2EX 实测回复以表格形式出现）；
  这类页面没有单一「正文」，属预期行为。
- **Cookie 是进程级会话**：HTTP 客户端进程内共享（连接池复用，顺序抓取快一个量级），
  cookie jar 也随之进程级保留——同一进程里先抓的站点设的 cookie，后续提取会带上，
  登录态/追踪 cookie 不会按篇隔离。嵌入长驻应用（如 Genius）时须知悉这一语义。
- 抓取层不拦截内网地址（本地 CLI 读内网页面是正当用途）。
  若把 `extract_url` 放到服务端供他人调用，须自行加 SSRF 防护。

## 实测样本

`samples/`（本地生成、未入库）下是真实站点输出：Wikipedia（信息框表格、脚注）、MDN（文档站）、
Rust Blog（代码块）、阮一峰周刊（50 张图）、少数派、V2EX、docs.rs、GitHub 仓库页；
`samples/localized/` 是图片本地化后的版本（阮一峰 50 张图全部落盘、引用逐一核对存在）。

## 测试

```bash
cargo test            # 提取/转换/编码/图片本地化测试
cargo clippy --all-targets
```
