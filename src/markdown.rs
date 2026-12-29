//! DOM -> Markdown conversion for the selected content roots.
//!
//! Handles headings, paragraphs, nested/task lists, blockquotes, fenced code
//! with language, GFM tables (colspan/rowspan/alignment), figures, lazy-loaded
//! and responsive images, linked images, video/audio embeds, KaTeX/MathJax
//! math, definition lists and details/summary. Boilerplate that survived
//! root selection (share bars, related-post lists, in-article nav) is pruned
//! here using computed visibility, class/id tokens and link density.

use blitz_dom::NodeId;

use crate::dom::{Ctx, collapse_ws, tidy_cjk_spacing};
use crate::score::{has_negative_token, tokens};

pub struct Converter<'a> {
    ctx: &'a Ctx<'a>,
    pub images: Vec<String>,
    pub links: Vec<String>,
    /// Inside a table cell: newlines become `<br>`, pipes are escaped.
    in_cell: bool,
}

const ALWAYS_SKIP: &[&str] = &[
    "script", "style", "noscript", "template", "form", "nav", "button", "select", "textarea",
    "object", "embed", "canvas", "dialog", "menu", "map", "head", "title", "meta", "link", "base",
];

const BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "details",
    "div",
    "dl",
    "fieldset",
    "figure",
    "figcaption",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "ul",
];

impl<'a> Converter<'a> {
    pub fn new(ctx: &'a Ctx<'a>) -> Self {
        Self {
            ctx,
            images: Vec::new(),
            links: Vec::new(),
            in_cell: false,
        }
    }

