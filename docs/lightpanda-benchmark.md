# Lightpanda 933 页顺序抓取基准对比（2026-12-29）

Lightpanda 官方 Crawler 基准：Go + chromedp 顺序（pool=1）抓
demo-browser.lightpanda.io/amiibo/ 的 933 页（每页 Navigate 等 load、
再等 `a[href]` 出现；内容靠 JS fetch JSON 渲染），AWS m5.xlarge 上
Lightpanda 51.68s / 峰值 27.2MB，Chrome 1 tab 82.83s / 1.3GB。

本机复刻：沙盒（1.5 CPU 配额、走代理出网），Lightpanda 1.0.11
官方二进制走 CDP 同口径（navigate → load → 等链接，另读渲染后
`#name` 验证 JS 真跑了）；blitz-reader 用 `examples/crawl_bench.rs`
进程内顺序 `extract_url`。站点已从 933 页长到 940 页（根页+939），
以下均为 940 页。本地镜像为同站点文件本机 HTTP 服务（图片改指本地
1px 图，消除外网噪声）。

## 结果

| 场景 | Lightpanda 1.0.11 | blitz-reader | 内容 |
|---|---|---|---|
| 官方（AWS，933 页，顺序） | 51.68s，27.2MB | — | JS 渲染后链接 |
| 本地镜像 940 页顺序 | 56.72s（60.3ms/页），峰值 RSS 26MB | **1.42s（1.5ms/页）**，峰值 RSS 18MB | LP: 11,235 链接、0 占位；BR: 0 链接、940 占位 |
| 线上真实站 940 页顺序（沙盒代理） | 281.21s（299ms/页），峰值 RSS 27MB | **99.80s（106ms/页）** | LP: 11,233 链接、0 占位；BR: 10 链接、939 占位 |

## 怎么读这组数字

- **不是同一种工作**。Amiibo 页是 489 字节 JS 壳，正文和链接全靠
  `load.js` fetch JSON 后填。Lightpanda 跑 V8，拿到真实内容；
  blitz-reader 不跑 JS，提取的是占位壳（每页约 55 字）。速度差
  40 倍（本地）/2.8 倍（线上）买的是「不执行页面」。
  对 SSR 文章站（阮一峰/少数派/微信）blitz-reader 拿到的是真内容；
  对 CSR 站它拿不到，这是 JS 评估里已知的边界。
- **Lightpanda 本地 60ms/页是固定成本**：本地镜像无网络噪声仍
  56.7s，与官方线上 51.68s 同量级，说明其顺序抓取瓶颈在
  每页导航/CDP/JS 启动的固定开销，不在网络。官方靠 25 进程
  并行压到 4.81s。
- **blitz-reader 线上首跑 426.94s（454ms/页）输给 Lightpanda**，
  原因不在引擎：每次 `extract_url` 新建 reqwest Client，
  keep-alive 全丢，940 页每页一次经代理的 TCP+TLS 握手。
  改进程级共享 Client（连接池+cookie jar，超时/UA 改为逐请求）
  后线上 99.80s、本地 2.31s→1.42s。图片本地化同样改共享。
  代价：cookie 变进程级会话语义（和浏览器一致）。
- 内存两者同量级（18–27MB），都远低于 Chrome 的 1.3GB。
  二进制体积 Lightpanda 75MB，blitz-reader strip 24MB。
- 成功率：两边 940/940 无失败（blitz-reader 的「成功」是壳提取成功）。

## 复现

```sh
# URL 清单与镜像脚本在 ~/workspace/lightpanda-bench/
cargo run --release --example crawl_bench -- urls.txt        # 线上
cargo run --release --example crawl_bench -- urls-local.txt  # 本地镜像
PYTHONPATH=pylib python3 cdp_crawl.py urls.txt               # Lightpanda CDP
```

## 三方复测（2026-12-29 晚，blitz-reader 加 JS 后）

同沙盒、本地镜像 940 页顺序、全部执行 JS 并产出真实内容
（链接均为 11,235 条）：

| | 耗时 | 每页 | 峰值 RSS |
|---|---:|---:|---:|
| Blood Browser 0.1.12 `markdown -j1` | 6.85s | 7.3ms | ~31MB |
| Lightpanda 1.0.11 CDP 顺序 | 56.39s | 60.0ms | 26MB |
| blitz-reader `--js`（Boa） | 79.60s | 84.7ms | ~37MB |
| blitz-reader 无 JS | 1.63s | 1.7ms | ~22MB |
| Blood `--no-js` | 1.60s | 1.7ms | ~26MB |

