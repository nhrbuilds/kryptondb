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

use std::cell::Cell;
use std::collections::HashMap;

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
/// How many interpreter loop iterations one `$where` document may take.
///
/// A `$where` script is arbitrary code, and a scan runs it once per
/// document: `while (true) {}` used to hang the query (and the thread under
/// it) forever. The limit turns that into a script failure, which the engine
/// reports as mongod's 139, so an accidental loop is loud instead of fatal.
const WHERE_LOOP_ITERATIONS: u64 = 10_000_000;

/// Stack-owned per-query `$where` evaluator.
///
/// The Boa `Context` and compiled wrapper functions live strictly on the query
/// caller's stack frame and are dropped before `with_where_scope` returns —
/// never stored in a long-lived `thread_local!` whose destructor runs during
/// thread exit after Boa's internal GC state has torn down.
#[derive(Default)]
struct WhereSession {
    context: Option<Context>,
    compiled: HashMap<String, Result<JsObject, String>>,
}

impl WhereSession {
    fn eval(&mut self, doc: &Document, expression: &str) -> Result<bool, String> {
        let context = self.context.get_or_insert_with(|| {
            let mut ctx = Context::default();
            ctx.runtime_limits_mut()
                .set_loop_iteration_limit(WHERE_LOOP_ITERATIONS);
            ctx
        });
        let func = if let Some(entry) = self.compiled.get(expression) {
            match entry {
                Ok(f) => f.clone(),
                Err(e) => return Err(e.clone()),
            }
        } else {
            let compiled = compile_where_fn(context, expression);
            let res = compiled.clone();
            self.compiled.insert(expression.to_string(), compiled);
            res?
        };
        eval_where_fn(context, &func, doc)
    }
}

thread_local! {
    static ACTIVE_WHERE_SESSION: Cell<*mut WhereSession> = const { Cell::new(std::ptr::null_mut()) };
}

/// Run a query scan with a stack-scoped `$where` compilation cache.
///
/// Queries that never evaluate `$where` pay zero heap allocations: the Boa
/// `Context` is created lazily on the first `$where` call and dropped on this
/// exact stack frame when the scope exits (including on panic).
pub fn with_where_scope<R>(f: impl FnOnce() -> R) -> R {
    struct Guard(*mut WhereSession);
    impl Drop for Guard {
        fn drop(&mut self) {
            ACTIVE_WHERE_SESSION.with(|slot| slot.set(self.0));
        }
    }

    let mut session = WhereSession::default();
    let prev = ACTIVE_WHERE_SESSION.with(|slot| {
        let prev = slot.get();
        slot.set(&mut session as *mut WhereSession);
        prev
    });
    let _guard = Guard(prev);
    f()
}

/// Evaluate one `$where` script against one document.
///
/// Inside [`with_where_scope`], reuses the query's stack-local Boa `Context`
/// and pre-compiled function across all documents in the scan. Outside a
/// scope, uses a fresh stack-local `Context` for the call.
pub fn eval_where(doc: &Document, expression: &str) -> Result<bool, String> {
    let ptr = ACTIVE_WHERE_SESSION.with(Cell::get);
    if !ptr.is_null() {
        // SAFETY: `ptr` points to a `WhereSession` owned on an active
        // `with_where_scope` stack frame on this thread, and `Guard::drop`
        // clears the pointer before that frame drops. `eval_where` is not
        // re-entrant because JS has no host callbacks back into the engine.
        let session = unsafe { &mut *ptr };
        return session.eval(doc, expression);
    }
    let mut context = Context::default();
    context
        .runtime_limits_mut()
        .set_loop_iteration_limit(WHERE_LOOP_ITERATIONS);
    let func = compile_where_fn(&mut context, expression)?;
    eval_where_fn(&mut context, &func, doc)
}

/// Bind one document and invoke a pre-compiled `$where` wrapper function.
fn eval_where_fn(context: &mut Context, func: &JsObject, doc: &Document) -> Result<bool, String> {
    context
        .runtime_limits_mut()
        .set_loop_iteration_limit(WHERE_LOOP_ITERATIONS);
    let value = match bson_to_js(&Bson::Document(doc.clone()), context, 0) {
        Ok(v) => v,
        Err(e) => {
            record_where_error(e);
            return Ok(false);
        }
    };
    let global = context.global_object();
    global
        .set(
            PropertyKey::from(JsString::from("obj")),
            value.clone(),
            false,
            context,
        )
        .map_err(|e| format!("{e}"))?;
    let result = match func.call(&value, &[], context) {
        Ok(v) => {
            if let Some(inner) = v.as_callable() {
                match inner.call(&value, &[], context) {
                    Ok(res) => res,
                    Err(e) => {
                        record_where_error(format!("{e}"));
                        return Ok(false);
                    }
                }
            } else {
                v
            }
        }
        Err(e) => {
            record_where_error(format!("{e}"));
            return Ok(false);
        }
    };
    Ok(js_truthy(&result))
}

/// Compile a `$where` script once into a callable wrapper function.
///
/// The code is parsed as an EXPRESSION first; if that fails with a syntax
/// error it is parsed as a function BODY instead ("return this.x > 5").
fn compile_where_fn(context: &mut Context, code: &str) -> Result<JsObject, String> {
    let expression_src = format!("(function() {{ var obj = this; return ({code}); }})");
    let body_src = format!("(function() {{ var obj = this; {code} }})");
    let script = match boa_engine::Script::parse(
        Source::from_bytes(expression_src.as_bytes()),
        None,
        context,
    ) {
        Ok(script) => script,
        Err(e) => {
            let expression_error = format!("{e}");
            if !is_syntax_error(&expression_error) {
                return Err(expression_error);
            }
            boa_engine::Script::parse(Source::from_bytes(body_src.as_bytes()), None, context)
                .map_err(|_| expression_error)?
        }
    };
    let value = script.evaluate(context).map_err(|e| format!("{e}"))?;
    value
        .as_callable()
        .ok_or_else(|| "compiled $where wrapper is not callable".to_string())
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
    // body (probed 9.0.9): both shapes parse, and a code that fails both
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

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    #[test]
    fn where_scope_compiles_once_and_tears_down_cleanly_across_threads() {
        let handles: Vec<_> = (0..4)
            .map(|tid| {
                std::thread::spawn(move || {
                    let matched = with_where_scope(|| {
                        let mut hits = 0usize;
                        for i in 0..200_i32 {
                            let d = doc! { "_id": i, "v": i + tid };
                            if eval_where(&d, "this.v >= 100 && obj.v < 150").unwrap() {
                                hits += 1;
                            }
                        }
                        hits
                    });
                    assert_eq!(matched, 50);
                    assert!(take_where_error().is_none());
                })
            })
            .collect();
        for h in handles {
            h.join()
                .expect("worker thread must exit without Boa teardown crash");
        }
    }

    #[test]
    fn where_scope_enforces_loop_iteration_limit() {
        let _ = take_where_error();
        let matched = with_where_scope(|| {
            let d = doc! { "_id": 1_i32 };
            eval_where(&d, "while (true) {} return true;").unwrap()
        });
        assert!(!matched);
        let err = take_where_error().expect("infinite loop must record a JS error");
        assert!(!err.is_empty());
    }
}
