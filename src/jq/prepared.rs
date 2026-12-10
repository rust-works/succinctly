//! Run-scoped prepared query handles (#8322).
//!
//! Evaluating a parsed [`Expr`] with [`crate::jq::eval`] decides its route on every call and,
//! for a program the call machine takes (such as a recursive `def`), compiles it for that call
//! only (#8315). A caller that evaluates one program across many documents can call [`prepare`]
//! once and hold the returned [`Prepared`] handle to decide the route, compile any call-machine
//! bytecode, and precompute the path-anchor scan once per handle.

use alloc::vec::Vec;
use core::fmt;

use crate::json::light::JsonCursor;
use crate::json::StandardJson;

use super::document::{DocumentCursor, DocumentValue};
use super::error::Control;
use super::eval::{
    eval_prepared_document, eval_prepared_full, eval_prepared_full_prechecked,
    eval_prepared_lenient, eval_prepared_owned_with_file_index, EvalSemantics, JqSemantics,
    QueryResult,
};
use super::eval_generic::{
    eval_prepared_each_with_cursor_prechecked, eval_prepared_value_using,
    eval_prepared_with_cursor_prechecked, expr_reads_variable_in_path_position,
    jq_document_depth_fault, GenericResult,
};
use super::expr::Expr;
use super::path_mode::{prepare_route, PreparedRoute};
use super::value::OwnedValue;

/// A jq program whose route and call-machine code have been decided once (#8322).
///
/// Construct with [`prepare`] (or [`Prepared::new`]) and reuse across as many documents or inputs
/// as needed. Each handle owns its own compiled state rather than using a shared thread-local
/// slot, so multiple `Prepared` handles may be interleaved freely on the same thread without
/// clobbering one another or depending on the address of their [`Expr`].
///
/// # Semantics and library invariants
///
/// Every evaluation method matches the corresponding free function's answers and result shapes
/// (borrowed vs. owned):
///
/// - **Borrowed nodes at any document size (#8315):** when the call machine runs a prepared
///   program over a document, it reads through the document's index at any size and never
///   switches to a materialized copy, so document nodes returned unchanged come back borrowed
///   (`QueryResult::One` / `QueryResult::Many` or `GenericResult::OneCursor` / `ManyCursor`),
///   just like [`crate::jq::eval`].
/// - **Stack budget (#8315):** respects [`crate::jq::with_stack_budget`] on the calling thread.
/// - **`set_call_machine` interaction:** [`prepare`] decides the route and compiles for the call
///   machine under the current [`crate::jq::set_call_machine`] setting. If
///   `set_call_machine(false)` is called after preparing, evaluations on the handle fall back to
///   the non-machine route. If the machine was already off when [`prepare`] was called, the
///   handle stays on the non-machine route (call [`prepare`] again after re-enabling the machine
///   to compile for it).
/// - **Lenient and value entries (#8332):** [`Prepared::eval_lenient`] and
///   [`Prepared::eval_value`] / [`Prepared::eval_value_using`] take the call machine as
///   [`crate::jq::eval_lenient`] and [`crate::jq::eval_generic::eval`] do: lenient runs a program
///   again without the machine where the machine answered an owned value its result cannot carry
///   after copying a node of the document into a value, and from the start for a program with an
///   effect; the value entry runs the machine over the
///   node its value is, or over the copy of a JSON scalar, and runs every other value (a list
///   advanced by `uncons`, a YAML value) and a program that reads one of succinctly's extensions as
///   before, without the machine. In yq mode neither consults the machine.
/// - **Per-call label numbering (#8320):** each evaluation starts its label counter (`{"__jq": 0}`)
///   at zero; repeated calls on the same handle never leak label numbers across calls.
///
/// # Example
///
/// ```
/// use succinctly::jq::{parse, prepare, JqSemantics, QueryResult};
/// use succinctly::json::JsonIndex;
///
/// let expr = parse(r#"def f: if type == "object" then .a | f else . end; f"#).unwrap();
/// let prepared = prepare(&expr);
///
/// for json in [br#"{"a":{"a":1}}"#.as_slice(), br#"{"a":2}"#.as_slice()] {
///     let index = JsonIndex::build(json);
///     let result = prepared.eval::<Vec<u64>, JqSemantics>(index.root(json));
///     assert!(matches!(result, QueryResult::One(_)), "{result:?}");
/// }
/// ```
#[derive(Clone)]
pub struct Prepared<'expr> {
    expr: &'expr Expr,
    route: PreparedRoute,
    reads_var_in_path: bool,
}

