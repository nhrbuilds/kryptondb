//! A compiled form of a `$expr` expression.
//!
//! The reference evaluator ([`crate::expression`]) walks the expression tree
//! once per document and resolves every field path against a PARSED
//! document, so a `$expr` predicate over a large collection costs a full
//! BSON decode of every record. This module compiles the expression ONCE -
//! into an opcode tree, with the field paths split and the constants folded -
//! and evaluates that tree against the record's stored BYTES, so the
//! predicate costs a field lookup instead of a decode.
//!
//! The compiled form is a strict SUBSET. It compiles only what it can prove
//! equivalent to the reference evaluator and declines everything else; a
//! declined expression is answered by the reference evaluator, exactly as
//! before. `tests/expr_compiled.rs` compares the two answers over random
//! expressions and random documents, so the subset is checked, not assumed.

use bson::{Bson, DateTime, Document};

use crate::expression::{
    apply_and, apply_arith, apply_not, apply_or, cmp_op, compare_operands, CmpOp, CmpOperand,
};

/// One node of a compiled expression.
#[derive(Clone, Debug)]
pub(crate) enum Node {
    /// A constant.
    Lit(Bson),
    /// A field path, split into its segments (`"$a.b"` -> `["a", "b"]`).
    Field(Vec<String>),
    /// `$$NOW`, captured once, when the expression was compiled.
    Now(DateTime),
    /// A comparison of two operands.
    Cmp(CmpOp, Box<Node>, Box<Node>),
    /// `$and`: every operand must be `true`.
    And(Vec<Node>),
    /// `$or`: at least one operand must be `true`.
    Or(Vec<Node>),
    /// `$not`: the operand must be falsy.
    Not(Box<Node>),
    /// Arithmetic: `$add`, `$subtract`, `$multiply`, `$divide`, `$mod`.
    Arith(&'static str, Box<Node>, Box<Node>),
    /// An array literal.
    Arr(Vec<Node>),
}

/// A compiled expression, and the value of `$$NOW` it was compiled with.
#[derive(Clone, Debug)]
pub struct CompiledExpr {
    node: Node,
    now: DateTime,
    /// The address of the expression value this was compiled from. The
    /// matcher uses it to make sure it answers the expression it was
    /// compiled for and not another one.
    source: usize,
}

impl CompiledExpr {
    /// Compile an expression with the current clock.
    pub fn compile(expr: &Bson) -> Option<CompiledExpr> {
        Self::compile_at(expr, DateTime::now())
    }

    /// Compile an expression with a fixed clock: `$$NOW` is the command's
    /// clock, captured once, exactly as mongod captures it.
    pub fn compile_at(expr: &Bson, now: DateTime) -> Option<CompiledExpr> {
        let node = compile_node(expr, now)?;
        Some(CompiledExpr {
            node,
            now,
            source: expr as *const Bson as usize,
        })
    }

    /// Whether this was compiled from exactly this expression value.
    pub fn is_source(&self, expr: &Bson) -> bool {
        self.source == (expr as *const Bson as usize)
    }

    /// The clock this expression was compiled with.
    pub fn now(&self) -> DateTime {
        self.now
    }

    /// Evaluate the compiled expression against a record's stored bytes.
    pub fn eval_raw(&self, raw: &[u8]) -> Result<Bson, String> {
        eval_expr(&self.node, &Source::Raw(raw))
    }

    /// Evaluate the compiled expression against a parsed document.
    pub fn eval_doc(&self, doc: &Document) -> Result<Bson, String> {
        eval_expr(&self.node, &Source::Doc(doc))
    }
}

/// The compiled `$expr` predicates of a filter.
///
/// Every `$expr` the byte matcher may reach is compiled once, before the
/// scan, and the matcher looks the expression up by the address of the value
/// it holds: the compiled form answers exactly the expressions it was
/// compiled for, and nothing else.
#[derive(Clone, Debug, Default)]
pub struct CompiledExprs {
    entries: Vec<CompiledExpr>,
}

impl CompiledExprs {
    /// Compile every `$expr` a filter holds, or `None` when it holds none.
    pub fn for_filter(filter: &Document) -> Option<CompiledExprs> {
        let mut entries = Vec::new();
        collect_exprs(filter, &mut entries);
        if entries.is_empty() {
            None
        } else {
            Some(CompiledExprs { entries })
        }
    }