    pub fn convert_roots(&mut self, roots: &[NodeId]) -> String {
        let mut blocks = Vec::new();
        for &root in roots {
            self.blocks(root, &mut blocks);
        }
        let mut out = blocks
            .into_iter()
            .map(|b| b.trim().to_string())
            .filter(|b| !b.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        if !out.is_empty() {
            out.push('\n');
        }
        out
    }

    // -- pruning -----------------------------------------------------------

    fn should_skip(&self, id: NodeId) -> bool {
        let ctx = self.ctx;
        let Some(tag) = ctx.tag(id) else {
            return false;
        };
        if ALWAYS_SKIP.contains(&tag.as_str()) {
            // Math scripts carry the TeX source; handled by the caller.
            return !(tag == "script"
                && matches!(
                    ctx.attr(id, "type").as_deref(),
                    Some("math/tex") | Some("math/tex; mode=display")
                ));
        }
        if ctx.is_hidden(id) {
            return true;
        }
        let role = ctx.attr(id, "role").unwrap_or_default();
        if matches!(
            role.as_str(),
            "navigation"
                | "banner"
                | "contentinfo"
                | "complementary"
                | "search"
                | "menubar"
                | "toolbar"
        ) {
            return true;
        }
        if tag == "input" {
            // Task-list checkboxes are consumed by the list renderer.
            return ctx.attr(id, "type").as_deref() != Some("checkbox");
        }
        // Boilerplate by class/id, but only when the block is small or
        // link-heavy: a long `post-meta`-classed paragraph is still content.
        if matches!(
            tag.as_str(),
            "div" | "section" | "aside" | "ul" | "ol" | "span"
        ) {
            let class_id = ctx.class_id(id);
            if has_negative_token(&class_id) {
                let text_len = ctx.text_len(id);
                if text_len < 400 || self.link_density(id) > 0.4 {
                    return true;
                }
            }
        }
        false
    }

    fn link_density(&self, id: NodeId) -> f64 {
        let total = self.ctx.text_len(id);
        if total == 0 {
            return 0.0;
        }
        let mut link_text = 0usize;
        self.ctx.walk(id, &mut |ctx, node| {
            if ctx.tag(node).as_deref() == Some("a") {
                link_text += ctx.text_len(node);
                return false;
            }
            true
        });
        link_text as f64 / total as f64
    }

    // -- blocks ------------------------------------------------------------

    /// Append the block-level Markdown for `id` (which may be a container).
    fn blocks(&mut self, id: NodeId, out: &mut Vec<String>) {
        if self.should_skip(id) {
            return;
        }
        let Some(tag) = self.ctx.tag(id) else {
            let text = collapse_ws(&self.ctx.text_of(id));
            if !text.is_empty() {
                out.push(escape_text(&text));
            }
            return;
        };
        match tag.as_str() {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = tag[1..].parse::<usize>().unwrap_or(2);
                let text = self.inline_children(id);
                let text = tidy(&text);
                if !text.is_empty() {
                    out.push(format!("{} {}", "#".repeat(level), text));
                }
            }
            "p" => {
                // A paragraph wrapping a lone image/figure stays a paragraph;
                // a paragraph wrapping block content is a container.
                if self.has_block_child(id) {
                    self.blocks_children(id, out);
                } else {
                    let text = tidy(&self.inline_children(id));
                    if !text.is_empty() {
                        out.push(text);
                    }
                }
            }
            "hr" => out.push("---".to_string()),
            "pre" => {
                if let Some(code) = self.code_block(id) {
                    out.push(code);
                }
            }
            "blockquote" => {
                let mut inner = Vec::new();
                self.blocks_children(id, &mut inner);
                if inner.is_empty() {
                    let text = tidy(&self.inline_children(id));
                    if !text.is_empty() {
                        inner.push(text);
                    }
                }
                if !inner.is_empty() {
                    let joined = inner.join("\n\n");
                    let quoted = joined
                        .lines()
                        .map(|line| {
                            if line.is_empty() {
                                ">".to_string()
                            } else {
                                format!("> {line}")
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    out.push(quoted);
                }
            }
            "ul" | "ol" => {
                let list = self.list(id, 0);
                if !list.trim().is_empty() {
                    out.push(list.trim_end().to_string());
                }
            }
            "dl" => self.definition_list(id, out),
            "table" => {
                if let Some(table) = self.table(id) {
                    out.push(table);
                }
            }
            "figure" => self.figure(id, out),
            "details" => {
                for child in self.ctx.children(id) {
                    if self.ctx.tag(child).as_deref() == Some("summary") {
                        let text = tidy(&self.inline_children(child));
                        if !text.is_empty() {
                            out.push(format!("**{text}**"));
                        }
                    } else {
                        self.blocks(child, out);
                    }
                }
            }
            "img" | "picture" | "video" | "audio" | "iframe" => {
                if let Some(media) = self.media_block(id) {
                    out.push(media);
                }
            }
            "math" => {
                if let Some(tex) = math_tex(self.ctx, id) {
                    out.push(format!("$$\n{tex}\n$$"));
                }
            }
            "script" => {
                // math/tex script (see should_skip)
                let tex = self.ctx.text_of(id).trim().to_string();
                if !tex.is_empty() {
                    out.push(format!("$$\n{tex}\n$$"));
                }
            }
            "header" | "footer" => {
                // Inside the article these often hold the title/byline or
                // tags. Keep them only when they are not link bars.
                if self.link_density(id) < 0.5 {
                    self.blocks_children(id, out);
                }
            }
            "aside" => {
                if self.link_density(id) < 0.5 && !has_negative_token(&self.ctx.class_id(id)) {
                    self.blocks_children(id, out);
                }
            }
            _ => {
                if is_math_container(self.ctx, id)
                    && let Some(tex) = math_tex(self.ctx, id)
                {
                    out.push(format!("$$\n{tex}\n$$"));
                    return;
                }
                if BLOCK_TAGS.contains(&tag.as_str()) || self.has_block_child(id) {
                    self.blocks_children(id, out);
                } else {
                    let text = tidy(&self.inline(id));
                    if !text.is_empty() {
                        out.push(text);
                    }
                }
            }
        }
    }

    /// Process children, grouping consecutive inline content into paragraphs.
    fn blocks_children(&mut self, id: NodeId, out: &mut Vec<String>) {
        let mut inline_buf = String::new();
        let flush = |buf: &mut String, out: &mut Vec<String>| {
            let text = tidy(buf);
            if !text.is_empty() {
                out.push(text);
            }
            buf.clear();
        };
        for child in self.ctx.children(id) {
            if self.should_skip(child) {
                continue;
            }
            let is_block = match self.ctx.tag(child) {
                Some(tag) => {
                    BLOCK_TAGS.contains(&tag.as_str())
                        || matches!(
                            tag.as_str(),
                            "img" | "picture" | "video" | "audio" | "iframe" | "math"
                        ) && self.ctx.text_len(id) < 10
                }
                None => false,
            };
            if is_block {
                flush(&mut inline_buf, out);
                self.blocks(child, out);
            } else {
                let piece = self.inline(child);
                if !piece.is_empty() {
                    if !inline_buf.is_empty()
                        && !inline_buf.ends_with(' ')
                        && !piece.starts_with(' ')
                        && !piece.starts_with(|c: char| "，。、；：？！）】」』,.!?;:)".contains(c))
                    {
                        inline_buf.push(' ');
                    }
                    inline_buf.push_str(&piece);
                }
            }
        }
        flush(&mut inline_buf, out);
    }

    fn has_block_child(&self, id: NodeId) -> bool {
        self.ctx.children(id).iter().any(|&child| {
            self.ctx
                .tag(child)
                .is_some_and(|tag| BLOCK_TAGS.contains(&tag.as_str()))
        })
    }

    fn code_block(&mut self, id: NodeId) -> Option<String> {
        let mut code = self.ctx.text_of(id);
        // <pre><code>...</code></pre>: text_of already concatenates.
        while code.ends_with('\n') || code.ends_with('\r') {
            code.pop();
        }
        if code.trim().is_empty() {
            return None;
        }
        let language = self
            .ctx
            .attr(id, "data-language")
            .or_else(|| self.ctx.attr(id, "data-lang"))
            .or_else(|| {
                self.ctx
                    .find_first(id, "code")
                    .and_then(|code_id| language_of(&self.ctx.class_id(code_id)))
            })
            .or_else(|| language_of(&self.ctx.class_id(id)))
            .unwrap_or_default();
        let longest_run = code
            .split(|c| c != '`')
            .map(|run| run.len())
            .max()
            .unwrap_or(0);
        let fence = "`".repeat((longest_run + 1).max(3));
        Some(format!("{fence}{language}\n{code}\n{fence}"))
    }

    fn list(&mut self, id: NodeId, depth: usize) -> String {
        let ordered = self.ctx.tag(id).as_deref() == Some("ol");
        let mut index: i64 = self
            .ctx
            .attr(id, "start")
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);
        let indent = "  ".repeat(depth);
        let mut out = String::new();
        for child in self.ctx.children(id) {
            if self.ctx.tag(child).as_deref() != Some("li") || self.should_skip(child) {
                continue;
            }
            let marker = if ordered {
                let m = format!("{index}.");
                index += 1;
                m
            } else {
                "-".to_string()
            };
            // Task-list checkbox.
            let mut checkbox = "";
            for node in self.ctx.children(child) {
                if self.ctx.tag(node).as_deref() == Some("input")
                    && self.ctx.attr(node, "type").as_deref() == Some("checkbox")
                {
                    checkbox = if self.ctx.has_attr(node, "checked") {
                        "[x] "
                    } else {
                        "[ ] "
                    };
                }
            }
            // Split li content into inline lead + nested blocks.
            let mut lead = String::new();
            let mut nested: Vec<String> = Vec::new();
            for node in self.ctx.children(child) {
                match self.ctx.tag(node).as_deref() {
                    Some("ul") | Some("ol") => {
                        nested.push(self.list(node, depth + 1));
                    }
                    Some("input") => {}
                    Some(tag) if BLOCK_TAGS.contains(&tag) => {
                        let mut blocks = Vec::new();
                        self.blocks(node, &mut blocks);
                        for block in blocks {
                            if lead.is_empty() && nested.is_empty() {
                                lead = block;
                            } else {
                                nested.push(indent_block(&block, depth + 1));
                            }
                        }
                    }
                    _ => {
                        let piece = self.inline(node);
                        if !piece.trim().is_empty() {
                            if !lead.is_empty() && !lead.ends_with(' ') {
                                lead.push(' ');
                            }
                            lead.push_str(piece.trim());
                        }
                    }
                }
            }
            let lead = tidy(&lead);
            out.push_str(&format!("{indent}{marker} {checkbox}{lead}\n"));
            for block in nested {
                out.push_str(block.trim_end());
                out.push('\n');
            }
        }
        out
    }

    fn definition_list(&mut self, id: NodeId, out: &mut Vec<String>) {
        for child in self.ctx.children(id) {
            match self.ctx.tag(child).as_deref() {
                Some("dt") => {
                    let text = tidy(&self.inline_children(child));
                    if !text.is_empty() {
                        out.push(format!("**{text}**"));
                    }
                }
                Some("dd") => {
                    let mut inner = Vec::new();
                    self.blocks_children(child, &mut inner);
                    if inner.is_empty() {
                        let text = tidy(&self.inline_children(child));
                        if !text.is_empty() {
                            inner.push(text);
                        }
                    }
                    out.extend(inner);
                }
                Some("div") => self.definition_list(child, out),
                _ => {}
            }
        }
    }

    fn figure(&mut self, id: NodeId, out: &mut Vec<String>) {
        let mut caption = None;
        let mut inner = Vec::new();
        for child in self.ctx.children(id) {
            if self.ctx.tag(child).as_deref() == Some("figcaption") {
                caption = Some(tidy(&self.inline_children(child)));
            } else {
                self.blocks(child, &mut inner);
            }
        }
        if inner.is_empty() {
            // <figure> with a bare <img> handled above; nothing else to do.
            if let Some(media) = self.media_block(id) {
                inner.push(media);
            }
        }
        out.extend(inner);
        if let Some(caption) = caption
            && !caption.is_empty()
        {
            out.push(format!("*{caption}*"));
        }
    }

    // -- tables --------------------------------------------------------------

    fn table(&mut self, id: NodeId) -> Option<String> {
        // Caption first.
        let mut prefix = Vec::new();
        if let Some(caption) = self.ctx.find_first(id, "caption") {
            let text = tidy(&self.inline_children(caption));
            if !text.is_empty() {
                prefix.push(format!("**{text}**"));
            }
        }

        // Collect rows (not descending into nested tables).
        let mut rows: Vec<NodeId> = Vec::new();
        collect_rows(self.ctx, id, &mut rows);
        if rows.is_empty() {
            return None;
        }

        // Expand colspan/rowspan into a rectangular grid of cell Markdown.
        let mut grid: Vec<Vec<String>> = Vec::new();
        let mut aligns: Vec<Option<&'static str>> = Vec::new();
        let mut header_row = false;
        // (row, col) -> text carried down by rowspan.
        let mut carried: std::collections::HashMap<(usize, usize), String> =
            std::collections::HashMap::new();
        for (r, &row) in rows.iter().enumerate() {
            let mut cells: Vec<String> = Vec::new();
            let mut col = 0usize;
            for cell in self.ctx.children(row) {
                let Some(tag) = self.ctx.tag(cell) else {
                    continue;
                };
                if tag != "td" && tag != "th" {
                    continue;
                }
                while let Some(text) = carried.remove(&(r, col)) {
                    cells.push(text);
                    col += 1;
                }
                if r == 0 && tag == "th" {
                    header_row = true;
                }
                let colspan: usize = self
                    .ctx
                    .attr(cell, "colspan")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1)
                    .clamp(1, 20);
                let rowspan: usize = self
                    .ctx
                    .attr(cell, "rowspan")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1)
                    .clamp(1, 50);
                if r == 0 {
                    aligns.push(cell_align(self.ctx, cell));
                }
                let text = self.cell_text(cell);
                for i in 0..colspan {
                    cells.push(if i == 0 { text.clone() } else { String::new() });
                    for dr in 1..rowspan {
                        carried.insert(
                            (r + dr, col + i),
                            if i == 0 { text.clone() } else { String::new() },
                        );
                    }
                    col += 1;
                }
            }
            while let Some(text) = carried.remove(&(r, col)) {
                cells.push(text);
                col += 1;
            }
            if !cells.is_empty() {
                grid.push(cells);
            }
        }
        if grid.is_empty() {
            return None;
        }
        let width = grid.iter().map(|r| r.len()).max().unwrap_or(0);
        if width == 0 {
            return None;
        }
        for row in &mut grid {
            row.resize(width, String::new());
        }
        aligns.resize(width, None);
        let _ = header_row; // first row is the header either way in GFM

        let mut out = prefix;
        let mut table = String::new();
        table.push_str(&format!("| {} |\n", grid[0].join(" | ")));
        let separator: Vec<&str> = aligns
            .iter()
            .map(|a| match a {
                Some("center") => ":---:",
                Some("right") => "---:",
                Some("left") => ":---",
                _ => "---",
            })
            .collect();
        table.push_str(&format!("| {} |\n", separator.join(" | ")));
        for row in &grid[1..] {
            table.push_str(&format!("| {} |\n", row.join(" | ")));
        }
        out.push(table.trim_end().to_string());
        Some(out.join("\n\n"))
    }