/// Prepare `expr` once for repeated evaluation (#8322).
///
/// Decides the evaluation route and compiles any call-machine code once, returning a
/// [`Prepared`] handle that borrows `expr` so the compiled code can never outlive or be confused
/// with its expression.
///
/// See [`Prepared`] for full details on library invariants and [`crate::jq::set_call_machine`]
/// interaction.
///
/// # Example
///
/// ```
/// use succinctly::jq::{parse, prepare, JqSemantics, QueryResult};
/// use succinctly::json::JsonIndex;
///
/// let expr = parse("def f($n): if $n == 0 then . else f($n - 1) end; f(5)").unwrap();
/// let prepared = prepare(&expr);
///
/// let json = br#"{"k": 42}"#;
/// let index = JsonIndex::build(json);
/// let out = prepared.eval::<Vec<u64>, JqSemantics>(index.root(json));
/// assert!(matches!(out, QueryResult::One(_)));
/// ```
#[must_use]
pub fn prepare(expr: &Expr) -> Prepared<'_> {
    Prepared::new(expr)
}

impl<'expr> Prepared<'expr> {
    /// Prepare `expr` once for repeated evaluation. Equivalent to [`prepare`].
    #[must_use]
    pub fn new(expr: &'expr Expr) -> Self {
        Self {
            expr,
            route: prepare_route(expr),
            reads_var_in_path: expr_reads_variable_in_path_position(expr),
        }
    }

