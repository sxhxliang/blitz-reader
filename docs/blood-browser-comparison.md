# 对比 Blood Browser（context-dot-dev/blood-browser，2026-12-29）

就是微信那篇《融资 900 万美金，8 个人做出 26 MB 的 AI 浏览器》的主角。
结论先行：**它和 blitz-reader 不是同一物种**。它是完整浏览器
（自研语言 Blood 写了约 36.6 万行：HTML/CSS/布局/绘制/JS 引擎/TLS
全自研，WPT testharness 71%、test262 99.4%），blitz-reader 是
3,800 行的正文提取库。真要比的是它和 Lightpanda/Chrome；
blitz-reader 只在「SSR 文章页转 Markdown」这一格和它重叠。

## 同环境实测（沙盒 1.5 CPU，Blood Browser 0.1.12 官方二进制）

amiibo 本地镜像 940 页顺序（同 Lightpanda 基准的站点）：

| | 耗时 | 每页 | 峰值 RSS | 内容 |
|---|---:|---:|---:|---|
| Blood `links -j1`（JS 开） | 6.82s | 7.3ms | ~31MB | 真实链接 |
| Blood `markdown -j1`（JS 开） | 6.76s | 7.2ms | ~31MB | 渲染后 Markdown（标题 Sandy） |
| Blood `markdown --no-js -j1` | 1.49s | 1.6ms | ~26MB | 占位壳 |
| blitz-reader 顺序提取 | 1.42s | 1.5ms | 18MB | 占位壳 |
| Lightpanda CDP 顺序 | 56.72s | 60.3ms | 26MB | 真实链接 |

官方数字（8 核 EPYC、无网络、933 页顺序）：Blood 3.77s/27.9MB PSS，
Chrome headless shell 14.49s/964MB。沙盒里 Blood 6.82s 对得上量级
（CPU 配额低得多）。**顺序抓取它比 Lightpanda 快约 8 倍**，
因为 Lightpanda 每页有约 60ms 固定开销，Blood 约 7ms。
注意 Blood `-j8` 在沙盒反而 53s/173MB（1.5 CPU 配额 + 本地
python 服务器是瓶颈，不代表其并行能力；官方真实页 8 并发
22.9 页/秒开 JS、334 页/秒关 JS）。

关 JS 时 Blood 与 blitz-reader 速度打平（1.6 vs 1.5ms/页）——
两边都是「解析+样式+布局+转换」，没有秘密。Blood 的本事是
**开 JS 只贵 4.5 倍**，且拿到真内容。

## 真实文章页 Markdown（线上，沙盒代理，Blood 需显式 --proxy）

| 页面 | Blood `--main-only` | blitz-reader |
|---|---|---|
| 阮一峰周刊 | 13,264 字、50 图、129 链接，30s（等 settle+网络） | 12,543 字、50 图、77 链接 |
| MDN table | 62,824 字（导航没切掉，含 skip links） | 34,816 字（正文隔离干净） |
| 微信文章 | 90s 超时（4.45MB 经代理太慢，未定论） | 10,400 字、10 图（本地提取 41ms） |

Blood 的 markdown 是整页转换 + main-only 启发式，MDN 上明显不如
Readability 式评分干净；阮一峰上两者接近，Blood 链接更全。
它没有 front matter/作者日期结构化元数据（有单独 metadata 命令）、
没有图片本地化、没有 GBK 等编码嗅探的公开说明（WHATWG 编码全支持，
见架构文档 html.decode）。

## 逐项对照

| | Blood Browser | blitz-reader | Lightpanda |
|---|---|---|---|
| 定位 | 完整无头浏览器 | 正文提取库/CLI | 无头浏览器 |
| 语言/引擎 | 自研 Blood + 自研 JS | Rust + Blitz（Stylo/Taffy/Parley） | Zig + V8 |
| 代码量 | ~36.6 万行 | ~3,800 行 | 未统计 |
| 二进制 | 27MB 单文件 | 24MB strip | 75MB |
| JS | 有，test262 99.4% | 无（Boa 评估过未接） | 有，V8 |
| 截图/PDF/CDP/WebDriver/MCP | 全有 | 无 | CDP 有 |
| Markdown | 整页转换+main-only | 评分提取+front matter+图片本地化 | dump markdown |
| 顺序抓取固定开销 | ~7ms/页 | ~1.5ms/页（无 JS） | ~60ms/页 |
| 许可证 | MIT | 未定（未发布） | AGPL-3.0 |
| 成熟度 | 0.1.12，pre-alpha 语言、TLS 未审计 | 个人项目 | beta，1.0.11 |

## 对我们的启示

1. **CSR 缺口有现成解法且便宜**：Blood 关 JS 与我们打平、开 JS
   7ms/页。若 Genius 要抓 JS 渲染页，子进程调用 Blood（MIT、
   单文件 27MB）比自接 Boa（+14MB、API 缺口、git 依赖）划算得多；
   也可以只在无 JS 提取正文太少时 fallback 调它。
2. **它的 markdown 主体隔离弱**，我们的评分提取在文章页仍有价值；
   理想组合是 Blood 渲染 → 拿渲染后 HTML → blitz-reader 提取，
   两边各做擅长的。
3. 顺序抓取固定开销它做到了 7ms，说明「每页一进程」不是原罪，
   Lightpanda 的 60ms 是其 CDP/导航路径的固定成本。
4. 风险：Blood 语言 pre-alpha、TLS 未审计（官方明说别放秘密）、
   0.1.x 快速迭代、Windows 实验性。作可选外部工具可以，
   作核心依赖要慎重。

## 复测更新（2026-12-30）

blitz-reader 已接入 Boa 执行 JS（opt-in `js` feature，懒绑定
fork），并完成三轮优化（细节见 `docs/lightpanda-benchmark.md`
第三轮）：amiibo 940 页顺序开 JS 为 5.2–5.9s（5.5–6.2ms/页，
链接 11,235），同条件交错复测 Blood `markdown -j1` 为
6.6–6.7s（7.0–7.2ms/页）。上文「开 JS 只贵 4.5 倍、CSR 缺口
靠子进程调 Blood」的结论在顺序抓取这一格已被推翻：本地镜像
口径下自接 Boa 已更快，且不需要跨页复用上下文。Blood 的完整
浏览器能力（截图/PDF/CDP、真实站点兼容性）仍是另一物种，
那部分对照不变。