    fn cell_text(&mut self, id: NodeId) -> String {
        let was_in_cell = self.in_cell;
        self.in_cell = true;
        // Block children inside a cell are flattened with <br>.
        let mut blocks = Vec::new();
        self.blocks_children(id, &mut blocks);
        let text = if blocks.is_empty() {
            tidy(&self.inline_children(id))
        } else {
            blocks
                .iter()
                .map(|b| b.replace('\n', "<br>"))
                .collect::<Vec<_>>()
                .join("<br>")
        };
        self.in_cell = was_in_cell;
        // escape_text already escaped pipes; normalise to exactly one slash.
        text.replace("\\|", "|").replace('|', "\\|")
    }

    // -- media ---------------------------------------------------------------

    fn media_block(&mut self, id: NodeId) -> Option<String> {
        match self.ctx.tag(id).as_deref() {
            Some("img") | Some("picture") => self.image_markdown(id),
            Some("video") | Some("audio") => {
                let src = self
                    .ctx
                    .attr(id, "src")
                    .or_else(|| {
                        self.ctx
                            .find_first(id, "source")
                            .and_then(|s| self.ctx.attr(s, "src"))
                    })
                    .and_then(|src| self.ctx.resolve_url(&src));
                let poster = self
                    .ctx
                    .attr(id, "poster")
                    .and_then(|src| self.ctx.resolve_url(&src));
                match (poster, src) {
                    (Some(poster), Some(src)) => {
                        self.images.push(poster.clone());
                        self.links.push(src.clone());
                        Some(format!(
                            "[![视频]({})]({})",
                            wrap_url(&poster),
                            wrap_url(&src)
                        ))
                    }
                    (None, Some(src)) => {
                        self.links.push(src.clone());
                        Some(format!("[视频]({})", wrap_url(&src)))
                    }
                    _ => None,
                }
            }
            Some("iframe") => {
                // Embeds (YouTube/Bilibili/...) become plain links.
                let src = self
                    .ctx
                    .attr(id, "src")
                    .or_else(|| self.ctx.attr(id, "data-src"))
                    .and_then(|src| self.ctx.resolve_url(&src))?;
                let title = self
                    .ctx
                    .attr(id, "title")
                    .map(|t| collapse_ws(&t))
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "嵌入内容".to_string());
                self.links.push(src.clone());
                Some(format!("[{}]({})", escape_text(&title), wrap_url(&src)))
            }
            _ => None,
        }
    }

    fn image_markdown(&mut self, id: NodeId) -> Option<String> {
        let (src, alt, title) = self.image_source(id)?;
        self.images.push(src.clone());
        let alt = escape_alt(&alt);
        Some(match title {
            Some(title) => format!(
                "![{alt}]({} \"{}\")",
                wrap_url(&src),
                title.replace('"', "'")
            ),
            None => format!("![{alt}]({})", wrap_url(&src)),
        })
    }

    /// Resolve an `<img>`/`<picture>` to (url, alt, title), honouring
    /// lazy-load attributes and picking the largest `srcset` candidate.
    /// Tracking pixels and tiny spacers are dropped.
    fn image_source(&self, id: NodeId) -> Option<(String, String, Option<String>)> {
        let ctx = self.ctx;
        let img = if ctx.tag(id).as_deref() == Some("picture") {
            ctx.find_first(id, "img").unwrap_or(id)
        } else {
            id
        };
        // 1x1 / 0-size spacers and tracking pixels.
        let dim = |name: &str| {
            ctx.attr(img, name)
                .and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok())
        };
        if let (Some(w), Some(h)) = (dim("width"), dim("height"))
            && w <= 2.0
            && h <= 2.0
        {
            return None;
        }
        let (layout_w, layout_h) = ctx.layout_size(img);
        if layout_w > 0.0 && layout_h > 0.0 && layout_w <= 2.0 && layout_h <= 2.0 {
            return None;
        }

        let mut candidates: Vec<String> = Vec::new();
        // <picture><source srcset>
        if ctx.tag(id).as_deref() == Some("picture") {
            for source in ctx.find_all(id, "source") {
                if let Some(srcset) = ctx
                    .attr(source, "srcset")
                    .or_else(|| ctx.attr(source, "data-srcset"))
                    && let Some(best) = best_srcset(&srcset)
                {
                    candidates.push(best);
                }
            }
        }
        // Largest srcset candidate first (that is the original-resolution
        // image), then lazy-load attributes, then plain src.
        for name in ["srcset", "data-srcset"] {
            if let Some(srcset) = ctx.attr(img, name)
                && let Some(best) = best_srcset(&srcset)
                && !is_placeholder(&best)
            {
                candidates.push(best);
            }
        }
        for name in [
            "data-src",
            "data-original",
            "data-lazy-src",
            "data-url",
            "data-image",
            "src",
        ] {
            if let Some(v) = ctx.attr(img, name) {
                let v = v.trim().to_string();
                if !v.is_empty() && !is_placeholder(&v) {
                    candidates.push(v);
                }
            }
        }
        let raw = candidates.into_iter().next()?;
        let src = ctx.resolve_url(&raw)?;
        if src.starts_with("data:") && src.len() > 64 * 1024 {
            // A giant inline data URI would bloat the document; drop it.
            return None;
        }
        let alt = ctx
            .attr(img, "alt")
            .map(|a| collapse_ws(&a))
            .unwrap_or_default();
        let title = ctx
            .attr(img, "title")
            .map(|t| collapse_ws(&t))
            .filter(|t| !t.is_empty() && *t != alt);
        Some((src, alt, title))
    }

    // -- inline --------------------------------------------------------------

    fn inline_children(&mut self, id: NodeId) -> String {
        let mut out = String::new();
        for child in self.ctx.children(id) {
            let piece = self.inline(child);
            if piece.is_empty() {
                continue;
            }
            if !out.is_empty()
                && !out.ends_with(' ')
                && !out.ends_with('\n')
                && !piece.starts_with(' ')
                && !piece.starts_with(|c: char| "，。、；：？！）】」』,.!?;:)".contains(c))
                && !out.ends_with(|c: char| "（【「『(".contains(c))
            {
                out.push(' ');
            }
            out.push_str(&piece);
        }
        out
    }

    fn inline(&mut self, id: NodeId) -> String {
        let ctx = self.ctx;
        let Some(tag) = ctx.tag(id) else {
            // Text node.
            let text = ctx.text_of(id);
            if text.trim().is_empty() {
                return if text.is_empty() {
                    String::new()
                } else {
                    " ".to_string()
                };
            }
            return escape_text(&collapse_ws_preserving_edges(&text));
        };
        if self.should_skip(id) {
            return String::new();
        }
        match tag.as_str() {
            "br" => {
                if self.in_cell {
                    "<br>".to_string()
                } else {
                    "  \n".to_string()
                }
            }
            "wbr" => String::new(),
            "a" => self.link(id),
            "img" | "picture" => self.image_markdown(id).unwrap_or_default(),
            "strong" | "b" => wrap_inline(&self.inline_children(id), "**"),
            "em" | "i" | "cite" | "dfn" | "var" => wrap_inline(&self.inline_children(id), "*"),
            "del" | "s" | "strike" => wrap_inline(&self.inline_children(id), "~~"),
            "code" | "kbd" | "samp" | "tt" => {
                let text = collapse_ws(&ctx.text_of(id));
                if text.is_empty() {
                    String::new()
                } else if text.contains('`') {
                    format!("`` {text} ``")
                } else {
                    format!("`{text}`")
                }
            }
            "sub" => wrap_html(&self.inline_children(id), "sub"),
            "sup" => {
                // Footnote references are usually <sup><a href="#fn1">1</a></sup>;
                // keep the link, drop the sup wrapper.
                let inner = self.inline_children(id);
                if inner.contains("](") {
                    tidy(&inner)
                } else {
                    wrap_html(&inner, "sup")
                }
            }
            "mark" => wrap_html(&self.inline_children(id), "mark"),
            "u" | "ins" => wrap_html(&self.inline_children(id), "u"),
            "q" => format!("“{}”", tidy(&self.inline_children(id))),
            "abbr" => {
                let text = tidy(&self.inline_children(id));
                match ctx.attr(id, "title") {
                    Some(title) if collapse_ws(&title) != text => {
                        format!("{text}（{}）", collapse_ws(&title))
                    }
                    _ => text,
                }
            }
            "math" => match math_tex(ctx, id) {
                Some(tex) => format!("${tex}$"),
                None => tidy(&self.inline_children(id)),
            },
            "svg" => {
                // Icons are noise; labelled figures keep their label.
                let label = ctx
                    .attr(id, "aria-label")
                    .or_else(|| ctx.find_first(id, "title").map(|t| ctx.text_of(t)))
                    .map(|t| collapse_ws(&t))
                    .filter(|t| !t.is_empty());
                label.unwrap_or_default()
            }
            "input" => String::new(), // checkbox handled by list renderer
            _ => {
                if is_math_container(ctx, id)
                    && let Some(tex) = math_tex(ctx, id)
                {
                    return format!("${tex}$");
                }
                if BLOCK_TAGS.contains(&tag.as_str()) {
                    // Block content reached from an inline context (table
                    // cells, list items): flatten with <br>.
                    let mut blocks = Vec::new();
                    self.blocks(id, &mut blocks);
                    blocks.join(if self.in_cell { "<br>" } else { " " })
                } else {
                    self.inline_children(id)
                }
            }
        }
    }

    fn link(&mut self, id: NodeId) -> String {
        let ctx = self.ctx;
        // Heading permalink anchors (¶ / #) are chrome, not content.
        let class_id = ctx.class_id(id);
        let toks = tokens(&class_id);
        if toks
            .iter()
            .any(|t| t == "anchor" || t == "permalink" || t == "headerlink")
            || ctx.attr(id, "aria-hidden").as_deref() == Some("true")
        {
            return String::new();
        }
        let text = tidy(&self.inline_children(id));
        let href = ctx.attr(id, "href").and_then(|href| ctx.resolve_url(&href));
        let Some(href) = href else {
            return text;
        };
        if text.is_empty() {
            return String::new();
        }
        // In-page anchors keep their fragment so footnote/TOC links still
        // point somewhere in the converted document.
        let raw_href = ctx.attr(id, "href").unwrap_or_default();
        let target = if raw_href.trim().starts_with('#') {
            raw_href.trim().to_string()
        } else {
            href
        };
        self.links.push(target.clone());
        let title = ctx
            .attr(id, "title")
            .map(|t| collapse_ws(&t))
            .filter(|t| !t.is_empty());
        match title {
            Some(title) => format!(
                "[{text}]({} \"{}\")",
                wrap_url(&target),
                title.replace('"', "'")
            ),
            None => format!("[{text}]({})", wrap_url(&target)),
        }
    }
}

