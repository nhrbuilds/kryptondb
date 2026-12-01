//! Server-side JavaScript, evaluated by the embedded `boa_engine`.
//!
//! Three features use it, all with mongod's shapes:
//!
//! * `$where`, a JavaScript expression evaluated per document, with the
//!   document bound to `this` (mongod also binds `obj`).
//! * `$function`, a function body called with arguments, usable inside any
//!   expression.
//! * `$accumulator`, a user-defined `$group` accumulator with `init`,
//!   `accumulate`, `merge` and `finalize` stages.
//!
//! The engine is a pure sandbox: the interpreter has no host bindings, so a
//! script cannot reach the process, the filesystem or the network. Every
//! script runs in a fresh [`Context`], which is also what keeps one query's
//! script from leaking state into the next.

use boa_engine::object::builtins::{JsArray, JsDate};
use boa_engine::property::PropertyKey;
use boa_engine::{Context, JsObject, JsString, JsValue, Source};
use bson::{Bson, Document};

/// The maximum nesting depth of a BSON value converted to JavaScript. A
/// deeper value would recurse without bound.
const MAX_DEPTH: usize = 100;

/// The globals the helpers are bound to while a script runs.
const THIS_BINDING: &str = "__kryptondb_this";
const ARGS_BINDING: &str = "__kryptondb_args";

/// The mongod JS helpers mapReduce scripts expect from the shell era.
const JS_PRELUDE: &str = "if (typeof Array.sum !== 'function') { Array.sum = function(a) { var s = 0; for (var i = 0; i < a.length; i++) { s += a[i]; } return s; }; Array.avg = function(a) { return a.length ? Array.sum(a) / a.length : 0; }; Array.min = function(a) { return Math.min.apply(null, a); }; Array.max = function(a) { return Math.max.apply(null, a); }; }";

// The first `$where` runtime error of the running query, recorded so the
// engine can fail the query with mongod's code 139 instead of silently
// dropping the document that tripped the script. Single-threaded scans read
// it after the loop; `take_where_error` clears it.
thread_local! {
    static WHERE_ERROR: std::cell::RefCell<Option<String>> = const {
        std::cell::RefCell::new(None)
    };
}

/// Is this error a JavaScript runtime/syntax error thrown by a script?
/// mongod reports those as code 139 (JSInterpreterFailure) wherever the script ran.
pub fn is_js_error(msg: &str) -> bool {
    [
        "Error:",
        "TypeError:",
        "RangeError:",
        "ReferenceError:",
        "SyntaxError:",
        "EvalError:",
        "URIError:",
    ]
    .iter()
    .any(|name| msg.starts_with(name))
}

/// Take (and clear) the recorded `$where` runtime error, if any.
pub fn take_where_error() -> Option<String> {
    WHERE_ERROR.with(|slot| slot.borrow_mut().take())
}

fn record_where_error(message: String) {
    WHERE_ERROR.with(|slot| {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            *guard = Some(message);
        }
    });
}

/// Evaluate a `$where` expression against a document. The document is bound
/// to `this` (and to `obj`, mongod's older spelling). The result must be
/// truthy for the document to match.
pub fn eval_where(doc: &Document, expression: &str) -> Result<bool, String> {
    let mut context = Context::default();
    let value = match bson_to_js(&Bson::Document(doc.clone()), &mut context, 0) {
        Ok(v) => v,
        Err(e) => {
            record_where_error(e);
            return Ok(false);
        }
    };
    let global = context.global_object();
    global
        .set(
            PropertyKey::from(JsString::from(THIS_BINDING)),
            value.clone(),
            false,
            &mut context,
        )
        .map_err(|e| format!("{e}"))?;
    global
        .set(
            PropertyKey::from(JsString::from("obj")),
            value,
            false,
            &mut context,
        )
        .map_err(|e| format!("{e}"))?;
    // The expression runs with the document as `this`; `obj` is the older
    // spelling mongod still accepts.
    let result = match eval_where_script(&mut context, expression) {
        Ok(v) => v,
        Err(e) => {
            // mongod fails the whole query with code 139 (JSInterpreterFailure) when a
            // script throws for any document; record it for the engine.
            record_where_error(e);
            return Ok(false);
        }
    };
    Ok(js_truthy(&result))
}

