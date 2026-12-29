//! Main-content selection: a Readability-style scoring pass over the Blitz
//! DOM, extended with the two signals only a rendering engine has — computed
//! visibility (hidden subtrees score nothing) and laid-out geometry (a
//! 180px-wide column is a sidebar, whatever its class name says).

use std::collections::HashMap;

use blitz_dom::NodeId;

use crate::dom::Ctx;

/// Class/id tokens that mark boilerplate. Matched as whole tokens after
/// splitting on `-`, `_` and spaces, so `article-share` matches but
/// `shared-knowledge` and `commentary` do not.
const NEGATIVE_TOKENS: &[&str] = &[
    "nav",
    "navigation",
    "menu",
    "sidebar",
    "side",
    "footer",
    "header",
    "masthead",
    "breadcrumb",
    "breadcrumbs",
    "pagination",
    "pager",
    "toolbar",
    "widget",
    "widgets",
    "comment",
    "comments",
    "disqus",
    "related",
    "recommend",
    "recommended",
    "recs",
    "share",
    "sharing",
    "social",
    "follow",
    "newsletter",
    "subscribe",
    "subscription",
    "advert",
    "advertisement",
    "ads",
    "ad",
    "banner",
    "promo",
    "promotion",
    "sponsor",
    "sponsored",
    "popup",
    "modal",
    "cookie",
    "consent",
    "paywall",
    "login",
    "signup",
    "signin",
    "register",
    "search",
    "tag",
    "tags",
    "category",
    "categories",
    "archive",
    "archives",
    "author-box",
    "bio",
    "meta",
    "byline-box",
    "toc",
    "contents-list",
    "outbrain",
    "taboola",
    "editsection",
    "mw-editsection",
    "trending",
    "popular",
    "latest",
    "more",
    "also",
    "next",
    "prev",
    "previous",
    "copyright",
    "legal",
    "links",
    "linklist",
    "sitemap",
    // Common pinyin class names on Chinese sites.
    "daohang",
    "cebianlan",
    "pinglun",
    "fenxiang",
    "tuijian",
    "guanggao",
    "dibu",
    "toubu",
    "liebiao",
];

const POSITIVE_TOKENS: &[&str] = &[
    "article",
    "content",
    "post",
    "entry",
    "text",
    "body",
    "main",
    "story",
    "detail",
    "details",
    "prose",
    "markdown",
    "richtext",
    "editor",
    "page",
    "doc",
    "docs",
    "chapter",
    "section-content",
    "article-content",
    "post-content",
    "entry-content",
    "zhengwen",
    "neirong",
    "wenzhang",
];

/// Tags that never contribute to the article score.
const SKIP_TAGS: &[&str] = &[
    "script", "style", "noscript", "template", "iframe", "form", "button", "select", "textarea",
    "input", "nav", "aside", "footer", "header", "svg", "canvas", "object", "embed", "dialog",
    "menu",
];

pub fn tokens(class_id: &str) -> Vec<String> {
    class_id
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_string())
        .collect()
}

pub fn has_negative_token(class_id: &str) -> bool {
    let toks = tokens(class_id);
    NEGATIVE_TOKENS.iter().any(|neg| {
        if neg.contains('-') {
            class_id.contains(neg)
        } else {
            toks.iter().any(|t| t == neg)
        }
    })
}

pub fn class_weight(class_id: &str) -> f64 {
    let toks = tokens(class_id);
    let mut weight = 0.0;
    if POSITIVE_TOKENS
        .iter()
        .any(|p| toks.iter().any(|t| t == p) || class_id.contains(p))
    {
        weight += 25.0;
    }
    if has_negative_token(class_id) {
        weight -= 25.0;
    }
    weight
}

#[derive(Default, Clone, Copy)]
struct Stats {
    text: usize,
    link_text: usize,
    /// Text inside qualifying paragraphs / text blocks.
    block_text: usize,
    blocks: usize,
    images: usize,
}

impl Stats {
    fn add(&mut self, other: Stats) {
        self.text += other.text;
        self.link_text += other.link_text;
        self.block_text += other.block_text;
        self.blocks += other.blocks;
        self.images += other.images;
    }
    fn link_density(&self) -> f64 {
        if self.text == 0 {
            0.0
        } else {
            self.link_text as f64 / self.text as f64
        }
    }
}