// -- free helpers ------------------------------------------------------------

fn tidy(s: &str) -> String {
    let s = s.trim();
    // Collapse spaces but keep hard line breaks from <br>.
    let mut lines: Vec<String> = Vec::new();
    for line in s.lines() {
        lines.push(tidy_cjk_spacing(&collapse_ws(line)));
    }
    lines
        .join("\n")
        .trim()
        .trim_end_matches('\\')
        .trim()
        .to_string()
}

fn collapse_ws_preserving_edges(s: &str) -> String {
    let collapsed = collapse_ws(s);
    let mut out = String::new();
    if s.starts_with(|c: char| c.is_whitespace()) && !collapsed.is_empty() {
        out.push(' ');
    }
    out.push_str(&collapsed);
    if s.ends_with(|c: char| c.is_whitespace()) && !collapsed.is_empty() {
        out.push(' ');
    }
    out
}

/// Escape characters that would change meaning in Markdown prose.
pub fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut at_line_start = true;
    while let Some(c) = chars.next() {
        match c {
            '\\' | '`' | '*' | '_' | '[' | ']' => {
                out.push('\\');
                out.push(c);
            }
            '<' => {
                // Only escape when it could start a tag/autolink.
                match chars.peek() {
                    Some(n) if n.is_ascii_alphabetic() || *n == '/' || *n == '!' => {
                        out.push_str("\\<");
                    }
                    _ => out.push('<'),
                }
            }
            '#' | '>' if at_line_start => {
                out.push('\\');
                out.push(c);
            }
            '-' | '+' if at_line_start && chars.peek() == Some(&' ') => {
                out.push('\\');
                out.push(c);
            }
            '|' => out.push_str("\\|"),
            '~' if chars.peek() == Some(&'~') => out.push_str("\\~"),
            _ => out.push(c),
        }
        at_line_start = c == '\n';
    }
    out
}

