//! Native `fetch` / `Headers` / `Response` (blitz-reader fork).
//!
//! Upstream implemented these in a JS bootstrap chunk; parsing that
//! chunk (classes with private fields and generator methods) cost
//! ~1.5ms on every page that fetched anything. The same surface is
//! built natively here, installed lazily on first access to any of
//! the three globals (see `bootstrap::LAZY_CHUNKS`), so pages that
//! never fetch pay nothing and pages that do pay microseconds.
//!
//! Semantics match the JS implementation it replaces: only GET/HEAD,
//! the request goes through the embedder's synchronous
//! [`ScriptFetcher`](crate::fetch::ScriptFetcher) if the document may
//! load the URL ([`document_may_load`]), a missing resource yields a
//! 404 response, any other failure rejects with a `TypeError`.
//! Request headers/body/signal in `init` are ignored, as before.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use boa_engine::object::builtins::{AlignedVec, JsArray, JsArrayBuffer, JsPromise};
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{Attribute, PropertyDescriptor, PropertyKey};
use boa_engine::{
    Context, Finalize, JsData, JsNativeError, JsResult, JsString, JsSymbol, JsValue,
    NativeFunction, Trace, js_string,
};
use url::Url;

use super::bootstrap::register_global;
use crate::dom::{define_accessor, define_method, dom_ctx, js_str, to_rust_string};
use crate::fetch::{FetchError, document_may_load};

#[derive(Trace, Finalize, JsData)]
struct HeadersRef {
    /// Lower-cased name -> combined value, in insertion order.
    #[unsafe_ignore_trace]
    entries: Rc<RefCell<Vec<(String, String)>>>,
}

#[derive(Trace, Finalize, JsData)]
struct ResponseRef {
    #[unsafe_ignore_trace]
    body: String,
    #[unsafe_ignore_trace]
    used: Cell<bool>,
    /// Prototype to build `clone()`s with (the Response prototype).
    proto: JsObject,
    /// Prototype for the `headers` value (the Headers prototype).
    headers_proto: JsObject,
}

type NativeFn = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

/// Install the `fetch`, `Headers` and `Response` globals. Called by
/// the lazy-binding getter on first access; the lazy properties have
/// already been deleted.
pub(super) fn install_fetch_globals(context: &mut Context) -> JsResult<()> {
    let headers_proto = JsObject::with_object_proto(context.intrinsics());
    for (name, length, body) in [
        ("append", 2, headers_append as NativeFn),
        ("set", 2, headers_set),
        ("get", 1, headers_get),
        ("has", 1, headers_has),
        ("delete", 1, headers_delete),
        ("forEach", 1, headers_for_each),
        ("entries", 0, headers_entries),
        ("keys", 0, headers_keys),
        ("values", 0, headers_values),
    ] {
        define_method(&headers_proto, name, length, body, context);
    }
    define_method(
        &headers_proto,
        "[Symbol.iterator]",
        0,
        headers_entries,
        context,
    );
    // define_method keyed the iterator by its name string; re-key it
    // under the actual symbol.
    let iterator_fn = headers_proto.get(js_string!("[Symbol.iterator]"), context)?;
    let _ = headers_proto.delete_property_or_throw(js_string!("[Symbol.iterator]"), context);
    headers_proto.define_property_or_throw(
        PropertyKey::from(JsSymbol::iterator()),
        PropertyDescriptor::builder()
            .value(iterator_fn)
            .writable(true)
            .enumerable(false)
            .configurable(true)
            .build(),
        context,
    )?;

    let response_proto = JsObject::with_object_proto(context.intrinsics());
    for (name, length, body) in [
        ("text", 0, response_text as NativeFn),
        ("json", 0, response_json),
        ("arrayBuffer", 0, response_array_buffer),
        ("clone", 0, response_clone),
    ] {
        define_method(&response_proto, name, length, body, context);
    }
    define_accessor(&response_proto, "ok", Some(response_ok), None, context);
    define_accessor(
        &response_proto,
        "bodyUsed",
        Some(response_body_used),
        None,
        context,
    );

    let headers_ctor = make_constructor(
        "Headers",
        1,
        &headers_proto,
        NativeFunction::from_copy_closure_with_captures(
            |this, args, proto, context| {
                require_new(this, context, "Headers")?;
                let entries = parse_headers_init(args.first(), proto, context)?;
                Ok(JsObject::from_proto_and_data(
                    Some(proto.clone()),
                    HeadersRef {
                        entries: Rc::new(RefCell::new(entries)),
                    },
                )
                .into())
            },
            headers_proto.clone(),
        ),
        context,
    );
    let response_ctor = make_constructor(
        "Response",
        0,
        &response_proto,
        NativeFunction::from_copy_closure_with_captures(
            |this, args, protos, context| {
                require_new(this, context, "Response")?;
                let (proto, headers_proto) = protos;
                make_response(
                    args.first(),
                    args.get(1),
                    proto,
                    headers_proto,
                    context,
                )
                .map(Into::into)
            },
            (response_proto.clone(), headers_proto.clone()),
        ),
        context,
    );
    let fetch_fn = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_this, args, protos, context| {
                let (proto, headers_proto) = protos;
                fetch_impl(args, proto, headers_proto, context)
            },
            (response_proto, headers_proto),
        ),
    )
    .name(js_string!("fetch"))
    .length(1)
    .build();

    register_global(context, "Headers", headers_ctor);
    register_global(context, "Response", response_ctor);
    register_global(context, "fetch", fetch_fn.into());
    Ok(())
}