/// Text-block elements whose content votes for their ancestors.
fn is_text_block(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "pre"
            | "blockquote"
            | "td"
            | "li"
            | "dd"
            | "figcaption"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
    )
}

fn punctuation_count(s: &str) -> usize {
    s.chars()
        .filter(|c| {
            matches!(
                c,
                ',' | '，' | '、' | '。' | ';' | '；' | ':' | '：' | '！' | '？'
            )
        })
        .count()
}

/// Bottom-up stats for every element under `root`, pruning hidden and
/// boilerplate subtrees so they cannot inflate a candidate's score.
fn collect_stats(ctx: &Ctx<'_>, root: NodeId, out: &mut HashMap<NodeId, Stats>) -> Stats {
    let mut stats = Stats::default();
    let tag = ctx.tag(root);
    if let Some(tag) = &tag {
        if SKIP_TAGS.contains(&tag.as_str()) || ctx.is_hidden(root) {
            out.insert(root, stats);
            return stats;
        }
        if tag == "img" || tag == "picture" {
            stats.images = 1;
        }
    }
    // Direct text.
    for child in ctx.children(root) {
        if ctx.tag(child).is_none() {
            let text = ctx.text_of(child);
            stats.text += text.chars().filter(|c| !c.is_whitespace()).count();
        } else {
            let child_stats = collect_stats(ctx, child, out);
            stats.add(child_stats);
            if ctx.tag(child).as_deref() == Some("a") {
                stats.link_text += child_stats.text;
            }
        }
    }
    if let Some(tag) = &tag
        && is_text_block(tag)
        && stats.text >= 25
    {
        stats.block_text = stats.block_text.max(stats.text);
        stats.blocks = stats.blocks.max(1);
    }
    out.insert(root, stats);
    stats
}