fn escape_alt(s: &str) -> String {
    s.replace('[', "\\[").replace(']', "\\]")
}

/// URLs with spaces or parentheses need the `<...>` form.
fn wrap_url(url: &str) -> String {
    if url.chars().any(|c| c == ' ' || c == '(' || c == ')') {
        format!("<{}>", url.replace(' ', "%20"))
    } else {
        url.to_string()
    }
}

fn wrap_html(inner: &str, tag: &str) -> String {
    let inner = tidy(inner);
    if inner.is_empty() {
        String::new()
    } else {
        format!("<{tag}>{inner}</{tag}>")
    }
}

fn wrap_inline(inner: &str, marker: &str) -> String {
    let inner = tidy(inner);
    if inner.is_empty() {
        return String::new();
    }
    // **text** with punctuation at the edges breaks emphasis parsing in some
    // renderers; keep it simple and only wrap plain runs.
    format!("{marker}{inner}{marker}")
}

fn indent_block(block: &str, depth: usize) -> String {
    let indent = "  ".repeat(depth);
    block
        .lines()
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("{indent}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn language_of(class_id: &str) -> Option<String> {
    for token in class_id.split_whitespace() {
        for prefix in ["language-", "lang-", "brush:"] {
            if let Some(lang) = token.strip_prefix(prefix) {
                let lang =
                    lang.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '+' && c != '#');
                if !lang.is_empty() && lang != "none" && lang != "text" {
                    return Some(lang.to_string());
                }
            }
        }
    }
    None
}