/// Build a constructor function object wired to `proto`
/// (`ctor.prototype === proto`, `proto.constructor === ctor`).
fn make_constructor(
    name: &str,
    length: usize,
    proto: &JsObject,
    body: NativeFunction,
    context: &mut Context,
) -> JsValue {
    let ctor = FunctionObjectBuilder::new(context.realm(), body)
        .name(JsString::from(name))
        .length(length)
        .constructor(true)
        .build();
    ctor.define_property_or_throw(
        js_string!("prototype"),
        PropertyDescriptor::builder()
            .value(proto.clone())
            .writable(false)
            .enumerable(false)
            .configurable(false)
            .build(),
        context,
    )
    .expect("failed to define constructor prototype");
    proto
        .define_property_or_throw(
            js_string!("constructor"),
            PropertyDescriptor::builder()
                .value(ctor.clone())
                .writable(true)
                .enumerable(false)
                .configurable(true)
                .build(),
            context,
        )
        .expect("failed to define prototype constructor");
    ctor.into()
}

/// Class constructors throw when called without `new`. With a native
/// constructor that is approximated by checking `this`: a plain call
/// gets `undefined` (strict) or the global object (sloppy), while
/// `new` gets a fresh object inheriting the prototype.
fn require_new(this: &JsValue, context: &mut Context, name: &str) -> JsResult<()> {
    let is_global = this
        .as_object()
        .is_some_and(|obj| JsObject::equals(&obj, &context.global_object()));
    if this.is_undefined() || is_global {
        return Err(JsNativeError::typ()
            .with_message(format!(
                "Class constructor {name} cannot be invoked without 'new'"
            ))
            .into());
    }
    Ok(())
}

fn headers_ref(this: &JsValue) -> JsResult<Rc<RefCell<Vec<(String, String)>>>> {
    this.as_object()
        .and_then(|obj| {
            obj.downcast_ref::<HeadersRef>()
                .map(|headers| Rc::clone(&headers.entries))
        })
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Illegal invocation: not a Headers object")
                .into()
        })
}

fn append_entry(entries: &mut Vec<(String, String)>, name: &str, value: &str) {
    let key = name.to_ascii_lowercase();
    if let Some((_, existing)) = entries.iter_mut().find(|(k, _)| *k == key) {
        existing.push_str(", ");
        existing.push_str(value);
    } else {
        entries.push((key, value.to_string()));
    }
}

/// Parse a `HeadersInit`: a Headers instance, a sequence of
/// `[name, value]` pairs, or a plain object. Returns combined
/// entries in insertion order.
fn parse_headers_init(
    init: Option<&JsValue>,
    _proto: &JsObject,
    context: &mut Context,
) -> JsResult<Vec<(String, String)>> {
    let mut entries = Vec::new();
    let Some(init) = init.filter(|value| !value.is_null_or_undefined()) else {
        return Ok(entries);
    };
    let Some(obj) = init.as_object() else {
        return Ok(entries);
    };
    if let Some(other) = obj.downcast_ref::<HeadersRef>() {
        // Sorted like iteration order (the JS implementation copied
        // via the iterator, which sorts by name).
        let mut copied = other.entries.borrow().clone();
        copied.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, value) in copied {
            append_entry(&mut entries, &name, &value);
        }
        return Ok(entries);
    }
    if let Ok(array) = JsArray::from_object(obj.clone()) {
        for index in 0..array.length(context)? {
            let pair = array.get(index, context)?;
            if let Some(pair) = pair.as_object().and_then(|pair| JsArray::from_object(pair).ok()) {
                let name = to_rust_string(&pair.get(0, context)?, context)?;
                let value = to_rust_string(&pair.get(1, context)?, context)?;
                append_entry(&mut entries, &name, &value);
            }
        }
        return Ok(entries);
    }
    for key in obj.own_property_keys(context)? {
        if let PropertyKey::String(name) = key {
            let value = obj.get(name.clone(), context)?;
            append_entry(
                &mut entries,
                &name.to_std_string_lossy(),
                &to_rust_string(&value, context)?,
            );
        }
    }
    Ok(entries)
}