    /// The compiled form of exactly this expression value, if it has one.
    pub fn get(&self, expr: &Bson) -> Option<&CompiledExpr> {
        self.entries.iter().find(|c| c.is_source(expr))
    }
}

/// Collect the `$expr` values a filter holds, in the order the byte matcher
/// may reach them.
fn collect_exprs(filter: &Document, out: &mut Vec<CompiledExpr>) {
    for (key, value) in filter {
        match key.as_str() {
            "$expr" => {
                if let Some(c) = CompiledExpr::compile(value) {
                    out.push(c);
                }
            }
            "$and" | "$or" | "$nor" => {
                if let Bson::Array(arr) = value {
                    for clause in arr {
                        if let Bson::Document(d) = clause {
                            collect_exprs(d, out);
                        }
                    }
                }
            }
            "$not" => {
                if let Bson::Document(d) = value {
                    collect_exprs(d, out);
                }
            }
            _ => {}
        }
    }
}

/// Where a compiled expression reads its field values from.
enum Source<'a> {
    /// A stored record's bytes.
    Raw(&'a [u8]),
    /// A parsed document.
    Doc(&'a Document),
}

/// Compile one expression node, or decline it.
fn compile_node(expr: &Bson, now: DateTime) -> Option<Node> {
    match expr {
        Bson::String(s) => compile_string(s, now),
        Bson::Document(d) => compile_document(d, now),
        Bson::Array(items) => {
            let mut nodes = Vec::with_capacity(items.len());
            for item in items {
                nodes.push(compile_node(item, now)?);
            }
            Some(Node::Arr(nodes))
        }
        other => Some(Node::Lit(other.clone())),
    }
}

/// Compile a string expression: a system variable, a field path, or a
/// constant.
fn compile_string(s: &str, now: DateTime) -> Option<Node> {
    if let Some(var) = s.strip_prefix("$$") {
        // `$$NOW` is the only system variable the compiled form answers:
        // it is the command's clock and needs nothing from the document.
        // `$$ROOT`, `$$CURRENT` and the `let` variables need the whole
        // document or the command's bindings, so they are declined.
        if var == "NOW" {
            return Some(Node::Now(now));
        }
        return None;
    }
    if let Some(path) = s.strip_prefix('$') {
        // The reference evaluator reads the FIRST entry of a document and
        // treats an empty path as an error; both are declined here.
        if path.is_empty() {
            return None;
        }
        let parts: Vec<String> = path.split('.').map(|p| p.to_string()).collect();
        return Some(Node::Field(parts));
    }
    Some(Node::Lit(Bson::String(s.to_string())))
}

/// Compile an operator document.
fn compile_document(d: &Document, now: DateTime) -> Option<Node> {
    // The reference evaluator reads the FIRST entry of a document and acts on
    // it, so the compiled form does the same.
    let (op, arg) = d.iter().next()?;
    if !op.starts_with('$') {
        // A document literal: its values are expressions, and the compiled
        // form does not compile them.
        return None;
    }
    match op.as_str() {
        "$eq" | "$ne" | "$gt" | "$gte" | "$lt" | "$lte" | "$cmp" => {
            let Bson::Array(items) = arg else {
                return None;
            };
            if items.len() != 2 {
                return None;
            }
            let cmp = cmp_op(op)?;
            Some(Node::Cmp(
                cmp,
                Box::new(compile_node(&items[0], now)?),
                Box::new(compile_node(&items[1], now)?),
            ))
        }
        "$and" | "$or" => {
            let Bson::Array(arr) = arg else {
                return None;
            };
            // An empty argument list is an error for the reference
            // evaluator ("takes at least 1 argument"), so the compiled
            // form declines it.
            if arr.is_empty() {
                return None;
            }
            let mut nodes = Vec::with_capacity(arr.len());
            for item in arr {
                nodes.push(compile_node(item, now)?);
            }
            Some(if op == "$and" {
                Node::And(nodes)
            } else {
                Node::Or(nodes)
            })
        }
        "$not" => {
            // `$not` takes exactly one argument: the expression it
            // negates. An array argument must hold exactly one expression,
            // the way the reference evaluator reads it.
            let inner = match arg {
                Bson::Array(items) => {
                    if items.len() != 1 {
                        return None;
                    }
                    &items[0]
                }
                other => other,
            };
            Some(Node::Not(Box::new(compile_node(inner, now)?)))
        }
        "$add" | "$subtract" | "$multiply" | "$divide" | "$mod" => {
            let Bson::Array(items) = arg else {
                return None;
            };
            if items.len() != 2 {
                return None;
            }
            let name: &'static str = match op.as_str() {
                "$add" => "$add",
                "$subtract" => "$subtract",
                "$multiply" => "$multiply",
                "$divide" => "$divide",
                _ => "$mod",
            };
            Some(Node::Arith(
                name,
                Box::new(compile_node(&items[0], now)?),
                Box::new(compile_node(&items[1], now)?),
            ))
        }
        "$literal" => Some(Node::Lit(arg.clone())),
        _ => None,
    }
}

/// The numeric value of a node, when the node is a field path whose stored
/// value is a number, read straight off the record's bytes.
///
/// None for every other shape: the caller then takes the general path,
/// so the fast path can only ever answer what the general path would.
fn numeric_operand(node: &Node, source: &Source<'_>) -> Option<Bson> {
    let Node::Field(parts) = node else {
        return None;
    };
    let el = match source {
        Source::Raw(raw) => resolve_raw(raw, parts)?,
        Source::Doc(doc) => {
            // The parsed source resolves the path the same way, but the
            // fast path is for the byte lane: the parsed one keeps the
            // general path.
            let _ = doc;
            return None;
        }
    };
    match el.ty() {
        0x10 | 0x12 | 0x01 => el.to_bson(),
        _ => None,
    }
}

/// The numeric value of a node, read off the record's bytes and not
/// boxed.
///
/// The same value [`numeric_operand`] reads, without the `Bson`: the
/// comparison path never needs one.
fn numeric_raw_operand(node: &Node, source: &Source<'_>) -> Option<crate::raw_num::RawNumber> {
    let Node::Field(parts) = node else {
        return None;
    };
    let el = match source {
        Source::Raw(raw) => resolve_raw(raw, parts)?,
        Source::Doc(_) => {
            // The parsed source resolves the path the same way, but the
            // fast path is for the byte lane: the parsed one keeps the
            // general path.
            return None;
        }
    };
    crate::raw_num::raw_number_of(el)
}

/// Whether a value is one of the numeric BSON types the fast paths answer.
fn is_numeric_bson(v: &Bson) -> bool {
    matches!(v, Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_))
}

