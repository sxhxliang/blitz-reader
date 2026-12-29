# 性能分析（2026-12-29，沙盒 1.5 CPU 配额，release）

结论：提取本身已经很快，本地 HTML 中位 **9–121ms**；线上耗时主要花在
下载和等外部样式表。最大的优化是关掉系统字体文本排版，单项提速 10–35 倍。

## 本地提取（无网络，10 次中位）

| 页面 | HTML | 正文 | 优化前 | 现在 |
|---|---|---|---|---|
| Wikipedia Rust | 1,061 KB | 156,323 字 | 2,283ms | **121ms** |
| MDN table | 242 KB | 38,887 字 | 1,105ms | **32ms** |
| 阮一峰周刊 | 163 KB | 12,529 字 | 564ms | **30ms** |
| 少数派 | 128 KB | 9,689 字 | 192ms | **10ms** |
| Rust Blog | 39 KB | 14,699 字 | 604ms | **9ms** |

复现：`cargo run --release --example bench -- page.html 10`；
分阶段：`BLITZ_READER_TIMING=1`（download/parse/resolve/metadata/score/convert）。

## 热点在哪

优化前分阶段（Wikipedia 本地）：parse 80ms、resolve 2,070ms、
metadata 6ms、score 18ms、convert 27ms。我们自己的代码（评分+转换）
只占约 2%，成本几乎全在 Blitz 的 resolve。

resolve 内部（blitz-dom `log-phase-times` 实测）：style 8.5ms、
construct（盒构建）620ms、pconstruct（inline layout，即 Parley 对每段
文本做字体回退+整形）1,600ms、layout 本身 9.4ms。
**文本整形是绝对热点**，而提取只需要盒宽和计算可见性，不需要字形度量。

## 已落地的优化

1. **默认不加载系统字体**（`Options.system_fonts = false`，CLI
   `--system-fonts` 可开）：空字体集合做布局，inline 宽度不按真实字形
   计算。5 个样本页输出与开字体时逐字相同，线上 6 个站点正文字数/
   图片/链接数不变。风险是 shrink-to-fit 盒（float/inline-block/
   表格单元格按内容定宽）的几何评分可能偏差，遇到怪页面可开回。
   单项提速：Wikipedia 1,855→121ms、MDN 1,085→32ms、Rust Blog 279→9ms。
2. **共享 FontContext**（浏览器同款）：进程级单例克隆给每个文档，
   不再每页扫描系统字体集合（沙盒装了约 1,900 个字体）。
   开字体模式下提速 7%–57%。
3. **parallel-construct + StyleThreading::Parallel**：盒构建和样式
   遍历走 rayon。沙盒 CPU 配额低看不出收益，真实多核机器上
   construct/pconstruct 是可并行的大头。

## 线上耗时构成（release，沙盒网络）

以 MDN 为例：download 0.44s、等 18 个外部样式表约 1.2s、
resolve 本身 0.82s（开字体时）→ 现在 resolve+css-wait 主要剩等 CSS。
阮一峰：download 0.69s、resolve+css 0.015s。少数派 download 1.5s 量级。
即：**线上瓶颈是网络**（主文档 + 样式表往返），不是计算。
样式表等待上限默认 6 秒（`--css-timeout`），慢站会吃满；
提取质量（隐藏元素剪枝）与等待时长的取舍在调用方。

## 其他数字

- 峰值内存：Wikipedia 线上提取约 50 MB RSS。
- 二进制：release 30 MB，strip 24 MB；冷启动（--help）8ms。
- 首次提取比稳态贵约 20–40ms（字体集合/线程池初始化），
  进程内复用时摊薄；CLI 单页也要付。
- 编译：首次 release 约 10 分钟（沙盒），增量约 15–30 秒。

## 还能再压的（未做）

- resolve 前剪掉 nav/aside/footer/script 等子树再布局：
  节点数大减，但会改变级联（nth-child）和剩余盒的几何，
  评分信号可能漂移，需 A/B 验证输出不变才敢默认开。
- 样式表预取并行度/连接复用已是 reqwest 默认；给 CSS 等待设
  「首个样式表到达后宽限期」可截断长尾，但会丢晚到样式的隐藏规则。
- 上游若提供 style-only / 无文本整形的 resolve 模式，
  可在保留真实字体度量的同时拿到大部分收益，值得给 Blitz 提 issue。
