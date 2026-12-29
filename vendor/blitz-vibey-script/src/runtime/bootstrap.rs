//! Global registration and the ordered JavaScript bootstrap.

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsResult, JsString, JsValue, NativeFunction, js_string};
use url::Url;

use super::{css, events, fetch, timers, window};
use crate::dom::node_wrapper;
use crate::state::DomCtx;

// blitz-reader fork: lazy bindings. Parsing+executing the full JS
// bootstrap cost ~35ms per page in the sandbox, of which the CSSOM
// stylesheet API (22KB) and geometry interfaces (48KB) were ~70% and
// are rarely touched by article pages. They are installed as lazy
// global getters instead: first access evaluates the chunk (which
// replaces the getter with the real value). Native helpers that call
// `__blitz_style_sheets` / `__blitz_sheet_for_node` through the
// global object trigger the same path. `getBoundingClientRect`
// returns the native plain rect until geometry loads.
pub(super) const LAZY_CHUNKS: &[(&str, &[&str])] = &[
    (
        concat!(
            "(function () {\n",
            include_str!("bootstrap/stylesheets.js"),
            "\n})();\n"
        ),
        &[
            "CSSStyleSheet",
            "StyleSheet",
            "StyleSheetList",
            "CSSRule",
            "CSSRuleList",
            "MediaList",
            "__blitz_style_sheets",
            "__blitz_sheet_for_node",
        ],
    ),
    (
        concat!(
            "(function () {\n",
            include_str!("bootstrap/url_search_params.js"),
            "\n})();\n"
        ),
        &["URLSearchParams"],
    ),
    (
        concat!(
            "(function () {\n",
            include_str!("bootstrap/fetch.js"),
            "\n})();\n"
        ),
        &["fetch", "Headers", "Response"],
    ),
    (
        concat!(
            "(function () {\n",
            include_str!("bootstrap/interfaces.js"),
            "\n",
            include_str!("bootstrap/node_constants.js"),
            "\n})();\n"
        ),
        &[
            "Node",
            "Document",
            "HTMLDocument",
            "Window",
            "Element",
            "HTMLElement",
            "EventTarget",
            "CharacterData",
            "Text",
            "Comment",
            "DocumentFragment",
            "HTMLInputElement",
            "HTMLTextAreaElement",
            "HTMLSelectElement",
            "HTMLButtonElement",
            "HTMLAnchorElement",
            "HTMLIFrameElement",
            "HTMLImageElement",
            "SVGElement",
            "Event",
            "CustomEvent",
            "UIEvent",
            "MouseEvent",
            "PointerEvent",
            "KeyboardEvent",
            "InputEvent",
            "CompositionEvent",
            "FocusEvent",
            "SubmitEvent",
            "AnimationEvent",
            "TransitionEvent",
            "ClipboardEvent",
            "DataTransfer",
        ],
    ),
    (
        concat!(
            "(function () {\n",
            include_str!("bootstrap/style.js"),
            "\n})();\n"
        ),
        &["__blitz_wrap_style"],
    ),
    (
        concat!(
            "(function () {\n",
            include_str!("bootstrap/dom_exception.js"),
            "\n})();\n"
        ),
        &["DOMException"],
    ),
    (
        concat!(
            "(function () {\n",
            include_str!("bootstrap/css.js"),
            "\n})();\n"
        ),
        &["__blitz_css_escape_chunk"],
    ),
    (
        include_str!("../geometry.js"),
        &[
            "DOMPoint",
            "DOMPointReadOnly",
            "DOMRect",
            "DOMRectReadOnly",
            "DOMRectList",
            "DOMQuad",
            "DOMMatrix",
            "DOMMatrixReadOnly",
            "SVGPoint",
            "SVGRect",
            "SVGMatrix",
            "WebKitCSSMatrix",
            "MessageChannel",
            "MessagePort",
        ],
    ),
];