/// A comparison of a numeric field against a numeric literal, decided with
/// the reference evaluator's own comparison.
///
/// The answer is the reference evaluator's answer over the two values, so
/// the fast path cannot drift from it: it only skips the operand boxing
/// and the recursive walk.
fn cmp_numeric_fast(
    op: CmpOp,
    field: &Node,
    lit: &Node,
    source: &Source<'_>,
    reversed: bool,
) -> Option<Bson> {
    let Node::Lit(literal) = lit else {
        return None;
    };
    let literal_number = crate::raw_num::raw_number_of_bson(literal)?;
    let actual = numeric_raw_operand(field, source)?;
    // The operands keep the order the expression gave them: the literal
    // on the left compares the other way round, and $cmp answers the sign
    // of that order.
    let ord = if reversed {
        crate::raw_num::cmp_raw_numbers(&literal_number, &actual)
    } else {
        crate::raw_num::cmp_raw_numbers(&actual, &literal_number)
    };
    Some(match op {
        CmpOp::Eq => Bson::Boolean(ord.is_eq()),
        CmpOp::Ne => Bson::Boolean(!ord.is_eq()),
        CmpOp::Gt => Bson::Boolean(ord.is_gt()),
        CmpOp::Gte => Bson::Boolean(ord.is_ge()),
        CmpOp::Lt => Bson::Boolean(ord.is_lt()),
        CmpOp::Lte => Bson::Boolean(ord.is_le()),
        CmpOp::Cmp => Bson::Int32(match ord {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }),
    })
}