读法：无 JS 时 blitz-reader 与 Blood 打平；开 JS 后 Blood 只贵
4.3 倍，blitz-reader 贵 50 倍（Boa 每页冷启动 + 解释执行），
比 Lightpanda 还慢 1.4 倍。JS 档的定位是单篇 CSR 导入补全，
不是批量爬取。

优化后复测（同日）：消除 JS 路径的重复解析（probe 文档也建一遍
Boa 运行时，约 38ms/页）后，blitz-reader `--js` 顺序 44.72s
（47.6ms/页），比 Lightpanda 快 1.26 倍，仍为 Blood 的 6.5 倍；
剩余大头是每页新建 Boa 上下文+绑定安装（约 38ms，沙盒口径），
无上游复用 API。两线程并行 32.36s（沙盒 1.5 CPU 配额封顶，
四线程无增益）。

懒绑定 fork 后复测（同日）：fork blitz-vibey-script 到 vendor/，
把 CSSOM 样式表 API（22KB）、geometry 接口（48KB）、fetch 与
URLSearchParams 改为懒全局 getter，首次访问才解析执行。运行时
创建 38ms→9.9ms/页，940 页顺序 44.72s→17.21s（18.3ms/页），
两线程 12.37s。对照 Blood 6.85s（7.3ms/页）、Lightpanda 56.39s
（60ms/页）：与 Blood 的差距收窄到 2.5 倍。

第二轮优化（同日）：interfaces/style/DOMException/CSS.escape 也改
懒绑定（classList/dataset 用自替换 stub 触发），Boa 关默认
features（去掉 Temporal/Float16/xsum），CSR 壳跳过无 JS 首遍，
外部脚本进程级缓存 60s，prelude 与 fetch chunk 精简。940 页
顺序 17.21s→12.32s（13.1ms/页），两线程 9.86s。剩余构成约：
下载 1.1ms、运行时创建 3.5ms、JS 执行+pump 8ms（Boa 解释
load.js、fetch JSON、DOM 渲染）、提取 0.3ms。顺序档与 Blood
7.3ms/页差 1.8 倍，差距在 Boa 解释执行本身；吞吐档两线程
10.5ms/页。

第三轮优化（2026-12-30）：把「JS 执行+pump 8ms」拆细后发现大头
不是 Boa 解释 load.js（解析+定义 0.4ms、DOM 更新 0.26ms、
fetch+JSON 0.28ms），而是三处懒绑定的漏网与每页必付的解析：
(1) pump 首次 poll 2.4ms——img 的 error 事件无监听也要构造 JS
事件对象，构造时解析全局 `Event` 触发 interfaces 懒 chunk
（6.8KB）整段解析；改成有监听才构造事件对象，pump 降到
0.005ms。(2) fetch chunk 首触 1.5ms——fetch/Headers/Response 改
原生实现、仍懒安装，首触 0.07ms。(3) 每页必付的 bootstrap
eval（window+fonts 1.0ms）、懒 getter 安装脚本（0.8ms）、
prelude shim（0.75ms）：history/shim 改懒 chunk、document.fonts
原生懒构造、getter 与 classList/dataset/CSS.escape stub 全部
原生安装，运行时创建 3.5ms→1.2ms。另修 `el.style` 首触
17ms：style chunk 不再给原型装约 1,200 个 CSS 属性访问器，
Proxy trap 本就能映射 camelCase。940 页顺序 12.32s→5.2–5.9s
（5.5–6.2ms/页，中位约 5ms，链接仍 11,235），同条件交错复测
Blood markdown -j1 为 6.6–6.7s（7.0–7.2ms/页）——顺序档已
低于 Blood，不需要跨页复用 Boa 上下文（其收益上限只剩运行时
创建约 1.2ms，且全局/原型污染无法干净隔离）。剩余构成约：
下载 1.0ms、fetch JSON 的 HTTP 往返约 1.1ms（本地 python
服务器 HTTP/1.0 每请求新建连接，Blood 同样要付）、运行时
创建 1.2ms、脚本执行约 1.1ms、resolve 0.45ms、提取 0.3ms。

第四轮（2026-12-30 上午）：console 与 boa_runtime 扩展
（atob/TextEncoder/structuredClone/queueMicrotask/URL）改懒
chunk，sync fetch 加分阶段计时。940 页顺序 5.34–5.61s
（5.7–6.0ms/页），交错复测 Blood 7.02s（7.5ms/页），两线程
4.69s。剩余大头：Boa 上下文创建约 1.0ms、页面下载与 fetch
JSON 各约 0.9ms（本地服务器新建连接）、脚本+渲染约 1.3ms。
fat LTO 试编译在沙盒 10 分钟未完成，放弃。