/// Compile and run a `$where` script the way mongod does (probed 8.3.9):
/// the code is compiled as an EXPRESSION first, and an expression that
/// evaluates to a function is CALLED with the document as `this`, and a
/// code that does not parse as an expression is compiled as a function
/// BODY instead ("return this.x > 5" is the common shape). A code that
/// fails both ways reports the expression's parse error.
fn eval_where_script(context: &mut Context, code: &str) -> Result<JsValue, String> {
    let expression_script = format!(
        "(function() {{ var obj = {THIS_BINDING}; return ({code}); }}).call({THIS_BINDING})"
    );
    let body_script =
        format!("(function() {{ var obj = {THIS_BINDING}; {code} }}).call({THIS_BINDING})");
    let result = match context.eval(Source::from_bytes(expression_script.as_bytes())) {
        Ok(v) => Ok(v),
        Err(e) => {
            let expression_error = format!("{e}");
            // Only a parse error falls back to the body form; a runtime
            // error (a throw) is the script's answer.
            if !is_syntax_error(&expression_error) {
                return Err(expression_error);
            }
            match context.eval(Source::from_bytes(body_script.as_bytes())) {
                Ok(v) => Ok(v),
                // mongod reports the expression's parse error.
                Err(_) => Err(expression_error),
            }
        }
    }?;
    // A `$where` that evaluates to a function is called with the document
    // as `this` (mongod's "function() { return ...; }" shape).
    if let Some(func) = result.as_callable() {
        let this = context
            .global_object()
            .get(PropertyKey::from(JsString::from(THIS_BINDING)), context)
            .map_err(|e| format!("{e}"))?;
        return func.call(&this, &[], context).map_err(|e| format!("{e}"));
    }
    Ok(result)
}

/// Is this error a JavaScript SYNTAX error (as opposed to a runtime one)?
fn is_syntax_error(msg: &str) -> bool {
    msg.contains("SyntaxError")
}

/// Run a `mapReduce` map function over one document, returning its `emit`
/// pairs. `emit` is bound as a driver function while the map runs.
pub fn map_emitted(map_src: &str, doc: &Document) -> Result<Vec<(Bson, Bson)>, String> {
    let mut context = Context::default();
    let value = bson_to_js(&Bson::Document(doc.clone()), &mut context, 0)?;
    let global = context.global_object();
    global
        .set(
            PropertyKey::from(JsString::from(THIS_BINDING)),
            value,
            false,
            &mut context,
        )
        .map_err(|e| format!("{e}"))?;
    let script = format!(
        "{JS_PRELUDE}; var __kryptondb_emitted = []; function emit(k, v) {{ __kryptondb_emitted.push([k, v]); }}; ({map_src}).call({THIS_BINDING}); __kryptondb_emitted"
    );
    let result = context
        .eval(Source::from_bytes(script.as_bytes()))
        .map_err(|e| format!("{e}"))?;
    let Bson::Array(pairs) = js_to_bson(&result, &mut context, 0)? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(pairs.len());
    for p in pairs {
        let Bson::Array(mut kv) = p else {
            return Err("emit expected two arguments".into());
        };
        if kv.len() < 2 {
            continue;
        }
        let v = kv.pop().unwrap();
        let k = kv.pop().unwrap();
        out.push((k, v));
    }
    Ok(out)
}

/// Run a `mapReduce` reduce function over one key's values.
pub fn reduce_values(reduce_src: &str, key: &Bson, values: &[Bson]) -> Result<Bson, String> {
    let mut context = Context::default();
    let k = bson_to_js(key, &mut context, 0)?;
    let vals = bson_to_js(&Bson::Array(values.to_vec()), &mut context, 0)?;
    let global = context.global_object();
    global
        .set(
            PropertyKey::from(JsString::from("__kryptondb_key")),
            k,
            false,
            &mut context,
        )
        .map_err(|e| format!("{e}"))?;
    global
        .set(
            PropertyKey::from(JsString::from("__kryptondb_values")),
            vals,
            false,
            &mut context,
        )
        .map_err(|e| format!("{e}"))?;
    let script =
        format!("{JS_PRELUDE}; ({reduce_src}).call(null, __kryptondb_key, __kryptondb_values)");
    let result = context
        .eval(Source::from_bytes(script.as_bytes()))
        .map_err(|e| format!("{e}"))?;
    js_to_bson(&result, &mut context, 0)
}