/// An arithmetic operation over a numeric field and a numeric literal, with
/// the reference evaluator's own arithmetic.
fn arith_numeric_fast(name: &str, field: &Node, lit: &Node, source: &Source<'_>) -> Option<Bson> {
    let Node::Lit(literal) = lit else {
        return None;
    };
    if !is_numeric_bson(literal) {
        return None;
    }
    // The `$mod` lane: an integer field and an integer divisor, decided on
    // the record's bytes.
    if name == "$mod" {
        if let Some(v) = arith_mod_fast(field, literal, source) {
            return Some(v);
        }
    }
    let value = numeric_operand(field, source)?;
    if !is_numeric_bson(&value) {
        return None;
    }
    apply_arith(name, &[value, literal.clone()]).ok()
}

/// The `$mod` of an integer field and an integer divisor, decided on
/// the record's bytes.
///
/// The remainder is mongod's: the division truncates toward zero, and the
/// result is an `int32` unless one side is an `int64`. A divisor of zero
/// is left to the general path, which raises mongod's error.
fn arith_mod_fast(field: &Node, literal: &Bson, source: &Source<'_>) -> Option<Bson> {
    let Node::Field(parts) = field else {
        return None;
    };
    let el = match source {
        Source::Raw(raw) => resolve_raw(raw, parts)?,
        Source::Doc(_) => return None,
    };
    let (x, x_long) = match el.ty() {
        0x10 => (
            i64::from(i32::from_le_bytes(el.raw_value().try_into().ok()?)),
            false,
        ),
        0x12 => (i64::from_le_bytes(el.raw_value().try_into().ok()?), true),
        _ => return None,
    };
    let (y, y_long) = match literal {
        Bson::Int32(i) => (*i as i64, false),
        Bson::Int64(i) => (*i, true),
        _ => return None,
    };
    if y == 0 {
        return None;
    }
    // `i64::MIN % -1` overflows in Rust; the mathematical remainder is 0.
    let rem = if y == -1 { 0 } else { x % y };
    Some(if x_long || y_long {
        Bson::Int64(rem)
    } else {
        Bson::Int32(rem as i32)
    })
}

/// Evaluate one comparison operand, keeping "the path resolved to nothing"
/// as a value of its own, the way the reference evaluator does.
fn eval_cmp_operand(node: &Node, source: &Source<'_>) -> Result<CmpOperand, String> {
    match node {
        Node::Field(parts) => Ok(match resolve(source, parts) {
            Some(v) => CmpOperand::Value(v),
            None => CmpOperand::Missing,
        }),
        Node::Lit(v) => Ok(CmpOperand::Value(v.clone())),
        Node::Now(now) => Ok(CmpOperand::Value(Bson::DateTime(*now))),
        // Every other node is an ordinary expression, and outside the
        // comparison family the reference evaluator collapses a missing
        // path to `null`.
        other => Ok(CmpOperand::Value(eval_expr(other, source)?)),
    }
}

