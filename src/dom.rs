//! Small helpers over the Blitz DOM.
//!
//! Everything here is read-only: extraction never mutates the document, so the
//! computed styles and layout produced by `resolve` stay valid for the whole
//! conversion.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use blitz_dom::{BaseDocument, Node, NodeData, NodeId};
use url::Url;

/// A parsed, styled and laid-out document plus the base URL relative
/// references resolve against.
pub struct Ctx {
    pub doc: BaseDocument,
    pub base: Option<Url>,
    hidden: RefCell<HashMap<NodeId, bool>>,
    /// When set, `visibility: hidden` / `opacity: 0` no longer count as
    /// hidden (display:none still does). Some sites — WeChat articles are
    /// the classic case — ship the article body with
    /// `style="visibility:hidden;opacity:0"` and reveal it from JS, which
    /// we do not run. Extraction retries with this on when the first pass
    /// finds almost no text.
    reveal_hidden: Cell<bool>,
}

impl Ctx {
    pub fn new(doc: BaseDocument, base: Option<Url>) -> Self {
        Self {
            doc,
            base,
            hidden: RefCell::new(HashMap::new()),
            reveal_hidden: Cell::new(false),
        }
    }

    pub fn set_reveal_hidden(&self, reveal: bool) {
        self.reveal_hidden.set(reveal);
        self.hidden.borrow_mut().clear();
    }

    pub fn into_doc(self) -> BaseDocument {
        self.doc
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.doc.get_node(id)
    }

    pub fn children(&self, id: NodeId) -> Vec<NodeId> {
        self.node(id)
            .map(|n| n.children.iter().copied().collect())
            .unwrap_or_default()
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).and_then(|n| n.parent)
    }

    /// Lower-cased tag name, or `None` for text/comment/document nodes.
    pub fn tag(&self, id: NodeId) -> Option<String> {
        let node = self.node(id)?;
        match &node.data {
            NodeData::Element(el) => Some(el.name.local.to_string().to_ascii_lowercase()),
            _ => None,
        }
    }

    pub fn is_element(&self, id: NodeId) -> bool {
        self.node(id).is_some_and(|n| n.is_element())
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<String> {
        let node = self.node(id)?;
        let attrs = node.attrs()?;
        attrs
            .iter()
            .find(|a| a.name.local.to_string().eq_ignore_ascii_case(name))
            .map(|a| a.value.clone())
    }

    pub fn has_attr(&self, id: NodeId, name: &str) -> bool {
        self.attr(id, name).is_some()
    }

    /// `class` + `id` + `role` + `aria-label`, lower-cased, for keyword tests.
    pub fn class_id(&self, id: NodeId) -> String {
        let mut out = String::new();
        for name in ["class", "id", "role", "aria-label", "itemprop"] {
            if let Some(v) = self.attr(id, name) {
                out.push(' ');
                out.push_str(&v.to_ascii_lowercase());
            }
        }
        out
    }

    pub fn text_of(&self, id: NodeId) -> String {
        self.node(id).map(|n| n.text_content()).unwrap_or_default()
    }

    /// Visible text length in chars (whitespace-only runs excluded).
    pub fn text_len(&self, id: NodeId) -> usize {
        self.text_of(id)
            .chars()
            .filter(|c| !c.is_whitespace())
            .count()
    }

    /// Whether Blitz's style resolution says this element is not rendered:
    /// `display: none`, `visibility: hidden/collapse`, `opacity: 0`, the
    /// `hidden` attribute or `aria-hidden="true"`. This is the main thing a
    /// plain HTML parser cannot tell us, and it is why extraction runs on a
    /// resolved Blitz document instead of a raw DOM.
    pub fn is_hidden(&self, id: NodeId) -> bool {
        if let Some(v) = self.hidden.borrow().get(&id) {
            return *v;
        }
        let hidden = self.compute_hidden(id);
        self.hidden.borrow_mut().insert(id, hidden);
        hidden
    }

    fn compute_hidden(&self, id: NodeId) -> bool {
        if !self.is_element(id) {
            return false;
        }
        if self.has_attr(id, "hidden") {
            return true;
        }
        if self.attr(id, "aria-hidden").as_deref() == Some("true") {
            return true;
        }
        if self.tag(id).as_deref() == Some("input")
            && self.attr(id, "type").as_deref() == Some("hidden")
        {
            return true;
        }
        // Inline style fast path, also covers the case where style resolution
        // was blocked by a stylesheet that never arrived.
        let reveal = self.reveal_hidden.get();
        if let Some(style) = self.attr(id, "style") {
            let s = style.replace(' ', "").to_ascii_lowercase();
            if s.contains("display:none")
                || (!reveal
                    && (s.contains("visibility:hidden")
                        || s.contains("opacity:0;")
                        || s.ends_with("opacity:0")))
            {
                return true;
            }
        }
        let display = self.doc.resolved_style_value(id, "display");
        if display == "none" {
            return true;
        }
        if !reveal {
            let visibility = self.doc.resolved_style_value(id, "visibility");
            if visibility == "hidden" || visibility == "collapse" {
                return true;
            }
            if let Ok(opacity) = self.doc.resolved_style_value(id, "opacity").parse::<f32>()
                && opacity <= 0.0
            {
                return true;
            }
        }
        false
    }

    /// Laid-out size in CSS pixels, `(0, 0)` when the element generated no box
    /// (inline element, `display: contents`, unresolved layout, ...).
    pub fn layout_size(&self, id: NodeId) -> (f32, f32) {
        match self.node(id) {
            Some(node) if node.is_element() => {
                let size = node.final_layout().size;
                (size.width, size.height)
            }
            _ => (0.0, 0.0),
        }
    }

    /// Resolve a possibly-relative reference against the document base.
    /// Returns `None` for references that should never end up in a document:
    /// `javascript:`, `void(0)`, empty and bare `#`.
    pub fn resolve_url(&self, raw: &str) -> Option<String> {
        let raw = raw.trim();
        if raw.is_empty() || raw == "#" {
            return None;
        }
        let lower = raw.to_ascii_lowercase();
        if lower.starts_with("javascript:")
            || lower.starts_with("vbscript:")
            || lower.starts_with("about:")
        {
            return None;
        }
        if let Some(base) = &self.base
            && let Ok(joined) = base.join(raw)
        {
            return Some(joined.to_string());
        }
        Some(raw.to_string())
    }

    /// Depth-first walk in document order. The callback returns `false` to
    /// prune the subtree.
    pub fn walk(&self, root: NodeId, f: &mut impl FnMut(&Ctx, NodeId) -> bool) {
        if !f(self, root) {
            return;
        }
        for child in self.children(root) {
            self.walk(child, f);
        }
    }

    pub fn find_first(&self, root: NodeId, tag: &str) -> Option<NodeId> {
        let mut found = None;
        self.walk(root, &mut |ctx, id| {
            if found.is_some() {
                return false;
            }
            if ctx.tag(id).as_deref() == Some(tag) {
                found = Some(id);
                return false;
            }
            true
        });
        found
    }

    pub fn find_all(&self, root: NodeId, tag: &str) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.walk(root, &mut |ctx, id| {
            if ctx.tag(id).as_deref() == Some(tag) {
                out.push(id);
            }
            true
        });
        out
    }

    pub fn body(&self) -> Option<NodeId> {
        self.find_first(self.doc.root_node().id, "body")
            .or_else(|| self.find_first(self.doc.root_node().id, "html"))
    }
}