    /// Borrow the underlying [`Expr`] that this handle was prepared from.
    #[inline]
    #[must_use]
    pub fn expr(&self) -> &'expr Expr {
        self.expr
    }

    /// Evaluate this prepared program against a JSON `cursor`.
    ///
    /// Matches [`crate::jq::eval`] in answers, error handling, parse-depth enforcement, and
    /// borrowed/owned result shapes, without re-routing or re-compiling per call.
    pub fn eval<'doc, W: Clone + AsRef<[u64]>, S: EvalSemantics>(
        &self,
        cursor: JsonCursor<'doc, W>,
    ) -> QueryResult<'doc, W> {
        eval_prepared_document::<W, S>(
            self.expr,
            self.route.dispatch_document(),
            self.reads_var_in_path,
            cursor,
        )
    }

    /// Evaluate this prepared program leniently against a JSON `cursor`, returning only borrowed
    /// document values (plus `null` and booleans).
    ///
    /// Matches [`crate::jq::eval_lenient`]: the call machine first, and the route without it where
    /// the machine answered an owned value other than `null` or a boolean after copying a node of
    /// the document (#8332).
    pub fn eval_lenient<'doc, W: Clone + AsRef<[u64]>, S: EvalSemantics>(
        &self,
        cursor: JsonCursor<'doc, W>,
    ) -> Vec<StandardJson<'doc, W>> {
        eval_prepared_lenient::<W, S>(self.expr, &self.route, self.reads_var_in_path, cursor)
    }

    /// Evaluate this prepared program against an already-decoded [`OwnedValue`] with an optional
    /// `--eval-all` file-origin table.
    ///
    /// Matches [`crate::jq::eval_owned_with_file_index`].
    pub fn eval_owned_with_file_index<'doc, W: Clone + AsRef<[u64]>, S: EvalSemantics>(
        &self,
        input: &OwnedValue,
        file_origin: &[usize],
    ) -> QueryResult<'doc, W> {
        eval_prepared_owned_with_file_index::<W, S>(self.expr, &self.route, input, file_origin)
    }

    /// Prepared counterpart of [`crate::jq::eval_full`]. Not a supported entry point.
    #[doc(hidden)]
    pub fn eval_full<'doc, W: Clone + AsRef<[u64]>, S: EvalSemantics>(
        &self,
        cursor: JsonCursor<'doc, W>,
    ) -> QueryResult<'doc, W> {
        eval_prepared_full::<W, S>(self.expr, &self.route, cursor)
    }

    /// Prepared counterpart of [`crate::jq::eval_full_prechecked`]. Not a supported entry point.
    #[doc(hidden)]
    pub fn eval_full_prechecked<'doc, W: Clone + AsRef<[u64]>, S: EvalSemantics>(
        &self,
        cursor: JsonCursor<'doc, W>,
    ) -> QueryResult<'doc, W> {
        eval_prepared_full_prechecked::<W, S>(self.expr, &self.route, cursor)
    }

    /// Evaluate this prepared program against any [`DocumentCursor`] using jq semantics.
    ///
    /// Matches [`crate::jq::eval_generic::eval_with_cursor`].
    pub fn eval_with_cursor<C: DocumentCursor>(&self, cursor: C) -> GenericResult<C::Value> {
        self.eval_with_cursor_using::<JqSemantics, C>(cursor)
    }

    /// Evaluate this prepared program against any [`DocumentCursor`] with explicit semantics `S`.
    ///
    /// Matches [`crate::jq::eval_generic::eval_with_cursor_using`].
    pub fn eval_with_cursor_using<S: EvalSemantics, C: DocumentCursor>(
        &self,
        cursor: C,
    ) -> GenericResult<C::Value> {
        if let Some(fault) = jq_document_depth_fault::<S, C>(&cursor) {
            return GenericResult::Error(fault);
        }
        self.eval_with_cursor_prechecked::<S, C>(cursor)
    }

    /// Prepared counterpart of [`crate::jq::eval_generic::eval_with_cursor_prechecked`].
    /// Not a supported entry point.
    #[doc(hidden)]
    pub fn eval_with_cursor_prechecked<S: EvalSemantics, C: DocumentCursor>(
        &self,
        cursor: C,
    ) -> GenericResult<C::Value> {
        eval_prepared_with_cursor_prechecked::<S, C>(
            self.expr,
            self.route.dispatch_document(),
            self.reads_var_in_path,
            cursor,
        )
    }

    /// Stream outputs of this prepared program against any [`DocumentCursor`] using jq semantics.
    ///
    /// Matches [`crate::jq::eval_generic::eval_each_with_cursor`].
    pub fn eval_each_with_cursor<C: DocumentCursor>(
        &self,
        cursor: C,
        on_value: &mut dyn FnMut(GenericResult<C::Value>) -> bool,
    ) -> Option<Control> {
        self.eval_each_with_cursor_using::<JqSemantics, C>(cursor, on_value)
    }

    /// Stream outputs of this prepared program against any [`DocumentCursor`] with explicit
    /// semantics `S`.
    ///
    /// Matches [`crate::jq::eval_generic::eval_each_with_cursor_using`].
    pub fn eval_each_with_cursor_using<S: EvalSemantics, C: DocumentCursor>(
        &self,
        cursor: C,
        on_value: &mut dyn FnMut(GenericResult<C::Value>) -> bool,
    ) -> Option<Control> {
        if let Some(fault) = jq_document_depth_fault::<S, C>(&cursor) {
            return Some(Control::Error(fault));
        }
        self.eval_each_with_cursor_prechecked::<S, C>(cursor, on_value)
    }

    /// Prepared counterpart of [`crate::jq::eval_generic::eval_each_with_cursor_prechecked`].
    /// Not a supported entry point.
    #[doc(hidden)]
    pub fn eval_each_with_cursor_prechecked<S: EvalSemantics, C: DocumentCursor>(
        &self,
        cursor: C,
        on_value: &mut dyn FnMut(GenericResult<C::Value>) -> bool,
    ) -> Option<Control> {
        eval_prepared_each_with_cursor_prechecked::<S, C>(
            self.expr,
            &self.route,
            self.reads_var_in_path,
            cursor,
            on_value,
        )
    }

    /// Evaluate this prepared program against any [`DocumentValue`] (without a cursor) using jq
    /// semantics.
    ///
    /// Matches [`crate::jq::eval_generic::eval`]: the call machine over the node the value is, or
    /// over the copy of a JSON scalar (#8332).
    pub fn eval_value<V: DocumentValue>(&self, value: V) -> GenericResult<V> {
        self.eval_value_using::<JqSemantics, V>(value)
    }

    /// Evaluate this prepared program against any [`DocumentValue`] with explicit semantics `S`.
    ///
    /// Matches [`crate::jq::eval_generic::eval_using`].
    pub fn eval_value_using<S: EvalSemantics, V: DocumentValue>(
        &self,
        value: V,
    ) -> GenericResult<V> {
        eval_prepared_value_using::<S, V>(self.expr, &self.route, self.reads_var_in_path, value)
    }
}

