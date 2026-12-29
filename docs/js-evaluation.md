# JS 渲染评估：blitz-vibey-script（2026-12-29 实测）

结论先行：**能跑真实框架，但现在不建议默认接入**。适合做成默认关闭的
opt-in feature，且只在无 JS 提取正文太少时作为重试路径。理由和数字如下。

评估对象：DioxusLabs/blitz @ `5a130bc`（2026-12-22）的
`packages/blitz-vibey-script`（约 6,500 行 Rust + bootstrap JS），
Boa 引擎为 DioxusLabs 的 git fork（rev `781f6b13`）。spike 代码在
`~/workspace/blitz-js-spike`（未入库）。

## 能做什么（实测通过）

- 合成页面：`innerHTML`、`createElement`/`appendChild`、`querySelector`、
  `setTimeout`（虚拟时钟快进）、Promise 微任务、`<script type="module">`。
- `fetch()` 存在（bootstrap JS 实现，底层走同步 `ScriptFetcher`）：
  fetch JSON 接口再渲染正文的 CSR 模式跑通，前提是 fetcher 能供数。
- Preact 10 UMD 从 CDN 拉取后渲染文章结构（标题/段落/列表/表格）成功，0 错误。
- React TodoMVC（真实 React bundle，234 KB 脚本）渲染出完整 UI 文本，
  release 耗时 0.30 秒；仅站点的 base.js 因 `XMLHttpRequest` 未定义报错，
  不影响 React 本体。
- 死循环可控：`runtime_limits_mut().set_loop_iteration_limit()` 能打断
  `while(true){}`，JS 无法 catch，文档之后仍可用。Boa 是纯 Rust 解释器
  （无 JIT），脚本没有文件系统访问；`document_may_load` 阻止远程页面读
  `file:` URL。

## 缺什么（实测报错）

全局 API 缺口会让不少真实 bundle 在启动期就抛错：

| API | 状态 | 实测影响 |
|---|---|---|
| `localStorage` / `sessionStorage` | 未定义 | react.dev、vuejs.org、angular.dev 内联脚本报错 |
| `performance` | 未定义 | angular.dev 主 bundle 直接挂掉 |
| `XMLHttpRequest` | 未定义 | TodoMVC base.js 报错 |
| `matchMedia` | 未定义 | 主题/响应式脚本常见依赖 |
| `IntersectionObserver` / `MutationObserver` | 未定义 | 懒加载/动画常见依赖 |
| `Worker` | 未定义 | — |
| `fetch` / `history` / `location` / `navigator` / `requestAnimationFrame` | 有 | — |

另外两个结构性问题：

- **模块图和动态 fetch 供数**：`ScriptFetcher` 是同步接口，默认只支持
  `file:`/`data:`。预取顶层 `<script src>` 供不到 ES module 的 import
  （vuejs.org 的 app.js 就因此失败），也供不到运行时拼出的接口 URL。
  接入时必须自写同步 HTTP fetcher（在 `spawn_blocking` 线程里跑
  reqwest blocking，带超时/大小上限/协议白名单），blitz 官方 browser
  app 目前也只是预取顶层脚本。
- **SSR 页面跑 JS 可能变差**：react.dev 正文字符 35,869 → 25,991
  （水合过程改动了 DOM），还多花 2.8 秒（release）。文章站大多 SSR
  （为了 SEO），无差别跑 JS 是负收益；正确姿势是先无 JS 提取，
  正文太少才重试 JS 并取更优结果。

真实站点结果（release，预取顶层脚本 + 虚拟时钟 pump）：

| 站点 | 脚本量 | 正文字符变化 | 耗时 | 结果 |
|---|---|---|---|---|
| react.dev 文档 | 11 个 / 1,286 KB | 35,869 → 25,991 | 2.80s | 水合后变少，1 条错误 |
| angular.dev | 1 个 / 1,357 KB | 97,775 → 97,775 | 2.01s | `performance` 未定义，bundle 挂掉 |
| vuejs.org 文档 | 3 个 / 30 KB | 27,705 → 27,705 | 0.36s（debug） | module import 供不到数 |
| TodoMVC React | 2 个 / 234 KB | 59 → 121 | 0.30s | CSR 渲染成功 |
| 知乎问题页 | — | 33 → 33 | — | 403 反爬，与 JS 无关 |

## 代价

- **体积**：spike release 二进制 46 MB（strip 37 MB），对比 blitz-reader
  29 MB（strip 23 MB），增量约 **+14 MB**。Cargo.lock 新增 67 个 crate 名
  （Boa 全家桶 + temporal/ICU calendar 等）。移动端不可接受，
  桌面端也只能 feature 门控。
- **git 依赖**：`blitz-vibey-script` 的 Cargo.toml 是 `publish = false`，
  不在 crates.io；Boa 也是 git fork。接入意味着 blitz-dom/html/traits
  必须一起切到同一 git rev（否则两份 blitz-dom 类型不兼容），
  blitz-reader 从此不能发布 crates.io，升级靠手动跟 rev。
- **编译时间**：spike 首次 debug 构建约 7 分钟、release 约 13 分钟
  （沙盒 1.5 核；开发机更快，但 Boa 的增量编译成本是实打实的）。
- **接入改造**：`ScriptDocument` 不交出内部 `BaseDocument` 所有权，
  提取层 `Ctx` 要从持有改为借用；再加同步 fetcher、脚本总量/单脚本
  大小上限、总时限、错误收集。约半天量级。
- **安全边界**：执行不可信 JS 必须默认关闭、显式 opt-in；
  fetcher 只允许 http/https/data 并限大小/超时（防 SSRF 和内网探测，
  服务端场景尤其）；loop limit 必设；内存没有硬上限 API，
  大分配脚本靠进程隔离兜底（CLI 无所谓，嵌入 Genius 要考虑）。

## 建议

1. **现在**：不接。文章类站点 SSR 占绝大多数，当前提取已覆盖；
   CSR 页面里能被 vibey 救回的比例，受 localStorage/performance/XHR
   缺口限制，还不值 +14 MB 和 git 依赖。
2. **触发条件**：vibey 发布到 crates.io，或补齐 localStorage /
   performance / XHR 后，重新评估。
3. **若现在就要**：做默认关闭的 `js` feature + CLI `--js`，
   策略为「无 JS 提取正文低于阈值才重试 JS、取更优者」，
   blitz 依赖全切 git rev 锁定。移动端不启用。
4. **替代路线**：外部 headless Chromium 作可选后端，兼容性最好，
   但部署和体积代价最高，只适合服务端/桌面工具场景。