/// Installs the lazy getters; `__blitz_load_lazy_chunk(id)` is the
/// native that evaluates a chunk on first access.
pub(super) const LAZY_INSTALL_JS: &str = r#"
(function () {
  var chunks = [
    ["CSSStyleSheet","StyleSheet","StyleSheetList","CSSRule","CSSRuleList",
     "MediaList","__blitz_style_sheets","__blitz_sheet_for_node"],
    ["URLSearchParams"],
    ["fetch","Headers","Response"],
    ["Node","Document","HTMLDocument","Window","Element","HTMLElement",
     "EventTarget","CharacterData","Text","Comment","DocumentFragment",
     "HTMLInputElement","HTMLTextAreaElement","HTMLSelectElement",
     "HTMLButtonElement","HTMLAnchorElement","HTMLIFrameElement",
     "HTMLImageElement","SVGElement","Event","CustomEvent","UIEvent",
     "MouseEvent","PointerEvent","KeyboardEvent","InputEvent",
     "CompositionEvent","FocusEvent","SubmitEvent","AnimationEvent",
     "TransitionEvent","ClipboardEvent","DataTransfer"],
    ["__blitz_wrap_style"],
    ["DOMException"],
    ["__blitz_css_escape_chunk"],
    ["DOMPoint","DOMPointReadOnly","DOMRect","DOMRectReadOnly","DOMRectList",
     "DOMQuad","DOMMatrix","DOMMatrixReadOnly","SVGPoint","SVGRect",
     "SVGMatrix","WebKitCSSMatrix","MessageChannel","MessagePort"]
  ];
  chunks.forEach(function (names, id) {
    names.forEach(function (name) {
      if (name in globalThis) return;
      Object.defineProperty(globalThis, name, {
        configurable: true,
        enumerable: false,
        get: function () {
          names.forEach(function (n) { delete globalThis[n]; });
          __blitz_load_lazy_chunk(id);
          return globalThis[name];
        },
        set: function (value) {
          Object.defineProperty(globalThis, name, {
            value: value, writable: true, configurable: true, enumerable: true
          });
        }
      });
    });
  });
})();
"#;