/// Score every plausible container and return the content root(s) in document
/// order. Usually one root; sibling expansion can add neighbours of the winner
/// (a heading or figure that sits just outside the winning container).
pub fn select_content_roots(ctx: &Ctx<'_>, body: NodeId) -> Vec<NodeId> {
    let mut stats_map = HashMap::new();
    let body_stats = collect_stats(ctx, body, &mut stats_map);

    // Semantic fast path: a single <article>/<main> holding most of the
    // page's block text is the article. Still run the full scoring when it
    // holds only a slice (listing pages full of <article> cards).
    if body_stats.block_text >= 200 {
        let mut semantic: Vec<NodeId> = Vec::new();
        ctx.walk(body, &mut |ctx, id| {
            if matches!(ctx.tag(id).as_deref(), Some("article") | Some("main"))
                && !ctx.is_hidden(id)
            {
                semantic.push(id);
            }
            true
        });
        // Outermost only.
        let outermost: Vec<NodeId> = semantic
            .iter()
            .copied()
            .filter(|id| {
                !semantic
                    .iter()
                    .any(|other| other != id && is_ancestor(ctx, *other, *id))
            })
            .collect();
        if outermost.len() == 1 {
            let id = outermost[0];
            let s = stats_map.get(&id).copied().unwrap_or_default();
            if s.block_text as f64 >= body_stats.block_text as f64 * 0.6 && s.link_density() < 0.5 {
                return vec![id];
            }
        }
    }

    // Readability-style voting: each qualifying text block votes for its
    // parent, grandparent, ... with decaying weight.
    let mut scores: HashMap<NodeId, f64> = HashMap::new();
    let init_candidate = |ctx: &Ctx<'_>, id: NodeId, scores: &mut HashMap<NodeId, f64>| {
        if scores.contains_key(&id) {
            return;
        }
        let mut score = match ctx.tag(id).as_deref() {
            Some("article") | Some("main") => 15.0,
            Some("section") => 5.0,
            Some("div") | Some("td") => 5.0,
            Some("blockquote") | Some("pre") | Some("ul") | Some("ol") | Some("dl") => 3.0,
            _ => 0.0,
        };
        score += class_weight(&ctx.class_id(id));
        scores.insert(id, score);
    };

    let mut blocks: Vec<NodeId> = Vec::new();
    ctx.walk(body, &mut |ctx, id| {
        let Some(tag) = ctx.tag(id) else { return true };
        if SKIP_TAGS.contains(&tag.as_str()) || ctx.is_hidden(id) {
            return false;
        }
        if is_text_block(&tag) {
            blocks.push(id);
        }
        true
    });

    for block in blocks {
        let s = stats_map.get(&block).copied().unwrap_or_default();
        if s.text < 25 {
            continue;
        }
        let text = ctx.text_of(block);
        let mut vote = 1.0 + punctuation_count(&text).min(10) as f64;
        vote += (s.text as f64 / 80.0).min(3.0);
        if ctx.tag(block).as_deref() == Some("pre") {
            vote += 2.0;
        }
        let mut ancestor = ctx.parent(block);
        let mut level = 0;
        while let Some(id) = ancestor {
            if id == body {
                break;
            }
            init_candidate(ctx, id, &mut scores);
            let decay = [1.0, 0.5, 0.25, 0.125].get(level).copied().unwrap_or(0.0);
            if decay == 0.0 {
                break;
            }
            *scores.entry(id).or_default() += vote * decay;
            ancestor = ctx.parent(id);
            level += 1;
        }
    }

    // Final adjustment: link density and laid-out geometry.
    let mut ranked: Vec<(NodeId, f64)> = scores
        .into_iter()
        .map(|(id, score)| {
            let s = stats_map.get(&id).copied().unwrap_or_default();
            let density = s.link_density();
            let mut adjusted = if density > 0.5 {
                score * (1.0 - density)
            } else {
                score * (1.0 - density * 0.5)
            };
            let (width, _height) = ctx.layout_size(id);
            if width > 0.0 {
                if width < 240.0 {
                    adjusted *= 0.5; // sidebar-shaped
                } else if (320.0..=1200.0).contains(&width) {
                    adjusted *= 1.1; // article-column-shaped
                }
            }
            if s.images > 0 {
                adjusted += (s.images.min(5)) as f64;
            }
            (id, adjusted)
        })
        .filter(|(_, score)| *score > 0.0)
        .collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let Some(&(top, top_score)) = ranked.first() else {
        return vec![body];
    };
    if top_score < 5.0 || body_stats.block_text < 100 {
        // Not an article-shaped page (index, landing page, app shell):
        // convert the body and let the Markdown pruner drop the chrome.
        return vec![body];
    }

    // Climb to a semantic ancestor that contains little more than the winner.
    let mut root = top;
    while let Some(parent) = ctx.parent(root) {
        if parent == body {
            break;
        }
        let parent_tag = ctx.tag(parent).unwrap_or_default();
        if !matches!(parent_tag.as_str(), "article" | "main" | "section") {
            break;
        }
        let parent_stats = stats_map.get(&parent).copied().unwrap_or_default();
        let root_stats = stats_map.get(&root).copied().unwrap_or_default();
        if parent_stats.block_text as f64 <= root_stats.block_text as f64 * 1.4 + 50.0 {
            root = parent;
        } else {
            break;
        }
    }

    // Sibling expansion: neighbours of the winner that scored well, or that
    // carry a heading / figure the winner lacks, belong to the article.
    let score_of: HashMap<NodeId, f64> = ranked.into_iter().collect();
    if let Some(parent) = ctx.parent(root)
        && (parent != body || ctx.tag(root).as_deref() != Some("body"))
    {
        let threshold = (top_score * 0.2).max(8.0);
        let mut roots = Vec::new();
        for sibling in ctx.children(parent) {
            if sibling == root {
                roots.push(sibling);
                continue;
            }
            if !ctx.is_element(sibling) || ctx.is_hidden(sibling) {
                continue;
            }
            let tag = ctx.tag(sibling).unwrap_or_default();
            if SKIP_TAGS.contains(&tag.as_str()) {
                continue;
            }
            let sibling_score = score_of.get(&sibling).copied().unwrap_or(0.0);
            let s = stats_map.get(&sibling).copied().unwrap_or_default();
            let carries_media_or_heading = s.images > 0
                || matches!(
                    tag.as_str(),
                    "h1" | "h2" | "h3" | "figure" | "table" | "pre"
                );
            if sibling_score >= threshold || (carries_media_or_heading && s.link_density() < 0.5) {
                roots.push(sibling);
            }
        }
        if !roots.is_empty() {
            return roots;
        }
    }
    vec![root]
}

pub fn is_ancestor(ctx: &Ctx<'_>, ancestor: NodeId, mut id: NodeId) -> bool {
    while let Some(parent) = ctx.parent(id) {
        if parent == ancestor {
            return true;
        }
        id = parent;
    }
    false
}