/// Run a `mapReduce` finalize function over one reduced value.
pub fn finalize_value(finalize_src: &str, key: &Bson, value: &Bson) -> Result<Bson, String> {
    let mut context = Context::default();
    let k = bson_to_js(key, &mut context, 0)?;
    let v = bson_to_js(value, &mut context, 0)?;
    let global = context.global_object();
    global
        .set(
            PropertyKey::from(JsString::from("__kryptondb_key")),
            k,
            false,
            &mut context,
        )
        .map_err(|e| format!("{e}"))?;
    global
        .set(
            PropertyKey::from(JsString::from("__kryptondb_value")),
            v,
            false,
            &mut context,
        )
        .map_err(|e| format!("{e}"))?;
    let script =
        format!("{JS_PRELUDE}; ({finalize_src}).call(null, __kryptondb_key, __kryptondb_value)");
    let result = context
        .eval(Source::from_bytes(script.as_bytes()))
        .map_err(|e| format!("{e}"))?;
    js_to_bson(&result, &mut context, 0)
}

/// Call a `$function` body with arguments and return the result as BSON. A
/// throwing script is recorded like a `$where` error: mongod fails the whole
/// query with code 139.
pub fn call_function(body: &str, args: &[Bson]) -> Result<Bson, String> {
    let mut context = Context::default();
    let mut js_args = Vec::with_capacity(args.len());
    for arg in args {
        js_args.push(bson_to_js(arg, &mut context, 0)?);
    }
    // `$function`'s error propagates as the return value; it must NOT go
    // into the where-error slot, a recorded but untaken error would be
    // wrongly attributed to a later `$where` on this thread.
    let result = call_with(&mut context, body, js_args)?;
    js_to_bson(&result, &mut context, 0)
}

/// A user-defined accumulator, as `$accumulator` describes it.
#[derive(Clone, Debug)]
pub struct Accumulator {
    /// `function() { return <state>; }`, the initial state.
    pub init: String,
    /// `function(state, value) { ... }`, folds one value into the state.
    pub accumulate: String,
    /// `function(state, state) { ... }`, merges two partial states.
    pub merge: Option<String>,
    /// `function(state) { ... }`, the final result.
    pub finalize: Option<String>,
}

/// Run an accumulator over the per-document `accumulateArgs` values, mongod's
/// contract: `init(...initArgs)` produces the state, `accumulate(state,
/// ...args)` folds one document's arguments in, `finalize(state)` finishes.
pub fn run_accumulator(
    acc: &Accumulator,
    init_args: &[Bson],
    per_doc_args: &[Vec<Bson>],
) -> Result<Bson, String> {
    let mut context = Context::default();

    // init(...initArgs) -> the state
    let mut init_js = Vec::with_capacity(init_args.len());
    for arg in init_args {
        init_js.push(bson_to_js(arg, &mut context, 0)?);
    }
    let state =
        call_with(&mut context, &acc.init, init_js).map_err(|e| format!("init failed: {e}"))?;

    // accumulate(state, ...args) for every document.
    let mut state = state;
    for args in per_doc_args {
        let mut js_args = Vec::with_capacity(args.len() + 1);
        js_args.push(state);
        for arg in args {
            js_args.push(bson_to_js(arg, &mut context, 0)?);
        }
        state = call_with(&mut context, &acc.accumulate, js_args)
            .map_err(|e| format!("accumulate failed: {e}"))?;
    }

    // finalize(state) -> the result
    let result = match &acc.finalize {
        Some(finalize) => call_with(&mut context, finalize, vec![state])
            .map_err(|e| format!("finalize failed: {e}"))?,
        None => state,
    };
    js_to_bson(&result, &mut context, 0)
}