fn headers_append(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let entries = headers_ref(this)?;
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let value = to_rust_string(args.get(1).unwrap_or(&JsValue::undefined()), context)?;
    append_entry(&mut entries.borrow_mut(), &name, &value);
    Ok(JsValue::undefined())
}

fn headers_set(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let entries = headers_ref(this)?;
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?
        .to_ascii_lowercase();
    let value = to_rust_string(args.get(1).unwrap_or(&JsValue::undefined()), context)?;
    let mut entries = entries.borrow_mut();
    if let Some((_, existing)) = entries.iter_mut().find(|(k, _)| *k == name) {
        *existing = value;
    } else {
        entries.push((name, value));
    }
    Ok(JsValue::undefined())
}

fn headers_get(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let entries = headers_ref(this)?;
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?
        .to_ascii_lowercase();
    Ok(entries
        .borrow()
        .iter()
        .find(|(k, _)| *k == name)
        .map_or(JsValue::null(), |(_, value)| js_str(value)))
}

fn headers_has(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let entries = headers_ref(this)?;
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?
        .to_ascii_lowercase();
    Ok(JsValue::from(
        entries.borrow().iter().any(|(k, _)| *k == name),
    ))
}

fn headers_delete(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let entries = headers_ref(this)?;
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?
        .to_ascii_lowercase();
    entries.borrow_mut().retain(|(k, _)| *k != name);
    Ok(JsValue::undefined())
}

/// Entries sorted by name, as iteration exposes them.
fn sorted_entries(this: &JsValue) -> JsResult<Vec<(String, String)>> {
    let entries = headers_ref(this)?;
    let mut sorted = entries.borrow().clone();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(sorted)
}

fn headers_for_each(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let callback = args
        .first()
        .and_then(JsValue::as_object)
        .filter(|obj| obj.is_callable())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Headers.forEach: callback is not a function")
        })?;
    let this_arg = args.get(1).cloned().unwrap_or_default();
    for (name, value) in sorted_entries(this)? {
        callback.call(
            &this_arg,
            &[js_str(&value), js_str(&name), this.clone()],
            context,
        )?;
    }
    Ok(JsValue::undefined())
}

/// Wrap a JS array in its own iterator, so `entries()` etc. return
/// real iterators (with `.next()`) rather than arrays.
fn array_iterator(array: JsArray, context: &mut Context) -> JsResult<JsValue> {
    let obj: JsObject = array.into();
    let method = obj
        .get(PropertyKey::from(JsSymbol::iterator()), context)?
        .as_object()
        .filter(|method| method.is_callable())
        .ok_or_else(|| JsNativeError::typ().with_message("array is not iterable"))?;
    method.call(&obj.into(), &[], context)
}

fn headers_entries(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let pairs = sorted_entries(this)?
        .into_iter()
        .map(|(name, value)| {
            JsValue::from(JsArray::from_iter([js_str(&name), js_str(&value)], context))
        })
        .collect::<Vec<_>>();
    array_iterator(JsArray::from_iter(pairs, context), context)
}

fn headers_keys(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let keys = sorted_entries(this)?
        .into_iter()
        .map(|(name, _)| js_str(&name))
        .collect::<Vec<_>>();
    array_iterator(JsArray::from_iter(keys, context), context)
}

fn headers_values(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let values = sorted_entries(this)?
        .into_iter()
        .map(|(_, value)| js_str(&value))
        .collect::<Vec<_>>();
    array_iterator(JsArray::from_iter(values, context), context)
}

