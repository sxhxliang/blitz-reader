//! Global registration and the lazy JavaScript bootstrap.

use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::object::{FunctionObjectBuilder, JsObject, ObjectInitializer};
use boa_engine::property::{Attribute, PropertyDescriptor, PropertyKey};
use boa_engine::{Context, JsResult, JsString, JsValue, NativeFunction, Source, js_string};
use url::Url;

use super::{css, events, fetch, timers, window};
use crate::dom::node_wrapper;
use crate::state::DomCtx;

// blitz-reader fork: lazy bindings. Parsing+executing the full JS
// bootstrap cost ~35ms per page in the sandbox, of which the CSSOM
// stylesheet API (22KB) and geometry interfaces (48KB) were ~70% and
// are rarely touched by article pages. Every JS bootstrap chunk is
// installed as lazy global getters instead: first access evaluates
// the chunk (which replaces the getter with the real value). Native
// helpers that call `__blitz_style_sheets` / `__blitz_sheet_for_node`
// through the global object trigger the same path.
// `getBoundingClientRect` returns the native plain rect until
// geometry loads. Nothing is evaluated eagerly: even the getters are
// installed natively (see `install_lazy_bindings`), because parsing
// the installer script itself cost ~0.8ms per page.
/// How a lazy chunk installs itself on first access. Most chunks are
/// JavaScript source; `fetch` is native because parsing its JS
/// implementation (classes, private fields, generators) cost ~1.5ms
/// on every page that fetched anything, while building the same
/// surface natively costs microseconds.
pub(super) enum LazyChunk {
    Js(&'static str),
    Native(fn(&mut Context) -> JsResult<()>),
}

use LazyChunk::{Js, Native};

pub(super) const LAZY_CHUNKS: &[(LazyChunk, &[&str])] = &[
    (
        Js(concat!(
            "(function () {\n",
            include_str!("bootstrap/stylesheets.js"),
            "\n})();\n"
        )),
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
        Js(concat!(
            "(function () {\n",
            include_str!("bootstrap/url_search_params.js"),
            "\n})();\n"
        )),
        &["URLSearchParams"],
    ),
    (
        Native(fetch::install_fetch_globals),
        &["fetch", "Headers", "Response"],
    ),
    (
        Js(concat!(
            "(function () {\n",
            include_str!("bootstrap/interfaces.js"),
            "\n",
            include_str!("bootstrap/node_constants.js"),
            "\n})();\n"
        )),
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
        Js(concat!(
            "(function () {\n",
            include_str!("bootstrap/style.js"),
            "\n})();\n"
        )),
        &["__blitz_wrap_style"],
    ),
    (
        Js(concat!(
            "(function () {\n",
            include_str!("bootstrap/dom_exception.js"),
            "\n})();\n"
        )),
        &["DOMException"],
    ),
    (
        Js(concat!(
            "(function () {\n",
            include_str!("bootstrap/css.js"),
            "\n})();\n"
        )),
        &["__blitz_css_escape_chunk"],
    ),
    (
        Js(include_str!("../geometry.js")),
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
    (
        Js(concat!(
            "(function () {\n",
            include_str!("bootstrap/window.js"),
            "\n})();\n"
        )),
        &["history"],
    ),
    (
        Js(concat!(
            "(function () {\n",
            include_str!("bootstrap/shims.js"),
            "\n})();\n"
        )),
        &[
            "localStorage",
            "sessionStorage",
            "performance",
            "matchMedia",
            "IntersectionObserver",
            "MutationObserver",
            "ResizeObserver",
            "Worker",
        ],
    ),
    (
        Native(super::install_console_extensions),
        &[
            "console",
            "atob",
            "btoa",
            "TextEncoder",
            "TextDecoder",
            "structuredClone",
            "queueMicrotask",
            "URL",
        ],
    ),
];

/// Chunk ids referenced by the native stubs below.
const CHUNK_INTERFACES: usize = 3;
const CHUNK_CSS_ESCAPE: usize = 6;

/// Evaluate a lazy chunk by id. The caller deletes the chunk's lazy
/// properties first, so the chunk's own `globalThis.X = ...`
/// assignments land normally.
fn load_chunk(context: &mut Context, id: usize) -> JsResult<()> {
    match LAZY_CHUNKS.get(id) {
        Some((Js(source), _)) => {
            context.eval(Source::from_bytes(source))?;
        }
        Some((Native(install), _)) => install(context)?,
        None => {}
    }
    Ok(())
}

fn define_lazy_accessor(
    obj: &JsObject,
    name: &'static str,
    getter: NativeFunction,
    context: &mut Context,
) {
    let getter_fn = FunctionObjectBuilder::new(context.realm(), getter)
        .name(JsString::from(format!("get {name}")))
        .length(0)
        .build();
    // Assignment before first access replaces the lazy accessor with a
    // plain data property (a page polyfilling the API itself).
    let setter_fn = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure(move |this, args, context| {
            let value = args.first().cloned().unwrap_or_default();
            if let Some(obj) = this.as_object() {
                obj.define_property_or_throw(
                    PropertyKey::from(JsString::from(name)),
                    PropertyDescriptor::builder()
                        .value(value)
                        .writable(true)
                        .enumerable(true)
                        .configurable(true)
                        .build(),
                    context,
                )?;
            }
            Ok(JsValue::undefined())
        }),
    )
    .name(JsString::from(format!("set {name}")))
    .length(1)
    .build();
    obj.define_property_or_throw(
        PropertyKey::from(JsString::from(name)),
        PropertyDescriptor::builder()
            .get(getter_fn)
            .set(setter_fn)
            .enumerable(false)
            .configurable(true)
            .build(),
        context,
    )
    .expect("failed to define lazy accessor");
}

/// Install the lazy bootstrap: a getter per chunk global, plus the
/// `classList`/`dataset`/`CSS.escape`/`document.fonts` stubs whose
/// real implementations live in chunks (or, for fonts, are built
/// natively on first access). Runs after `register_globals` and
/// evaluates no JavaScript.
pub(super) fn install_lazy_bindings(ctx: &DomCtx, context: &mut Context) {
    let global = context.global_object();
    for (id, (_, names)) in LAZY_CHUNKS.iter().enumerate() {
        for &name in *names {
            let key = PropertyKey::from(JsString::from(name));
            if global.has_property(key, context).unwrap_or(true) {
                continue;
            }
            define_lazy_accessor(
                &global,
                name,
                NativeFunction::from_copy_closure(move |_this, _args, context| {
                    let global = context.global_object();
                    for &n in LAZY_CHUNKS[id].1 {
                        let _ = global.delete_property_or_throw(JsString::from(n), context);
                    }
                    load_chunk(context, id)?;
                    global.get(JsString::from(name), context)
                }),
                context,
            );
        }
    }

    // classList/dataset live in the lazy interfaces chunk; the stubs
    // delete themselves, load it, and re-read the property.
    let element_proto = ctx.state.borrow().protos().element.clone();
    for name in ["classList", "dataset"] {
        define_lazy_accessor(
            &element_proto,
            name,
            NativeFunction::from_copy_closure(move |this, _args, context| {
                let proto = crate::dom::dom_ctx(context)?
                    .state
                    .borrow()
                    .protos()
                    .element
                    .clone();
                for n in ["classList", "dataset"] {
                    let _ = proto.delete_property_or_throw(JsString::from(n), context);
                }
                load_chunk(context, CHUNK_INTERFACES)?;
                this.as_object()
                    .map(|obj| obj.get(JsString::from(name), context))
                    .transpose()
                    .map(|value| value.unwrap_or_default())
            }),
            context,
        );
    }

    // `CSS.escape` lives in its own chunk.
    if let Ok(css) = global.get(js_string!("CSS"), context)
        && let Some(css) = css.as_object()
    {
        define_lazy_accessor(
            &css,
            "escape",
            NativeFunction::from_copy_closure(move |this, _args, context| {
                if let Some(css) = this.as_object() {
                    let _ = css.delete_property_or_throw(js_string!("escape"), context);
                }
                load_chunk(context, CHUNK_CSS_ESCAPE)?;
                this.as_object()
                    .map(|obj| obj.get(js_string!("escape"), context))
                    .transpose()
                    .map(|value| value.unwrap_or_default())
            }),
            context,
        );
    }

    // `document.fonts` (FontFaceSet stub: all fonts report as loaded),
    // built natively on first access and cached as an own property.
    let document_proto = ctx.state.borrow().protos().document.clone();
    define_lazy_accessor(
        &document_proto,
        "fonts",
        NativeFunction::from_fn_ptr(document_fonts),
        context,
    );
}

fn document_fonts(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let font_face_set = ObjectInitializer::new(context)
        .property(js_string!("status"), js_string!("loaded"), Attribute::all())
        .property(js_string!("size"), 0, Attribute::all())
        .function(
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::from(true))),
            js_string!("check"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(|_, _, context| {
                Ok(
                    JsPromise::resolve(JsValue::from(JsArray::from_iter([], context)), context)?
                        .into(),
                )
            }),
            js_string!("load"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
            js_string!("forEach"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
            js_string!("addEventListener"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
            js_string!("removeEventListener"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::from(true))),
            js_string!("dispatchEvent"),
            0,
        )
        .build();
    let ready = JsPromise::resolve(font_face_set.clone(), context)?;
    font_face_set
        .set(js_string!("ready"), ready, false, context)
        .expect("failed to set document.fonts.ready");
    if let Some(document) = this.as_object() {
        document
            .define_property_or_throw(
                PropertyKey::from(js_string!("fonts")),
                PropertyDescriptor::builder()
                    .value(font_face_set.clone())
                    .writable(true)
                    .enumerable(true)
                    .configurable(true)
                    .build(),
                context,
            )
            .expect("failed to cache document.fonts");
    }
    Ok(font_face_set.into())
}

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

    // The `CSS` namespace object. `CSS.escape` is a lazy chunk stub
    // installed by `install_lazy_bindings`.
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

pub(super) fn register_global(context: &mut Context, name: &str, value: JsValue) {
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

/// blitz-reader fork: evaluate a lazy bootstrap chunk by id. The
/// native getters delete the chunk's lazy properties themselves; this
/// entry point remains for embedder/bootstrap compatibility.
fn load_lazy_chunk(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let id = args
        .first()
        .map(|v| v.to_number(context))
        .transpose()?
        .unwrap_or(-1.0);
    if id >= 0.0 {
        load_chunk(context, id as usize)?;
    }
    Ok(JsValue::undefined())
}