// Concatenate into one IIFE to preserve shared lexical bindings, installation
// order, and short-circuiting on errors. The stylesheet chunk is lazy
// (see LAZY_CHUNKS above).
pub(super) const BOOTSTRAP_JS: &str = concat!(
    "
(function () {
",
    include_str!("bootstrap/window.js"),
    "
",
    include_str!("bootstrap/fonts.js"),
    "
",
    // classList/dataset live in the lazy interfaces chunk; install
    // self-replacing stubs so first property access loads it.
    r#"
    if (document.documentElement) {
      var __elementProto = Object.getPrototypeOf(document.documentElement);
      ["classList", "dataset"].forEach(function (name) {
        Object.defineProperty(__elementProto, name, {
          configurable: true,
          get: function () {
            delete __elementProto.classList;
            delete __elementProto.dataset;
            __blitz_load_lazy_chunk(3);
            return this[name];
          }
        });
      });
    }
    if (typeof CSS === "object" && typeof CSS.escape !== "function") {
      Object.defineProperty(CSS, "escape", {
        configurable: true,
        get: function () {
          delete CSS.escape;
          __blitz_load_lazy_chunk(6);
          return CSS.escape;
        }
      });
    }
    "#,
    "})();
",
);

pub(super) fn register_globals(ctx: &DomCtx, base_url: Option<&Url>, context: &mut Context) {
    register_global_fn(
        context,
        "__blitz_parse_search_params",
        1,
        parse_search_params,
    );
    // `document`
    let root_id = ctx.doc.borrow().root_node().id;
    let document_wrapper = node_wrapper(ctx, root_id, context);
    register_global(context, "document", document_wrapper.into());

    // `window` and friends (aliases for the global object)
    let global: JsValue = context.global_object().into();
    register_global(context, "window", global.clone());
    register_global(context, "self", global.clone());
    // There is only ever a single frame, so `parent` and `top` refer to the
    // window itself and `opener` is null
    register_global(context, "parent", global.clone());
    register_global(context, "top", global);
    register_global(context, "opener", JsValue::null());

    // `location`
    let location = window::build_location(base_url, context);
    register_global(context, "location", location);

    // `navigator`
    let navigator = ObjectInitializer::new(context)
        .property(
            js_string!("userAgent"),
            js_string!("Mozilla/5.0 (compatible; Blitz)"),
            Attribute::all(),
        )
        .build();
    register_global(context, "navigator", navigator.into());

    // Timers and window event listeners
    register_global_fn(context, "setTimeout", 2, timers::set_timeout);
    register_global_fn(context, "clearTimeout", 1, timers::clear_timer);
    register_global_fn(context, "setInterval", 2, timers::set_interval);
    register_global_fn(context, "clearInterval", 1, timers::clear_timer);
    register_global_fn(
        context,
        "requestAnimationFrame",
        1,
        timers::request_animation_frame,
    );
    register_global_fn(context, "cancelAnimationFrame", 1, timers::clear_timer);
    register_global_fn(
        context,
        "addEventListener",
        2,
        events::window_add_event_listener,
    );
    register_global_fn(
        context,
        "removeEventListener",
        2,
        events::window_remove_event_listener,
    );

    // blitz-reader fork: lazy bootstrap chunk loader
    register_global_fn(context, "__blitz_load_lazy_chunk", 1, load_lazy_chunk);

    // Embedder message channel (see `ScriptDocument::take_messages`)
    register_global_fn(context, "__blitz_send_message", 1, window::send_message);

    // Synchronous resource fetch backing the bootstrap's `fetch()`
    register_global_fn(context, "__blitz_fetch_sync", 1, fetch::fetch_sync);

    // CSS property support check, used by the style Proxy's `has` trap
    register_global_fn(
        context,
        "__blitz_css_property_names",
        0,
        css::css_property_names,
    );
    register_global_fn(
        context,
        "__blitz_css_property_supported",
        1,
        css::css_property_supported,
    );

    // `getComputedStyle`
    register_global_fn(context, "getComputedStyle", 1, css::get_computed_style);
    register_global_fn(
        context,
        "getSelection",
        0,
        crate::dom::selection::get_selection,
    );
    register_global_fn(context, "__blitz_parse_transform", 1, css::parse_transform);

    // CSSOM stylesheet natives (`__blitz_sheet_*`), used by the bootstrap's
    // `CSSStyleSheet` / `CSSRule` implementation
    crate::dom::stylesheet::register(context);

    // Viewport dimensions
    register_global_accessor(context, "innerWidth", window::inner_width);
    register_global_accessor(context, "innerHeight", window::inner_height);
    register_global_accessor(context, "outerWidth", window::inner_width);
    register_global_accessor(context, "outerHeight", window::inner_height);
    register_global_accessor(context, "devicePixelRatio", window::device_pixel_ratio);

    // Viewport scrolling
    register_global_accessor(context, "scrollX", window::scroll_x);
    register_global_accessor(context, "scrollY", window::scroll_y);
    register_global_accessor(context, "pageXOffset", window::scroll_x);
    register_global_accessor(context, "pageYOffset", window::scroll_y);
    register_global_fn(context, "scroll", 2, window::window_scroll_to);
    register_global_fn(context, "scrollTo", 2, window::window_scroll_to);
    register_global_fn(context, "scrollBy", 2, window::window_scroll_by);

    // The `CSS` namespace object. `CSS.escape` is defined in the JS bootstrap.
    let css_namespace = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(css::css_supports),
            js_string!("supports"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(css::css_register_property),
            js_string!("registerProperty"),
            1,
        )
        .build();
    register_global(context, "CSS", css_namespace.into());
}

fn parse_search_params(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    use boa_engine::object::builtins::JsArray;

    let input = args[0].to_string(context)?.to_std_string_lossy();
    let pairs = url::form_urlencoded::parse(input.as_bytes())
        .map(|(name, value)| {
            JsArray::from_iter(
                [
                    JsValue::from(JsString::from(name.as_ref())),
                    JsValue::from(JsString::from(value.as_ref())),
                ],
                context,
            )
            .into()
        })
        .collect::<Vec<JsValue>>();
    Ok(JsArray::from_iter(pairs, context).into())
}

fn register_global(context: &mut Context, name: &str, value: JsValue) {
    context
        .register_global_property(
            JsString::from(name),
            value,
            Attribute::WRITABLE.union(Attribute::CONFIGURABLE),
        )
        .expect("failed to register global");
}

fn register_global_accessor(
    context: &mut Context,
    name: &str,
    getter: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) {
    use boa_engine::object::FunctionObjectBuilder;
    use boa_engine::property::{PropertyDescriptor, PropertyKey};

    let getter_fn =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(getter))
            .name(JsString::from(format!("get {name}")))
            .length(0)
            .build();
    context
        .global_object()
        .define_property_or_throw(
            PropertyKey::from(JsString::from(name)),
            PropertyDescriptor::builder()
                .get(getter_fn)
                .enumerable(false)
                .configurable(true)
                .build(),
            context,
        )
        .expect("failed to register global accessor");
}

fn register_global_fn(
    context: &mut Context,
    name: &str,
    length: usize,
    body: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) {
    context
        .register_global_callable(
            JsString::from(name),
            length,
            NativeFunction::from_fn_ptr(body),
        )
        .expect("failed to register global function");
}

/// blitz-reader fork: evaluate a lazy bootstrap chunk by id. The JS
/// getter has already deleted the chunk's lazy properties, so the
/// chunk's own `globalThis.X = ...` assignments land normally.
fn load_lazy_chunk(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let id = args
        .first()
        .map(|v| v.to_number(context))
        .transpose()?
        .unwrap_or(-1.0);
    if let Some((source, _)) = LAZY_CHUNKS.get(id as usize) {
        context.eval(boa_engine::Source::from_bytes(source))?;
    }
    Ok(JsValue::undefined())
}