fn make_response(
    body: Option<&JsValue>,
    init: Option<&JsValue>,
    proto: &JsObject,
    headers_proto: &JsObject,
    context: &mut Context,
) -> JsResult<JsObject> {
    let body = match body {
        Some(value) if !value.is_null_or_undefined() => to_rust_string(value, context)?,
        _ => String::new(),
    };
    let init = init.and_then(JsValue::as_object);
    let get = |name: &str, context: &mut Context| -> JsResult<Option<JsValue>> {
        match &init {
            Some(init) => {
                let value = init.get(JsString::from(name), context)?;
                Ok((!value.is_undefined()).then_some(value))
            }
            None => Ok(None),
        }
    };
    let status = match get("status", context)? {
        Some(value) => value.to_number(context)?,
        None => 200.0,
    };
    if status.fract() != 0.0 || !(200.0..=599.0).contains(&status) {
        return Err(JsNativeError::range()
            .with_message(format!(
                "The status provided ({status}) is outside the range [200, 599]."
            ))
            .into());
    }
    let status_text = match get("statusText", context)? {
        Some(value) => to_rust_string(&value, context)?,
        None => String::new(),
    };
    let url = match get("url", context)? {
        Some(value) => to_rust_string(&value, context)?,
        None => String::new(),
    };
    let headers_init = get("headers", context)?;
    let headers_entries = parse_headers_init(headers_init.as_ref(), headers_proto, context)?;
    let headers = JsObject::from_proto_and_data(
        Some(headers_proto.clone()),
        HeadersRef {
            entries: Rc::new(RefCell::new(headers_entries)),
        },
    );

    let response = JsObject::from_proto_and_data(
        Some(proto.clone()),
        ResponseRef {
            body,
            used: Cell::new(false),
            proto: proto.clone(),
            headers_proto: headers_proto.clone(),
        },
    );
    // Own, enumerable, read-only fields, as the JS implementation
    // defined them.
    for (name, value) in [
        ("status", JsValue::from(status)),
        ("statusText", js_str(&status_text)),
        ("headers", headers.into()),
        ("url", js_str(&url)),
        ("type", js_str("basic")),
        ("redirected", JsValue::from(false)),
    ] {
        response.define_property_or_throw(
            JsString::from(name),
            PropertyDescriptor::builder()
                .value(value)
                .writable(false)
                .enumerable(true)
                .configurable(false)
                .build(),
            context,
        )?;
    }
    Ok(response)
}

/// Consume the body once; the second read rejects.
fn consume_body(this: &JsValue, context: &mut Context) -> Result<String, JsValue> {
    let Some(obj) = this.as_object() else {
        return Err(rejected_type_error(
            "Illegal invocation: not a Response object",
            context,
        ));
    };
    let Some(response) = obj.downcast_ref::<ResponseRef>() else {
        return Err(rejected_type_error(
            "Illegal invocation: not a Response object",
            context,
        ));
    };
    if response.used.replace(true) {
        return Err(rejected_type_error("body stream already read", context));
    }
    Ok(response.body.clone())
}

fn rejected_type_error(message: &str, context: &mut Context) -> JsValue {
    JsPromise::reject(
        JsNativeError::typ().with_message(message.to_string()),
        context,
    )
    .map(Into::into)
    .unwrap_or_default()
}

fn response_text(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    match consume_body(this, context) {
        Ok(body) => Ok(JsPromise::resolve(js_str(&body), context)?.into()),
        Err(rejected) => Ok(rejected),
    }
}

fn response_json(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let body = match consume_body(this, context) {
        Ok(body) => body,
        Err(rejected) => return Ok(rejected),
    };
    let parse = context
        .global_object()
        .get(js_string!("JSON"), context)?
        .as_object()
        .and_then(|json| json.get(js_string!("parse"), context).ok())
        .and_then(|parse| parse.as_object())
        .filter(|parse| parse.is_callable());
    let Some(parse) = parse else {
        return Ok(rejected_type_error("JSON.parse is unavailable", context));
    };
    match parse.call(&JsValue::undefined(), &[js_str(&body)], context) {
        Ok(value) => Ok(JsPromise::resolve(value, context)?.into()),
        Err(error) => Ok(JsPromise::reject(error, context)?.into()),
    }
}

fn response_array_buffer(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let body = match consume_body(this, context) {
        Ok(body) => body,
        Err(rejected) => return Ok(rejected),
    };
    let buffer = JsArrayBuffer::from_byte_block(
        AlignedVec::from_iter(0, body.bytes()),
        context,
    )?;
    Ok(JsPromise::resolve(JsValue::from(buffer), context)?.into())
}

fn response_clone(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let obj = this.as_object().ok_or_else(|| {
        JsNativeError::typ().with_message("Illegal invocation: not a Response object")
    })?;
    let (body, proto, headers_proto) = {
        let response = obj.downcast_ref::<ResponseRef>().ok_or_else(|| {
            JsNativeError::typ().with_message("Illegal invocation: not a Response object")
        })?;
        if response.used.get() {
            return Err(JsNativeError::typ()
                .with_message("Response body is already used")
                .into());
        }
        (
            response.body.clone(),
            response.proto.clone(),
            response.headers_proto.clone(),
        )
    };
    let status = obj.get(js_string!("status"), context)?;
    let status_text = obj.get(js_string!("statusText"), context)?;
    let headers = obj.get(js_string!("headers"), context)?;
    let url = obj.get(js_string!("url"), context)?;
    let init = boa_engine::object::ObjectInitializer::new(context)
        .property(js_string!("status"), status, Attribute::all())
        .property(js_string!("statusText"), status_text, Attribute::all())
        .property(js_string!("headers"), headers, Attribute::all())
        .property(js_string!("url"), url, Attribute::all())
        .build();
    make_response(
        Some(&js_str(&body)),
        Some(&init.into()),
        &proto,
        &headers_proto,
        context,
    )
    .map(Into::into)
}