/// Collapse all whitespace runs to single spaces and trim.
pub fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = true; // also trims the left edge
    for c in s.chars() {
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(c);
            last_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{2e80}'..='\u{9fff}'   // radicals, kana, han
        | '\u{f900}'..='\u{faff}' // compatibility ideographs
        | '\u{ac00}'..='\u{d7af}' // hangul
        | '\u{ff00}'..='\u{ffef}' // fullwidth forms
    )
}

/// Remove spaces that HTML line-wrapping introduced inside CJK text, and
/// spaces before closing punctuation. Markdown renderers would otherwise show
/// a visible gap in the middle of a Chinese sentence.
pub fn tidy_cjk_spacing(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == ' ' {
            let prev = chars[..i].iter().rev().find(|p| **p != ' ');
            let next = chars[i + 1..].iter().find(|n| **n != ' ');
            if let (Some(&p), Some(&n)) = (prev, next) {
                let drop = (is_cjk(p) && is_cjk(n))
                    || matches!(
                        n,
                        '。' | '，'
                            | '、'
                            | '；'
                            | '：'
                            | '？'
                            | '！'
                            | '）'
                            | '】'
                            | '」'
                            | '』'
                            | ','
                            | '.'
                            | ';'
                            | ':'
                            | '?'
                            | '!'
                            | ')'
                    )
                    || matches!(p, '（' | '【' | '「' | '『' | '(');
                if drop {
                    continue;
                }
            }
        }
        out.push(c);
    }
    out
}
