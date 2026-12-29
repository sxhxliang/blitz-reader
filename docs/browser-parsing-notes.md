# 对照 Blitz 浏览器（apps/browser）的解析路径

2026-12-29 对照 blitz @ `5a130bc` 的 `apps/browser/src/document_loader.rs`
与 `packages/blitz-net`，逐项比 blitz-reader 的实现。结论：骨架一致
（fetch → `from_markup` → resolve），浏览器为交互浏览做的事（缓存、
历史、favicon、错误页、abort）提取场景不需要；有四处值得借鉴，已落地。

## 浏览器怎么做

1. **网络层**：`blitz-net::Provider`（reqwest）统一管主文档和全部子资源。
   特性：cookie jar（`cookies` feature）、HTTP 磁盘缓存（`cache`，
   私有缓存模式）、http2、每 host 并发上限 6、abort signal、
   `data:`/`file:` scheme。无超时、无大小上限，UA 是写死的 Firefox 81。
2. **解码**：`String::from_utf8_lossy`，不做 charset 嗅探——
   GBK 页面在浏览器里是乱码，我们的 BOM/Content-Type/meta 嗅探比它强。
3. **解析配置**：`DocumentConfig { viewport: None（窗口决定）, net_provider:
   全子资源, navigation/shell provider, 共享 font_ctx, abort_signal,
   style_threading: Parallel }`，`HtmlDocument::from_markup`。
   blitz-dom features：`woff, parallel-construct, floats, text-transform-icu,
   scrollbars`（+ dioxus-native 的 svg/system-fonts）。
4. **JS**（`javascript` feature，默认关）：`ScriptDocument::from_markup`，
   用同一 net provider 预取顶层外部脚本（cookie/缓存生效），
   `MapFetcher` 供数、fallback 到 `DefaultScriptFetcher`（file/data），
   `execute_scripts()` 后靠事件循环 poll 驱动 timers；错误只打日志。
5. **周边**：`find_title_node()` 取标题、`favicon_url()`、404/错误合成页、
   导航时 abort 上一加载、历史记录。

## 对照与处置

| 项 | 浏览器 | blitz-reader（对照前） | 处置 |
|---|---|---|---|
| cookie | cookie jar | 无 | **已借鉴**：reqwest `cookies` + 每次提取一个临时 jar（主文档/样式表/图片共用逻辑），应付「设 cookie 再跳转」的站点 |
| http2 | 开 | 关 | **已借鉴**：reqwest `http2` feature |
| data: 子资源 | Provider 解码 | 样式表 provider 直接拒绝 | **已借鉴**：`data:` 样式表本地解码（percent/base64），不走网络 |
| floats 布局 | 开 | 关 | **已借鉴**：blitz-dom `floats` feature，浮动栏的几何评分更准；Wikipedia 输出逐字不变 |
| style threading | Parallel | Sequential（默认） | **已借鉴**：`StyleThreading::Parallel`，大页面样式计算走 Stylo rayon 池 |
| charset 解码 | UTF-8 lossy | BOM/CT/meta 嗅探 | 我们更强，保留 |
| 超时/大小上限 | 无 | 页面 30s/10MB、样式表 6s/3MB | 我们更适合提取，保留 |
| 子资源范围 | 全部（图片/字体/iframe） | 只抓样式表 | 提取只需要 URL，保留拒绝策略 |
| 磁盘缓存 | http-cache | 无 | 一次性提取不需要，不借鉴 |
| 每 host 并发 6 | 有 | 图片全局 8 | 影响小，未做；批量抓取场景再考虑 |
| abort/历史/favicon/错误页 | 有 | 无 | 交互浏览专属，不借鉴 |
| JS 预取模式 | 预取顶层脚本 + MapFetcher | 未接 JS | 与 spike 做法一致；module 图/fetch 供数问题浏览器也没解决，见 `js-evaluation.md` |
| UA | Firefox 81 写死 | Firefox 128 可配 | 我们更新，保留 |

代价：Cargo.lock 324 → 337 条（h2、cookie_store 等）。
验证：全套测试通过（新增 data: 解码单测），clippy 零警告，
Wikipedia 连跑 4 次输出一致（156k/143k 两种正文长度是样式表到达
时机造成的脚注回链显隐差异，与本次改动无关；当前稳定在隐藏版）。