/// Call a function body with the given arguments.
fn call_with(context: &mut Context, body: &str, args: Vec<JsValue>) -> Result<JsValue, String> {
    let global = context.global_object();
    let array = JsArray::from_iter(args, context);
    global
        .set(
            PropertyKey::from(JsString::from(ARGS_BINDING)),
            JsValue::from(array),
            false,
            context,
        )
        .map_err(|e| format!("{e}"))?;
    let script = format!("({body}).apply(null, {ARGS_BINDING})");
    match context.eval(Source::from_bytes(script.as_bytes())) {
        Ok(v) => Ok(v),
        Err(e) => {
            // mongod also accepts a bare function body ("return 5;"), only
            // a parse error falls back to it, and a code that fails both
            // ways reports the function expression's error.
            if !is_syntax_error(&format!("{e}")) {
                return Err(format!("{e}"));
            }
            let body_script = format!("(function() {{ {body} }}).apply(null, {ARGS_BINDING})");
            match context.eval(Source::from_bytes(body_script.as_bytes())) {
                Ok(v) => Ok(v),
                Err(_) => Err(format!("{e}")),
            }
        }
    }
}

/// Check that a script parses, mongod-style: a syntax error fails the query
/// rather than the document. The script is not executed.
pub fn check_script(expression: &str) -> Result<(), String> {
    let mut context = Context::default();
    // mongod compiles a `$where` script as an expression OR as a function
    // body (probed 8.3.9): both shapes parse, and a code that fails both
    // reports the expression's error.
    let expression_script = format!(
        "(function() {{ var obj = {THIS_BINDING}; return ({expression}); }}).call({THIS_BINDING})"
    );
    let body_script =
        format!("(function() {{ var obj = {THIS_BINDING}; {expression} }}).call({THIS_BINDING})");
    match boa_engine::Script::parse(Source::from_bytes(&expression_script), None, &mut context) {
        Ok(_) => Ok(()),
        Err(e) => {
            let expression_error = format!("{e}");
            match boa_engine::Script::parse(Source::from_bytes(&body_script), None, &mut context) {
                Ok(_) => Ok(()),
                Err(_) => Err(expression_error),
            }
        }
    }
}

/// JavaScript truthiness: false, 0, "", null and undefined are false.
fn js_truthy(value: &JsValue) -> bool {
    if value.is_null_or_undefined() {
        return false;
    }
    if let Some(b) = value.as_boolean() {
        return b;
    }
    if let Some(n) = value.as_number() {
        return n != 0.0 && !n.is_nan();
    }
    if let Some(s) = value.as_string() {
        return !s.is_empty();
    }
    true
}