impl fmt::Debug for Prepared<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Prepared")
            .field("route", &self.route.debug_route())
            .field("expr", self.expr)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jq::eval::YqSemantics;
    use crate::jq::parser::parse;
    use crate::json::JsonIndex;
    use alloc::format;
    use alloc::vec::Vec;

    #[test]
    fn prepared_works_in_lib_and_no_std_tests_8322() {
        let expr = parse(r#"def f: if type == "object" then .a | f else . end; f"#).unwrap();
        let prepared = prepare(&expr);
        assert_eq!(prepared.expr(), &expr);
        assert!(format!("{prepared:?}").contains("Prepared"));

        let json = br#"{"a":{"a":7}}"#;
        let index = JsonIndex::build(json);
        let cloned = prepared.clone();

        assert!(matches!(
            prepared.eval::<Vec<u64>, JqSemantics>(index.root(json)),
            QueryResult::One(StandardJson::Number(_))
        ));
        assert!(matches!(
            cloned.eval_full::<Vec<u64>, JqSemantics>(index.root(json)),
            QueryResult::One(StandardJson::Number(_))
        ));
        assert!(matches!(
            prepared.eval_with_cursor(index.root(json)),
            GenericResult::OneCursor(_)
        ));
        assert!(matches!(
            prepared
                .eval_lenient::<Vec<u64>, JqSemantics>(index.root(json))
                .as_slice(),
            [StandardJson::Number(_)]
        ));
        assert!(matches!(
            prepared.eval_value(index.root(json).value()),
            GenericResult::One(StandardJson::Number(_)) | GenericResult::OneCursor(_)
        ));

        // Repeated calls reset label numbering even without std thread-locals (#8320).
        let label_expr = parse("[label $f | try break $f catch .]").unwrap();
        let label_prepared = prepare(&label_expr);
        let null_index = JsonIndex::build(b"null");
        for _ in 0..3 {
            assert!(matches!(
                label_prepared.eval::<Vec<u64>, JqSemantics>(null_index.root(b"null")),
                QueryResult::Owned(v) if v.to_json() == r#"[{"__jq":0}]"#
            ));
        }

        // YqSemantics works too.
        let yq_expr = parse(".a.a").unwrap();
        let yq_prepared = prepare(&yq_expr);
        assert!(matches!(
            yq_prepared.eval::<Vec<u64>, YqSemantics>(index.root(json)),
            QueryResult::One(StandardJson::Number(_))
        ));
    }
}