fn response_ok(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let status = this
        .as_object()
        .map(|obj| obj.get(js_string!("status"), context))
        .transpose()?
        .map(|value| value.to_number(context))
        .transpose()?
        .unwrap_or(0.0);
    Ok(JsValue::from((200.0..=299.0).contains(&status)))
}

fn response_body_used(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    let used = this
        .as_object()
        .and_then(|obj| {
            obj.downcast_ref::<ResponseRef>()
                .map(|response| response.used.get())
        })
        .unwrap_or(false);
    Ok(JsValue::from(used))
}

fn fetch_impl(
    args: &[JsValue],
    proto: &JsObject,
    headers_proto: &JsObject,
    context: &mut Context,
) -> JsResult<JsValue> {
    let undefined = JsValue::undefined();
    let input = args.first().unwrap_or(&undefined);
    let url_input = match input.as_object() {
        Some(obj) if obj.has_property(js_string!("url"), context).unwrap_or(false) => {
            to_rust_string(&obj.get(js_string!("url"), context)?, context)?
        }
        _ => to_rust_string(input, context)?,
    };
    let method = match args.get(1).and_then(JsValue::as_object) {
        Some(init) => {
            let method = init.get(js_string!("method"), context)?;
            if method.is_null_or_undefined() {
                "GET".to_string()
            } else {
                to_rust_string(&method, context)?.to_ascii_uppercase()
            }
        }
        None => "GET".to_string(),
    };
    if method != "GET" && method != "HEAD" {
        return Ok(rejected_type_error(
            "fetch: only GET and HEAD requests are supported",
            context,
        ));
    }
    let (status, resolved_url, text) = match fetch_sync(&url_input, context) {
        Ok(result) => result,
        Err(error) => {
            return Ok(JsPromise::reject(error, context)?.into());
        }
    };
    let status_text = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "",
    };
    let init = boa_engine::object::ObjectInitializer::new(context)
        .property(js_string!("status"), status, Attribute::all())
        .property(js_string!("statusText"), js_str(status_text), Attribute::all())
        .property(js_string!("url"), js_str(&resolved_url), Attribute::all())
        .build();
    let body = if method == "HEAD" {
        JsValue::from(js_string!(""))
    } else {
        js_str(&text)
    };
    let response = make_response(
        Some(&body),
        Some(&init.into()),
        proto,
        headers_proto,
        context,
    )?;
    Ok(JsPromise::resolve(response, context)?.into())
}

/// Resolve `url_input` against the document base URL and fetch it via
/// the document's [`ScriptFetcher`](crate::fetch::ScriptFetcher) if
/// the document may load it ([`document_may_load`]). Returns
/// `(status, url, text)`: a missing resource yields a 404 (like an
/// HTTP server would), any other failure is a `TypeError` (a network
/// error, in `fetch()` terms).
fn fetch_sync(
    url_input: &str,
    context: &mut Context,
) -> Result<(u16, String, String), boa_engine::JsError> {
    let ctx = dom_ctx(context)?;
    let (base_url, fetcher) = {
        let state = ctx.state.borrow();
        (state.base_url.clone(), state.fetcher.clone())
    };
    let url = match &base_url {
        Some(base) => base.join(url_input),
        None => Url::parse(url_input),
    }
    .map_err(|_| {
        JsNativeError::typ()
            .with_message(format!("Failed to parse URL from {url_input}"))
    })?;
    let fetcher =
        fetcher.ok_or_else(|| JsNativeError::typ().with_message("fetch is unavailable"))?;

    let result = if document_may_load(base_url.as_ref(), &url) {
        fetcher.borrow().fetch(&url)
    } else {
        Err(FetchError::Forbidden(url.clone()))
    };
    match result {
        Ok(text) => Ok((200, url.to_string(), text)),
        Err(FetchError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok((404, url.to_string(), String::new()))
        }
        Err(error) => Err(JsNativeError::typ()
            .with_message(format!("Failed to fetch {url}: {error}"))
            .into()),
    }
}