fn collect_rows(ctx: &Ctx<'_>, id: NodeId, rows: &mut Vec<NodeId>) {
    for child in ctx.children(id) {
        match ctx.tag(child).as_deref() {
            Some("tr") => rows.push(child),
            Some("thead") | Some("tbody") | Some("tfoot") => collect_rows(ctx, child, rows),
            Some("table") => {} // nested table: not part of this grid
            _ => {}
        }
    }
}

fn cell_align(ctx: &Ctx<'_>, id: NodeId) -> Option<&'static str> {
    if let Some(align) = ctx.attr(id, "align") {
        return match align.to_ascii_lowercase().as_str() {
            "center" | "middle" => Some("center"),
            "right" => Some("right"),
            "left" => Some("left"),
            _ => None,
        };
    }
    if let Some(style) = ctx.attr(id, "style") {
        let style = style.replace(' ', "").to_ascii_lowercase();
        if style.contains("text-align:center") {
            return Some("center");
        }
        if style.contains("text-align:right") {
            return Some("right");
        }
        if style.contains("text-align:left") {
            return Some("left");
        }
    }
    None
}

/// Pick the largest candidate from a `srcset` (by `w`, then by `x`).
pub fn best_srcset(srcset: &str) -> Option<String> {
    let mut best: Option<(f64, String)> = None;
    for part in srcset.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let mut fields = part.split_whitespace();
        let Some(url) = fields.next() else { continue };
        // Data URIs contain commas; srcset parsing of those is out of scope.
        let mut score = 1.0f64;
        if let Some(descriptor) = fields.next() {
            if let Some(w) = descriptor.strip_suffix('w') {
                score = w.parse::<f64>().unwrap_or(1.0);
            } else if let Some(x) = descriptor.strip_suffix('x') {
                score = x.parse::<f64>().unwrap_or(1.0) * 1000.0;
            }
        }
        if best.as_ref().is_none_or(|(s, _)| score >= *s) {
            best = Some((score, url.to_string()));
        }
    }
    best.map(|(_, url)| url)
}