/// Evaluate one expression node.
fn eval_expr(node: &Node, source: &Source<'_>) -> Result<Bson, String> {
    match node {
        Node::Lit(v) => Ok(v.clone()),
        Node::Field(parts) => Ok(resolve(source, parts).unwrap_or(Bson::Null)),
        Node::Now(now) => Ok(Bson::DateTime(*now)),
        Node::Cmp(op, a, b) => {
            // The fast path: a field path against a numeric literal,
            // decided on the record's bytes with the SAME comparison the
            // reference evaluator uses. It skips the operand boxing and
            // the recursive walk, which is the whole cost of a comparison
            // over a large collection.
            if let Some(v) = cmp_numeric_fast(*op, a, b, source, false) {
                return Ok(v);
            }
            if let Some(v) = cmp_numeric_fast(*op, b, a, source, true) {
                return Ok(v);
            }
            let lhs = eval_cmp_operand(a, source)?;
            let rhs = eval_cmp_operand(b, source)?;
            Ok(compare_operands(*op, &lhs, &rhs))
        }
        Node::And(items) => {
            // The reference evaluator evaluates EVERY argument before it
            // looks at the first false one, so an error in a later argument
            // is an error here too.
            let mut args = Vec::with_capacity(items.len());
            for item in items {
                args.push(eval_expr(item, source)?);
            }
            apply_and(&args)
        }
        Node::Or(items) => {
            let mut args = Vec::with_capacity(items.len());
            for item in items {
                args.push(eval_expr(item, source)?);
            }
            apply_or(&args)
        }
        Node::Not(inner) => {
            let arg = eval_expr(inner, source)?;
            apply_not(&[arg])
        }
        Node::Arith(name, a, b) => {
            // The fast path: a numeric field against a numeric literal,
            // with the SAME arithmetic the reference evaluator uses.
            if let Some(v) = arith_numeric_fast(name, a, b, source) {
                return Ok(v);
            }
            // Only a commutative operation may take its operands the
            // other way round: subtraction, division and modulus are not.
            if matches!(*name, "$add" | "$multiply") {
                if let Some(v) = arith_numeric_fast(name, b, a, source) {
                    return Ok(v);
                }
            }
            let x = eval_expr(a, source)?;
            let y = eval_expr(b, source)?;
            apply_arith(name, &[x, y])
        }
        Node::Arr(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let v = eval_expr(item, source)?;
                // The reference evaluator drops the `$$REMOVE` marker from
                // an array literal.
                if v == Bson::MinKey {
                    continue;
                }
                out.push(v);
            }
            Ok(Bson::Array(out))
        }
    }
}

/// Read a field path from the source.
fn resolve(source: &Source<'_>, parts: &[String]) -> Option<Bson> {
    match source {
        Source::Raw(raw) => resolve_raw(raw, parts).and_then(|el| el.to_bson()),
        Source::Doc(doc) => resolve_doc(doc, parts).cloned(),
    }
}

/// Read a field path from a parsed document, the way the reference
/// evaluator's path resolver does: a segment names a field, and a numeric
/// segment indexes an array.
fn resolve_doc<'a>(doc: &'a Document, parts: &[String]) -> Option<&'a Bson> {
    let mut cur: Option<&Bson> = None;
    for part in parts {
        cur = Some(match cur {
            None => doc.get(part)?,
            Some(Bson::Document(inner)) => inner.get(part)?,
            Some(Bson::Array(items)) => {
                part.parse::<usize>().ok().and_then(|idx| items.get(idx))?
            }
            Some(_) => return None,
        });
    }
    cur
}

/// Read a field path from a stored record's bytes, the way
/// `resolve_doc` reads it from a parsed document.
fn resolve_raw<'a>(raw: &'a [u8], parts: &[String]) -> Option<crate::raw::Element<'a>> {
    let mut el = crate::raw::find_element(raw, parts.first()?)?;
    for part in &parts[1..] {
        el = match el.ty() {
            0x03 => crate::raw::find_element(el.raw_value(), part)?,
            0x04 => {
                // A numeric segment indexes the array, and an array's element
                // keys ARE their indexes.
                let idx: usize = part.parse().ok()?;
                crate::raw::find_element(el.raw_value(), &idx.to_string())?
            }
            _ => return None,
        };
    }
    Some(el)
}