/// Convert a BSON value to JavaScript.
pub fn bson_to_js(value: &Bson, context: &mut Context, depth: usize) -> Result<JsValue, String> {
    if depth > MAX_DEPTH {
        return Err("document nested too deeply for the script engine".to_string());
    }
    Ok(match value {
        Bson::Double(v) => JsValue::from(*v),
        Bson::Int32(v) => JsValue::from(*v),
        Bson::Int64(v) => JsValue::from(*v),
        Bson::String(v) => JsValue::from(JsString::from(v.as_str())),
        Bson::Boolean(v) => JsValue::from(*v),
        Bson::Null => JsValue::null(),
        Bson::DateTime(v) => {
            // A JavaScript Date, like mongod's script engine sees.
            let date = JsDate::new(context);
            date.set_time(v.timestamp_millis() as f64, context)
                .map_err(|e| format!("{e}"))?;
            JsValue::from(date)
        }
        Bson::ObjectId(id) => {
            // mongod's ObjectId stringifies to its hex form.
            let object = JsObject::with_object_proto(&context.intrinsics());
            let hex = id.to_hex();
            object
                .set(
                    PropertyKey::from(JsString::from("__id")),
                    JsString::from(hex.as_str()),
                    false,
                    context,
                )
                .map_err(|e| format!("{e}"))?;
            // `toString()` yields the hex form, like mongod's ObjectId.
            let to_string = context
                .eval(Source::from_bytes(
                    format!("(function() {{ return '{hex}'; }})").as_bytes(),
                ))
                .map_err(|e| format!("{e}"))?;
            object
                .set(
                    PropertyKey::from(JsString::from("toString")),
                    to_string,
                    false,
                    context,
                )
                .map_err(|e| format!("{e}"))?;
            JsValue::from(object)
        }
        Bson::Decimal128(v) => {
            // A decimal has no JavaScript counterpart; it is a number.
            JsValue::from(crate::dec128::dec_to_f64(&crate::dec128::decode(v)))
        }
        Bson::Binary(b) => JsValue::from(JsString::from(b.to_string())),
        Bson::RegularExpression(r) => JsValue::from(JsString::from(r.pattern.as_str())),
        Bson::JavaScriptCode(code) => JsValue::from(JsString::from(code.as_str())),
        Bson::Symbol(s) => JsValue::from(JsString::from(s.as_str())),
        Bson::Timestamp(t) => JsValue::from(t.time as i64),
        Bson::Document(doc) => {
            let object = JsObject::with_object_proto(&context.intrinsics());
            for (key, field) in doc {
                let js_value = bson_to_js(field, context, depth + 1)?;
                object
                    .set(
                        PropertyKey::from(JsString::from(key.as_str())),
                        js_value,
                        false,
                        context,
                    )
                    .map_err(|e| format!("{e}"))?;
            }
            JsValue::from(object)
        }
        Bson::Array(items) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                values.push(bson_to_js(item, context, depth + 1)?);
            }
            JsValue::from(JsArray::from_iter(values, context))
        }
        Bson::Undefined | Bson::MinKey | Bson::MaxKey => JsValue::null(),
        Bson::JavaScriptCodeWithScope(code) => JsValue::from(JsString::from(code.code.as_str())),
        Bson::DbPointer(pointer) => JsValue::from(JsString::from(format!("{pointer:?}"))),
    })
}

/// Convert a JavaScript value to BSON.
pub fn js_to_bson(value: &JsValue, context: &mut Context, depth: usize) -> Result<Bson, String> {
    if depth > MAX_DEPTH {
        return Err("script result nested too deeply".to_string());
    }
    if value.is_null_or_undefined() {
        return Ok(Bson::Null);
    }
    if let Some(b) = value.as_boolean() {
        return Ok(Bson::Boolean(b));
    }
    if let Some(s) = value.as_string() {
        return Ok(Bson::String(s.to_std_string_escaped()));
    }
    if value.is_number() {
        let v = value.as_number().unwrap_or(f64::NAN);
        return Ok(
            if v.is_finite() && v.fract() == 0.0 && v >= i32::MIN as f64 && v <= i32::MAX as f64 {
                // mongod's JS number → BSON conversion picks the narrowest
                // type: int when the value fits, long, else double.
                Bson::Int32(v as i32)
            } else if v.is_finite()
                && v.fract() == 0.0
                && v >= i64::MIN as f64
                && v <= i64::MAX as f64
            {
                Bson::Int64(v as i64)
            } else {
                Bson::Double(v)
            },
        );
    }
    let Some(obj) = value.as_object() else {
        return Ok(Bson::Null);
    };
    // A Date becomes a BSON date.
    if let Ok(date) = JsDate::from_object(obj.clone()) {
        let ms = date.get_time(context).map_err(|e| format!("{e}"))?;
        let ms = ms.as_number().unwrap_or(0.0);
        return Ok(Bson::DateTime(bson::DateTime::from_millis(ms as i64)));
    }
    if obj.is_array() {
        let array = JsArray::from_object(obj.clone()).map_err(|e| format!("{e}"))?;
        let length = array.length(context).map_err(|e| format!("{e}"))?;
        let mut items = Vec::with_capacity(length as usize);
        for index in 0..length {
            let item = array.get(index, context).map_err(|e| format!("{e}"))?;
            items.push(js_to_bson(&item, context, depth + 1)?);
        }
        return Ok(Bson::Array(items));
    }
    let mut doc = Document::new();
    let keys = obj.own_property_keys(context).map_err(|e| format!("{e}"))?;
    for key in keys {
        let name = key.to_string();
        let item = obj.get(key, context).map_err(|e| format!("{e}"))?;
        doc.insert(name, js_to_bson(&item, context, depth + 1)?);
    }
    Ok(Bson::Document(doc))
}