fn is_placeholder(src: &str) -> bool {
    let lower = src.to_ascii_lowercase();
    lower.starts_with("data:image/gif;base64,r0lgod")
        || lower.contains("placeholder")
        || lower.contains("blank.gif")
        || lower.contains("spacer.gif")
        || lower.contains("1x1")
        || lower.ends_with("loading.gif")
        || lower.ends_with("loading.svg")
}

/// KaTeX / MathJax containers carry the TeX source in an annotation element.
fn is_math_container(ctx: &Ctx<'_>, id: NodeId) -> bool {
    let class_id = ctx.class_id(id);
    let toks = tokens(&class_id);
    toks.iter().any(|t| {
        matches!(
            t.as_str(),
            "katex" | "katex-display" | "mathjax" | "mjx-container" | "math" | "tex"
        )
    }) || ctx.attr(id, "data-math").is_some()
}

fn math_tex(ctx: &Ctx<'_>, id: NodeId) -> Option<String> {
    if let Some(tex) = ctx
        .attr(id, "data-math")
        .or_else(|| ctx.attr(id, "alttext"))
    {
        let tex = tex.trim().to_string();
        if !tex.is_empty() {
            return Some(tex);
        }
    }
    let mut found = None;
    ctx.walk(id, &mut |ctx, node| {
        if found.is_some() {
            return false;
        }
        if ctx.tag(node).as_deref() == Some("annotation") {
            let encoding = ctx.attr(node, "encoding").unwrap_or_default();
            if encoding.contains("tex") {
                let tex = ctx.text_of(node).trim().to_string();
                if !tex.is_empty() {
                    found = Some(tex);
                    return false;
                }
            }
        }
        true
    });
    found
}
